//! `GET /ws`: the JSON WebSocket.
//!
//! On connect the server sends `Welcome`, then the room and the settings; both are sent again
//! whenever they change. Each `ClientMsg::Command` is answered with an `Ack`
//! carrying the command's id. A frame that cannot be parsed gets an `Ack` with an `error` (id
//! 0 when it has none) and the connection stays open, as in cuemix-web. Every write has a
//! [`SEND_TIMEOUT`]: a client that stops reading is disconnected, so it can never pin memory.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{Sink, SinkExt};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::Instant;
use tonearm_proto::{
    Ack, ClientMsg, Command, PROTOCOL_VERSION, ServerMsg, Settings as SettingsMsg, Welcome,
};

use crate::room::RoomCmd;

use super::server::{AppState, MAX_WS_PER_IP, MAX_WS_TOTAL, client_ip, origin_allowed};

/// Maximum inbound WebSocket message size.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// Keep-alive ping period.
const PING_EVERY: Duration = Duration::from_secs(20);
/// Maximum time a single WebSocket write may take before the client is dropped.
const SEND_TIMEOUT: Duration = Duration::from_secs(2);
/// Commands of one connection that may wait for their outcome at once (a knob drag is
/// coalesced by the room, but its acknowledgements still wait).
const MAX_IN_FLIGHT: usize = 256;
/// The user is told this when a setting needs a paired device.
pub(super) const NOT_PAIRED: &str = "This device isn't paired: open the pairing link first";

/// Counts open WebSockets, in total and per client address.
#[derive(Debug, Default)]
pub(super) struct WsSlots {
    open: Mutex<HashMap<IpAddr, usize>>,
}

/// One open WebSocket; frees its slot when dropped.
struct WsSlot {
    slots: Arc<WsSlots>,
    ip: IpAddr,
}

impl WsSlots {
    /// A slot for `ip`, or `None` when the total or the per-address limit is reached.
    fn take(self: &Arc<Self>, ip: IpAddr) -> Option<WsSlot> {
        let mut open = self.open.lock().unwrap_or_else(|p| p.into_inner());
        let total: usize = open.values().sum();
        let mine = open.get(&ip).copied().unwrap_or(0);
        if total >= MAX_WS_TOTAL || mine >= MAX_WS_PER_IP {
            return None;
        }
        open.insert(ip, mine + 1);
        Some(WsSlot {
            slots: self.clone(),
            ip,
        })
    }
}

impl Drop for WsSlot {
    fn drop(&mut self) {
        let mut open = self.slots.open.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = open.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                open.remove(&self.ip);
            }
        }
    }
}

pub(super) async fn handler(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let trusted = app.cfg.trusts_forwarded_from(peer.ip());
    if !origin_allowed(&headers, &app.cfg, trusted) {
        let origin = headers
            .get(header::ORIGIN)
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
            .unwrap_or_default();
        tracing::info!(%origin, peer = %peer.ip(), "rejected websocket: origin not allowed");
        return StatusCode::FORBIDDEN.into_response();
    }
    let ip = client_ip(peer, &headers, trusted);
    // Decided once, at the upgrade (the cookie comes with it).
    let admin = app.cfg.admin_token.is_some() && super::admin::is_admin(&headers, &app.cfg);
    let Some(slot) = app.ws_slots.take(ip) else {
        tracing::info!(%ip, "refused websocket: too many open connections");
        return (StatusCode::SERVICE_UNAVAILABLE, "too many open connections").into_response();
    };
    ws.max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| async move {
            tracing::info!(%ip, admin, "websocket connected");
            session(socket, app, admin).await;
            drop(slot);
            tracing::info!(%ip, "websocket disconnected");
        })
}

/// One text frame to a checked [`ClientMsg`]: size, no control characters (only JSON
/// whitespace), then the typed parse. The error is the text of the `Ack`'s `error`.
fn parse_client_msg(text: &str) -> Result<ClientMsg, String> {
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(format!("message is larger than {MAX_MESSAGE_BYTES} bytes"));
    }
    if super::body::has_forbidden_control(text) {
        return Err("invalid message: control characters are not allowed".into());
    }
    serde_json::from_str(text).map_err(|e| format!("invalid message: {e}"))
}

/// The `id` of a frame that did not parse, so the error can still be matched to a request.
fn salvage_id(text: &str) -> u32 {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("id")?.as_u64())
        .and_then(|id| u32::try_from(id).ok())
        .unwrap_or(0)
}

/// What a text frame needs: an answer already known, or a command that takes time.
enum Action {
    Done(Ack),
    Run { id: u32, cmd: Command },
}

/// The first reply to one text frame (see [`Action`]).
fn classify(text: &str) -> Action {
    match parse_client_msg(text) {
        Ok(ClientMsg::Command {
            id,
            cmd: Command::Ping,
        }) => Action::Done(Ack { id, error: None }),
        Ok(ClientMsg::Command { id, cmd }) => Action::Run { id, cmd },
        Err(error) => Action::Done(Ack {
            id: salvage_id(text),
            error: Some(error),
        }),
    }
}

