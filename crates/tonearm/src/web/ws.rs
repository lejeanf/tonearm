//! `GET /ws`: the JSON WebSocket.
//!
//! On connect the server sends `Welcome`, then a `Snapshot` of the player and the patches that
//! follow (a `Hello` asks for a fresh snapshot), then the room and the settings; the room and
//! the settings are sent again whenever they change. The cover finder's status follows them
//! and is sent on every change; cover search results are pushed as they arrive. Each `ClientMsg::Command` is answered
//! with an `Ack` carrying the command's id; playback commands go to the engine, room and
//! settings commands to the room link, library commands (M2) to the library, which plays through
//! the engine. The library's status follows the settings and is sent again on every change, and so does the
//! list of stored playlists (M4; its commands run like the library's). A frame that cannot be parsed gets an `Ack` with an `error` (id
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
use tokio::sync::{Semaphore, broadcast, mpsc};
use tokio::time::Instant;
use tonearm_proto::{
    Ack, ClientMsg, Command, PROTOCOL_VERSION, RadioList, RoomMeters, ServerMsg,
    Settings as SettingsMsg, Welcome,
};

use crate::engine::Handle as Player;
use crate::library::play as lib_play;
use crate::mpd::MpdError;
use crate::radio;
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
    /// Send a fresh player snapshot.
    Hello,
    Run {
        id: u32,
        cmd: Command,
    },
}

/// A command for the player engine (MPD), as opposed to the room and the settings.
fn is_player_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::Play
            | Command::Pause
            | Command::Toggle
            | Command::Next
            | Command::Previous
            | Command::Seek { .. }
            | Command::PlayFrom { .. }
            | Command::QueueMove { .. }
            | Command::QueueRemove { .. }
            | Command::QueueClear
            | Command::QueueSave { .. }
            | Command::SetOptions { .. }
    )
}

/// A library command (M2): handled by the session with the library and the engine.
fn is_library_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::LibraryPlay { .. }
            | Command::LibraryQueue { .. }
            | Command::LibraryRescan
            | Command::LibraryArtistImage { .. }
    )
}

/// A playlist command (M4), run by [`crate::playlists::Handle::run`].
fn is_playlist_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::PlaylistCreate { .. }
            | Command::PlaylistAdd { .. }
            | Command::PlaylistRename { .. }
            | Command::PlaylistDelete { .. }
            | Command::PlaylistRemove { .. }
            | Command::PlaylistRestore { .. }
            | Command::PlaylistMove { .. }
            | Command::PlaylistPlay { .. }
            | Command::PlaylistQueue { .. }
    )
}

/// A seed for the shuffle.
fn seed() -> u64 {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    u64::from_le_bytes(b)
}

/// Runs a library command. Play and queue commands only ever name paths of the index; a
/// rescan needs a paired device when the admin token is on (it makes MPD read the whole share).
async fn library_command(
    app: &AppState,
    admin: bool,
    player: Option<&Player>,
    cmd: Command,
) -> Result<(), String> {
    let lib = app
        .cfg
        .library
        .as_ref()
        .ok_or("The library is not available")?;
    if let Command::LibraryRescan = cmd {
        if app.cfg.admin_token.is_some() && !admin {
            return Err(NOT_PAIRED.to_owned());
        }
        return lib.rescan().await;
    }
    if let Command::LibraryArtistImage { id, image } = cmd {
        if app.cfg.admin_token.is_some() && !admin {
            return Err(NOT_PAIRED.to_owned());
        }
        return lib.artist_image(id, image).await;
    }
    let player = player.ok_or("The player is not available")?;
    let index = lib.index();
    match cmd {
        Command::LibraryPlay {
            item,
            shuffle,
            from,
        } => {
            let lines = lib_play::plan_play(&index, &item, shuffle, from.as_deref(), seed())?;
            player
                .run_list(&lines)
                .await
                .map_err(|e| crate::engine::user_message(&e))
        }
        Command::LibraryQueue { item, next } => {
            let lines = if next {
                lib_play::plan_next(&index, &item)?
            } else {
                lib_play::plan_append(&index, &item)?
            };
            match player.run_list(&lines).await {
                Ok(()) => Ok(()),
                // Nothing is playing (or MPD is older than 0.23.3): "next" is the end.
                Err(MpdError::Ack(_)) if next => player
                    .run_list(&lib_play::plan_append(&index, &item)?)
                    .await
                    .map_err(|e| crate::engine::user_message(&e)),
                Err(e) => Err(crate::engine::user_message(&e)),
            }
        }
        _ => Err("Not a library command".to_owned()),
    }
}