/// Where a command's outcome comes from.
enum Outcome {
    /// Already known (settings, and anything refused up front).
    Now(Result<(), String>),
    /// Will arrive from the room link.
    Later(crate::room::Outcome),
}

/// Starts a room or settings command. This must not await: commands are queued in the order
/// they arrived (a knob drag ends on its last value), and only the wait for the outcome runs
/// on its own task.
fn start_command(app: &AppState, admin: bool, cmd: Command) -> Outcome {
    let room = |cmd| match app.room.submit(cmd) {
        Ok(pending) => Outcome::Later(pending),
        Err(e) => Outcome::Now(Err(e)),
    };
    match cmd {
        Command::Ping => Outcome::Now(Ok(())),
        Command::RoomSet { channel, db } => room(RoomCmd::Set { channel, db }),
        Command::RoomPower { channel, on } => room(RoomCmd::Power { channel, on }),
        Command::RoomReturnLevel { channel, db } => room(RoomCmd::ReturnLevel { channel, db }),
        Command::SetSetting { key, value } => {
            // Room commands stay open, like the room controller's own; settings need a paired
            // device whenever the admin token is on.
            Outcome::Now(if app.cfg.admin_token.is_some() && !admin {
                Err(NOT_PAIRED.to_owned())
            } else {
                app.cfg.settings.set(&key, &value)
            })
        }
    }
}

fn ack_of(id: u32, result: Result<(), String>) -> Ack {
    Ack {
        id,
        error: result.err(),
    }
}

/// A WebSocket write failed or timed out; the session must end.
#[derive(Debug, PartialEq, Eq)]
struct SendFailed;

/// Send one message, giving up after `limit` (client not reading).
async fn send_msg<S>(sink: &mut S, msg: Message, limit: Duration) -> Result<(), SendFailed>
where
    S: Sink<Message> + Unpin,
{
    match tokio::time::timeout(limit, sink.send(msg)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(SendFailed),
        Err(_) => {
            tracing::info!("websocket send timed out, closing slow client");
            Err(SendFailed)
        }
    }
}

async fn send_server(socket: &mut WebSocket, msg: &ServerMsg) -> Result<(), SendFailed> {
    match serde_json::to_string(msg) {
        Ok(text) => send_msg(socket, Message::Text(text.into()), SEND_TIMEOUT).await,
        Err(e) => {
            tracing::error!(error = %e, "cannot serialise message");
            Ok(())
        }
    }
}

/// One WebSocket client. `admin`: the device is paired.
async fn session(mut socket: WebSocket, app: AppState, admin: bool) {
    let welcome = ServerMsg::Welcome(Welcome {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: PROTOCOL_VERSION,
        admin,
    });
    if send_server(&mut socket, &welcome).await.is_err() {
        return;
    }
    let mut room = app.room.subscribe();
    let mut settings = app.cfg.settings.subscribe();
    // The current room and settings come right after the greeting; marking them seen first
    // means the next change (and only it) wakes the loop.
    let first = [
        ServerMsg::Room(room.borrow_and_update().clone()),
        ServerMsg::Settings(SettingsMsg {
            values: settings.borrow_and_update().clone(),
        }),
    ];
    for msg in &first {
        if send_server(&mut socket, msg).await.is_err() {
            return;
        }
    }
    // Commands that take time run on their own tasks and answer through here.
    let (ack_tx, mut acks) = mpsc::channel::<Ack>(MAX_IN_FLIGHT);
    let in_flight = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
    let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(msg)) = incoming else { break };
                match msg {
                    Message::Text(text) => match classify(text.as_str()) {
                        Action::Done(ack) => {
                            if send_server(&mut socket, &ServerMsg::Ack(ack)).await.is_err() {
                                break;
                            }
                        }
                        Action::Run { id, cmd } => {
                            let Ok(permit) = in_flight.clone().try_acquire_owned() else {
                                let ack = Ack { id, error: Some("Too many requests at once".into()) };
                                if send_server(&mut socket, &ServerMsg::Ack(ack)).await.is_err() {
                                    break;
                                }
                                continue;
                            };
                            match start_command(&app, admin, cmd) {
                                Outcome::Now(result) => {
                                    drop(permit);
                                    let ack = ServerMsg::Ack(ack_of(id, result));
                                    if send_server(&mut socket, &ack).await.is_err() {
                                        break;
                                    }
                                }
                                Outcome::Later(pending) => {
                                    let ack_tx = ack_tx.clone();
                                    tokio::spawn(async move {
                                        let ack = ack_of(id, pending.wait().await);
                                        let _ = ack_tx.send(ack).await;
                                        drop(permit);
                                    });
                                }
                            }
                        }
                    },
                    Message::Close(_) => break,
                    // Binary ignored; Ping is auto-answered by axum; Pong ignored.
                    Message::Binary(_) | Message::Ping(_) | Message::Pong(_) => {}
                }
            }
            Some(ack) = acks.recv() => {
                if send_server(&mut socket, &ServerMsg::Ack(ack)).await.is_err() {
                    break;
                }
            }
            changed = room.changed() => {
                if changed.is_err() {
                    break;
                }
                let msg = ServerMsg::Room(room.borrow_and_update().clone());
                if send_server(&mut socket, &msg).await.is_err() {
                    break;
                }
            }
            changed = settings.changed() => {
                if changed.is_err() {
                    break;
                }
                let msg = ServerMsg::Settings(SettingsMsg {
                    values: settings.borrow_and_update().clone(),
                });
                if send_server(&mut socket, &msg).await.is_err() {
                    break;
                }
            }
            _ = ping.tick() => {
                if send_msg(&mut socket, Message::Ping(Vec::new().into()), SEND_TIMEOUT).await.is_err() {
                    break;
                }
            }
        }
    }
    let close = Message::Close(Some(CloseFrame {
        code: 1000,
        reason: "bye".into(),
    }));
    let _ = send_msg(&mut socket, close, SEND_TIMEOUT).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sink that never accepts anything, like a client that never reads.
    struct Stalled;
    impl Sink<Message> for Stalled {
        type Error = ();
        fn poll_ready(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), ()>> {
            std::task::Poll::Pending
        }
        fn start_send(self: std::pin::Pin<&mut Self>, _: Message) -> Result<(), ()> {
            Ok(())
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), ()>> {
            std::task::Poll::Pending
        }
        fn poll_close(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), ()>> {
            std::task::Poll::Pending
        }
    }

    #[tokio::test]
    async fn send_to_stalled_sink_times_out() {
        let mut sink = Stalled;
        let r = send_msg(
            &mut sink,
            Message::Text("x".into()),
            Duration::from_millis(100),
        )
        .await;
        assert_eq!(r, Err(SendFailed));
    }

    /// The answer to a frame that needs no room or settings work.
    fn reply(text: &str) -> Ack {
        match classify(text) {
            Action::Done(ack) => ack,
            Action::Run { .. } => panic!("{text:?} needs the room"),
        }
    }

    #[test]
    fn room_and_settings_commands_run_the_rest_are_answered_at_once() {
        for text in [
            r#"{"type":"command","id":3,"cmd":{"cmd":"room_set","channel":"main","db":-9}}"#,
            r#"{"type":"command","id":4,"cmd":{"cmd":"room_power","channel":"phones","on":true}}"#,
            r#"{"type":"command","id":5,"cmd":{"cmd":"set_setting","key":"room.cuemix_url","value":""}}"#,
        ] {
            assert!(matches!(classify(text), Action::Run { .. }), "{text}");
        }
        // A level that is not a whole number is a malformed command.
        let bad =
            r#"{"type":"command","id":6,"cmd":{"cmd":"room_set","channel":"main","db":-9.5}}"#;
        assert_eq!(reply(bad).id, 6);
        assert!(reply(bad).error.is_some());
    }

    #[test]
    fn a_ping_is_acknowledged_with_its_id() {
        let ack = reply(r#"{"type":"command","id":42,"cmd":{"cmd":"ping"}}"#);
        assert_eq!(
            ack,
            Ack {
                id: 42,
                error: None
            }
        );
        // JSON whitespace is fine.
        assert_eq!(
            reply("{\"type\":\"command\",\n\"id\":1,\"cmd\":{\"cmd\":\"ping\"}}").error,
            None
        );
    }

    #[test]
    fn frames_are_checked_before_dispatch_and_errors_keep_the_id() {
        for bad in [
            "",
            "null",
            "[]",
            "{}",
            r#"{"type":"nope"}"#,
            r#"{"type":"command","id":"x","cmd":{"cmd":"ping"}}"#,
            r#"{"type":"command","id":1,"cmd":{"cmd":"explode"}}"#,
            r#"{"type":"command","id":1,"cmd":{"cmd":"ping"}} trailing"#,
            "{\"type\":\"command\",\"id\":1,\"cmd\":{\"cmd\":\"ping\"}}\0",
            "{\"type\":\"command\",\"id\":1,\"cmd\":{\"cmd\":\"pi\x1bng\"}}",
        ] {
            let ack = reply(bad);
            assert!(ack.error.is_some(), "{bad:?}");
        }
        let ack = reply(r#"{"type":"command","id":9,"cmd":{"cmd":"explode"}}"#);
        assert_eq!(ack.id, 9);
        assert_eq!(reply("garbage").id, 0);
        let big = format!(
            r#"{{"type":"command","id":1,"cmd":{{"cmd":"ping"}},"pad":"{}"}}"#,
            "a".repeat(MAX_MESSAGE_BYTES)
        );
        assert!(reply(&big).error.is_some());
    }
}