/// Runs a playlist command; `Ok` may carry a note for the user.
async fn playlist_command(app: &AppState, cmd: Command) -> Result<Option<String>, String> {
    let playlists = app
        .cfg
        .playlists
        .as_ref()
        .ok_or("Playlists are not available")?;
    playlists.run(&cmd).await
}

/// The first reply to one text frame (see [`Action`]).
fn classify(text: &str) -> Action {
    match parse_client_msg(text) {
        Ok(ClientMsg::Command {
            id,
            cmd: Command::Ping,
        }) => Action::Done(Ack {
            id,
            error: None,
            note: None,
        }),
        Ok(ClientMsg::Command { id, cmd }) => Action::Run { id, cmd },
        Ok(ClientMsg::Hello) => Action::Hello,
        Err(error) => Action::Done(Ack {
            id: salvage_id(text),
            error: Some(error),
            note: None,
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
    // Player commands never get here: the session sends them to the engine itself.
    if is_player_command(&cmd) {
        return Outcome::Now(Err("The player is not available".to_owned()));
    }
    // Radio favourites: the list commands are immediate (playing is handled by the session).
    if let Some(result) = radio::handle(&cmd, &app.radios) {
        return Outcome::Now(result);
    }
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
        // Installing and rolling back are admin actions, like settings; so is asking GitHub
        // (it is rate limited per address).
        Command::UpdateCheck | Command::UpdateInstall { .. } | Command::UpdateRollback => {
            Outcome::Now(if app.cfg.admin_token.is_some() && !admin {
                Err(NOT_PAIRED.to_owned())
            } else {
                match (&app.cfg.updater, cmd) {
                    (None, _) => Err("Updates are not available".to_owned()),
                    (Some(u), Command::UpdateCheck) => {
                        u.check_now();
                        Ok(())
                    }
                    (Some(u), Command::UpdateInstall { version }) => u.install(&version),
                    (Some(u), _) => u.rollback(),
                }
            })
        }
        // Player commands were handled above.
        _ => Outcome::Now(Err("The player is not available".to_owned())),
    }
}

fn ack_of(id: u32, result: Result<(), String>) -> Ack {
    Ack {
        id,
        error: result.err(),
        note: None,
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

fn radios_msg(stations: Vec<tonearm_proto::Station>) -> ServerMsg {
    ServerMsg::Radios(RadioList { stations })
}

/// Plays a favourite: clears the queue, adds its stream and plays it (through the engine).
async fn play_station(app: &AppState, player: Option<&Player>, id: u32) -> Result<(), String> {
    let station = app
        .radios
        .get(id)
        .ok_or("That station is not in your favourites any more")?;
    let player = player.ok_or("The player is not available")?;
    let url = station
        .station
        .streams
        .first()
        .ok_or("The station has no stream address")?;
    player.play_stream(url).await
}

async fn next_patch(
    rx: &mut Option<broadcast::Receiver<ServerMsg>>,
) -> Result<ServerMsg, broadcast::error::RecvError> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn next_library(
    rx: &mut Option<tokio::sync::watch::Receiver<tonearm_proto::library::LibraryStatus>>,
) -> Result<(), tokio::sync::watch::error::RecvError> {
    match rx {
        Some(rx) => rx.changed().await,
        None => std::future::pending().await,
    }
}

async fn next_playlists(
    rx: &mut Option<tokio::sync::watch::Receiver<tonearm_proto::playlist::PlaylistList>>,
) -> Result<(), tokio::sync::watch::error::RecvError> {
    match rx {
        Some(rx) => rx.changed().await,
        None => std::future::pending().await,
    }
}

/// The next meter reading of a client that asked for them (never ready for one that did not).
async fn next_meters(watch: &mut Option<crate::room_meters::Watch>) -> Option<RoomMeters> {
    match watch {
        Some(w) => {
            w.rx.changed().await.ok()?;
            Some(*w.rx.borrow_and_update())
        }
        None => std::future::pending().await,
    }
}

/// A fresh snapshot and the patch stream that continues from it.
async fn resync(
    socket: &mut WebSocket,
    player: Option<&Player>,
    rx: &mut Option<broadcast::Receiver<ServerMsg>>,
) -> Result<(), SendFailed> {
    let Some(player) = player else { return Ok(()) };
    match player.subscribe().await {
        Some((snapshot, patches)) => {
            *rx = Some(patches);
            send_server(socket, &ServerMsg::Snapshot(snapshot)).await
        }
        None => {
            *rx = None;
            Ok(())
        }
    }
}

/// The next updater state; never resolves without an updater. `None`: the updater is gone.
async fn next_update(
    rx: &mut Option<tokio::sync::watch::Receiver<tonearm_proto::UpdateState>>,
) -> Option<tonearm_proto::UpdateState> {
    match rx {
        Some(rx) => {
            rx.changed().await.ok()?;
            Some(rx.borrow_and_update().clone())
        }
        None => std::future::pending().await,
    }
}

/// One WebSocket client. `admin`: the device is paired.
async fn session(mut socket: WebSocket, app: AppState, admin: bool) {
    let welcome = ServerMsg::Welcome(Welcome {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: PROTOCOL_VERSION,
        admin,
        beta: crate::beta_build().map(str::to_owned),
        ui_build: crate::ui_build().map(str::to_owned),
    });
    if send_server(&mut socket, &welcome).await.is_err() {
        return;
    }
    let player = app.cfg.player.clone();
    let mut patches: Option<broadcast::Receiver<ServerMsg>> = None;
    if resync(&mut socket, player.as_ref(), &mut patches)
        .await
        .is_err()
    {
        return;
    }
    // Subscribed before the first read, so a change in between is not missed.
    let mut radio_changes = app.radios.subscribe();
    let first_radios = radios_msg(app.radios.list());
    if send_server(&mut socket, &first_radios).await.is_err() {
        return;
    }
    radio_changes.borrow_and_update();
    let mut room = app.room.subscribe();
    let mut settings = app.cfg.settings.subscribe();
    let mut updates = app.cfg.updater.as_ref().map(|u| u.subscribe());
    if let Some(rx) = &mut updates {
        let msg = ServerMsg::Update(rx.borrow_and_update().clone());
        if send_server(&mut socket, &msg).await.is_err() {
            return;
        }
    }
    let mut cover_status = app.covers.subscribe_status();
    let mut cover_searches = app.covers.subscribe_searches();
    let mut lidarr = app.lidarr.subscribe();
    // The current room and settings come right after the greeting; marking them seen first
    // means the next change (and only it) wakes the loop.
    let first = [
        ServerMsg::Room(room.borrow_and_update().clone()),
        ServerMsg::Settings(SettingsMsg {
            values: settings.borrow_and_update().clone(),
        }),
        ServerMsg::CoverStatus(cover_status.borrow_and_update().clone()),
        ServerMsg::Lidarr(lidarr.borrow_and_update().clone()),
    ];
    for msg in &first {
        if send_server(&mut socket, msg).await.is_err() {
            return;
        }
    }
    let mut library = app
        .cfg
        .library
        .as_ref()
        .map(crate::library::Handle::subscribe);
    if let Some(l) = library.as_mut() {
        let msg = ServerMsg::Library(l.borrow_and_update().clone());
        if send_server(&mut socket, &msg).await.is_err() {
            return;
        }
    }
    let mut playlists = app
        .cfg
        .playlists
        .as_ref()
        .map(crate::playlists::Handle::subscribe);
    if let Some(p) = playlists.as_mut() {
        let msg = ServerMsg::Playlists(p.borrow_and_update().clone());
        if send_server(&mut socket, &msg).await.is_err() {
            return;
        }
    }
    let mut automations = app.automations.subscribe();
    let mut live = app.automations.subscribe_live();
    let first = [
        ServerMsg::Automations(automations.borrow_and_update().clone()),
        ServerMsg::Readings(live.borrow_and_update().with_history()),
    ];
    for msg in &first {
        if send_server(&mut socket, msg).await.is_err() {
            return;
        }
    }
    // Commands that take time run on their own tasks and answer through here.
    let (ack_tx, mut acks) = mpsc::channel::<Ack>(MAX_IN_FLIGHT);
    let (reply_tx, mut replies) = mpsc::channel::<Vec<ServerMsg>>(MAX_IN_FLIGHT);
    let in_flight = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
    let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    // Meters flow only after the client asked, and end with this connection (the guard drops).
    let mut meters: Option<crate::room_meters::Watch> = None;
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
                        Action::Hello => {
                            if resync(&mut socket, player.as_ref(), &mut patches).await.is_err() {
                                break;
                            }
                        }
                        Action::Run { id, cmd } if is_player_command(&cmd) => {
                            // In order, one at a time: a seek drag ends on its last value.
                            let error = match &player {
                                Some(p) => p.command(&cmd).await.err(),
                                None => Some("The player is not available".to_owned()),
                            };
                            if send_server(&mut socket, &ServerMsg::Ack(Ack { id, error, note: None })).await.is_err() {
                                break;
                            }
                        }
                        Action::Run { id, cmd } if is_library_command(&cmd) => {
                            // In order, like player commands: "play" then "add next" must not swap.
                            let error = library_command(&app, admin, player.as_ref(), cmd).await.err();
                            if send_server(&mut socket, &ServerMsg::Ack(Ack { id, error, note: None })).await.is_err() {
                                break;
                            }
                        }
                        Action::Run { id, cmd } if is_playlist_command(&cmd) => {
                            // In order, like library commands: "create" then "add" must not swap.
                            let (error, note) = match playlist_command(&app, cmd).await {
                                Ok(note) => (None, note),
                                Err(e) => (Some(e), None),
                            };
                            if send_server(&mut socket, &ServerMsg::Ack(Ack { id, error, note })).await.is_err() {
                                break;
                            }
                        }
                        Action::Run { id, cmd: Command::RadioPlay { id: station } } => {
                            let error = play_station(&app, player.as_ref(), station).await.err();
                            if send_server(&mut socket, &ServerMsg::Ack(Ack { id, error, note: None })).await.is_err() {
                                break;
                            }
                        }
                        Action::Run { id, cmd } if super::automation_ws::is_automation_command(&cmd) => {
                            let Ok(permit) = in_flight.clone().try_acquire_owned() else {
                                let ack = Ack { id, error: Some("Too many requests at once".into()), note: None };
                                if send_server(&mut socket, &ServerMsg::Ack(ack)).await.is_err() {
                                    break;
                                }
                                continue;
                            };
                            let (app, reply_tx) = (app.clone(), reply_tx.clone());
                            tokio::spawn(async move {
                                let msgs = super::automation_ws::run(app, admin, id, cmd).await;
                                let _ = reply_tx.send(msgs).await;
                                drop(permit);
                            });
                        }
                        Action::Run { id, cmd: Command::RoomMeters { on } } => {
                            let first = if !on {
                                meters = None;
                                None
                            } else if meters.is_none() {
                                let mut w = app.room.watch_meters();
                                let now = *w.rx.borrow_and_update();
                                meters = Some(w);
                                Some(now)
                            } else {
                                None
                            };
                            let ack = ServerMsg::Ack(Ack { id, error: None, note: None });
                            if send_server(&mut socket, &ack).await.is_err() {
                                break;
                            }
                            if let Some(now) = first
                                && send_server(&mut socket, &ServerMsg::RoomMeters(now)).await.is_err()
                            {
                                break;
                            }
                        }
                        Action::Run { id, cmd } => {
                            let Ok(permit) = in_flight.clone().try_acquire_owned() else {
                                let ack = Ack { id, error: Some("Too many requests at once".into()), note: None };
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
            patch = next_patch(&mut patches) => {
                let sent = match patch {
                    Ok(msg) => send_server(&mut socket, &msg).await,
                    // Too slow to keep up: start over from a snapshot.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        resync(&mut socket, player.as_ref(), &mut patches).await
                    }
                    // The engine stopped; the connection stays up without live data.
                    Err(broadcast::error::RecvError::Closed) => {
                        patches = None;
                        Ok(())
                    }
                };
                if sent.is_err() {
                    break;
                }
            }
            changed = radio_changes.changed() => {
                if changed.is_err() {
                    break;
                }
                let stations = radio_changes.borrow_and_update().as_ref().clone();
                if send_server(&mut socket, &radios_msg(stations)).await.is_err() {
                    break;
                }
            }
            Some(ack) = acks.recv() => {
                if send_server(&mut socket, &ServerMsg::Ack(ack)).await.is_err() {
                    break;
                }
            }
            Some(msgs) = replies.recv() => {
                let mut failed = false;
                for msg in &msgs {
                    failed = failed || send_server(&mut socket, msg).await.is_err();
                }
                if failed {
                    break;
                }
            }
            changed = automations.changed() => {
                if changed.is_err() {
                    break;
                }
                let msg = ServerMsg::Automations(automations.borrow_and_update().clone());
                if send_server(&mut socket, &msg).await.is_err() {
                    break;
                }
            }
            changed = live.changed() => {
                if changed.is_err() {
                    break;
                }
                let readings = live.borrow_and_update().readings.clone();
                let msg = ServerMsg::Readings(tonearm_proto::Readings { readings, history: Vec::new() });
                if send_server(&mut socket, &msg).await.is_err() {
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
            reading = next_meters(&mut meters) => {
                let Some(reading) = reading else {
                    meters = None;
                    continue;
                };
                if send_server(&mut socket, &ServerMsg::RoomMeters(reading)).await.is_err() {
                    break;
                }
            }
            changed = cover_status.changed() => {
                if changed.is_err() {
                    break;
                }
                let msg = ServerMsg::CoverStatus(cover_status.borrow_and_update().clone());
                if send_server(&mut socket, &msg).await.is_err() {
                    break;
                }
            }
            changed = lidarr.changed() => {
                if changed.is_err() {
                    break;
                }
                let msg = ServerMsg::Lidarr(lidarr.borrow_and_update().clone());
                if send_server(&mut socket, &msg).await.is_err() {
                    break;
                }
            }
            found = cover_searches.recv() => {
                let msg = match found {
                    Ok(search) => ServerMsg::CoverSearch(search),
                    // Missed results are in the next update of the same search.
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if send_server(&mut socket, &msg).await.is_err() {
                    break;
                }
            }
            changed = next_library(&mut library) => {
                if changed.is_err() {
                    library = None;
                    continue;
                }
                let Some(l) = library.as_mut() else { continue };
                let msg = ServerMsg::Library(l.borrow_and_update().clone());
                if send_server(&mut socket, &msg).await.is_err() {
                    break;
                }
            }
            changed = next_playlists(&mut playlists) => {
                if changed.is_err() {
                    playlists = None;
                    continue;
                }
                let Some(p) = playlists.as_mut() else { continue };
                let msg = ServerMsg::Playlists(p.borrow_and_update().clone());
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
            changed = next_update(&mut updates) => {
                let Some(state) = changed else { break };
                if send_server(&mut socket, &ServerMsg::Update(state)).await.is_err() {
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
            Action::Run { .. } | Action::Hello => panic!("{text:?} needs the room"),
        }
    }

    #[test]
    fn room_and_settings_commands_run_the_rest_are_answered_at_once() {
        for text in [
            r#"{"type":"command","id":3,"cmd":{"cmd":"room_set","channel":"main","db":-9}}"#,
            r#"{"type":"command","id":4,"cmd":{"cmd":"room_power","channel":"phones","on":true}}"#,
            r#"{"type":"command","id":5,"cmd":{"cmd":"set_setting","key":"room.cuemix_url","value":""}}"#,
            r#"{"type":"command","id":7,"cmd":{"cmd":"room_meters","on":true}}"#,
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
                error: None,
                note: None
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
