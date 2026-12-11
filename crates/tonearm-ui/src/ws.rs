//! See docs/ARCHITECTURE.md, "Commands from a woken phone".

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Duration;

use leptos::prelude::*;
use tonearm_proto::library::{FixCounts, LibraryStatus};
use tonearm_proto::playlist::PlaylistList;
use tonearm_proto::{
    AutomationReply, ClientMsg, Command, CoverSearch, CoverStatus, HeadphonesState, LidarrState,
    PROTOCOL_VERSION, RoomState, ServerMsg, Station, UpdateState,
};
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{CloseEvent, MessageEvent, WebSocket};

use crate::auto::Autos;
use crate::live::Live;
use crate::perf;

const LOST: &str = "The connection was lost";
/// No `Ack` within this long means the socket is dead.
const ACK_TIMEOUT: Duration = Duration::from_millis(2_500);
/// A "pause" pressed long ago is no longer wanted.
const OUTBOX_MAX_AGE_MS: f64 = 20_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Connected,
    Offline,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Connecting => "Connecting",
            Status::Connected => "Connected",
            Status::Offline => "Offline, retrying",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Conn {
    pub status: RwSignal<Status>,
    pub server_version: RwSignal<Option<String>>,
    /// What the server's beta build was made from; `None` on a release.
    pub server_beta: RwSignal<Option<String>>,
    /// Build hash of the interface the server ships, compared with this page's.
    pub server_ui_build: RwSignal<Option<String>>,
    /// False when the server speaks another protocol version than this build.
    pub protocol_ok: RwSignal<bool>,
    pub rtt_ms: RwSignal<Option<f64>>,
    pub live: Live,
    pub refused: RwSignal<Option<String>>,
    pub room: RwSignal<RoomState>,
    /// The second sound card's volume.
    pub headphones: RwSignal<HeadphonesState>,
    /// The server has said what the room is, so "not configured" is a fact.
    pub room_known: RwSignal<bool>,
    /// The latest meter bytes (main L/R, phones L/R); read by the meters' own frame loop, so
    /// not a signal. Fed only while some card asked for them ([`Conn::watch_meters`]).
    pub meters: StoredValue<[u8; 4]>,
    /// How many cards want meters, and whether the server was asked for them.
    meter_watchers: StoredValue<u32>,
    meters_on: StoredValue<bool>,
    /// `None` until the first list.
    pub radios: RwSignal<Option<Vec<Station>>>,
    pub playlists: RwSignal<PlaylistList>,
    pub ratings: RwSignal<String>,
    pub settings: RwSignal<BTreeMap<String, String>>,
    pub update: RwSignal<Option<UpdateState>>,
    pub library: RwSignal<Option<LibraryStatus>>,
    pub covers: RwSignal<CoverStatus>,
    /// `covers.counts` on its own, for Settings: a screen that read `covers` itself would
    /// share that code with the Covers screen and move it into a chunk Music loads.
    pub cover_counts: RwSignal<tonearm_proto::covers::CoverCounts>,
    pub fixes: RwSignal<FixCounts>,
    /// `fixes.rev` on its own: what an open fixing page watches.
    fixes_rev: RwSignal<u32>,
    pub cover_search: RwSignal<Option<CoverSearch>>,
    pub auto: Autos,
    /// Payloads arrive just before the `Ack` of their command.
    replies: StoredValue<HashMap<u32, AutomationReply>, LocalStorage>,
    pub lidarr: RwSignal<LidarrState>,
    socket: StoredValue<Option<WebSocket>, LocalStorage>,
    pending: StoredValue<Option<(u32, f64)>>,
    waiting: StoredValue<HashMap<u32, AckFn>, LocalStorage>,
    next_id: StoredValue<u32>,
    attempt: StoredValue<u32>,
    outbox: StoredValue<Vec<(Command, f64)>, LocalStorage>,
    /// Bumped by an immediate reconnect so the replaced backoff timer does nothing.
    retry_gen: StoredValue<u32>,
}

type AckFn = Box<dyn FnOnce(Result<Option<String>, String>)>;

impl Conn {
    /// Runs `then` whenever the library or a fixing page's lists changed after now: a fixing
    /// page reads its lists again.
    pub fn on_fixes_changed(&self, then: impl Fn() + 'static) {
        let fixes_rev = self.fixes_rev;
        Effect::new(move |seen: Option<u32>| {
            let rev = fixes_rev.get();
            if seen.is_some_and(|s| s != rev) {
                then();
            }
            rev
        });
    }

    fn new() -> Self {
        Self {
            status: RwSignal::new(Status::Connecting),
            server_version: RwSignal::new(None),
            server_beta: RwSignal::new(None),
            server_ui_build: RwSignal::new(None),
            protocol_ok: RwSignal::new(true),
            rtt_ms: RwSignal::new(None),
            live: Live::new(),
            refused: RwSignal::new(None),
            room: RwSignal::new(RoomState::default()),
            headphones: RwSignal::new(HeadphonesState::default()),
            room_known: RwSignal::new(false),
            meters: StoredValue::new(crate::room::QUIET),
            meter_watchers: StoredValue::new(0),
            meters_on: StoredValue::new(false),
            radios: RwSignal::new(None),
            playlists: RwSignal::new(PlaylistList::default()),
            ratings: RwSignal::new(String::new()),
            settings: RwSignal::new(BTreeMap::new()),
            update: RwSignal::new(None),
            library: RwSignal::new(None),
            covers: RwSignal::new(CoverStatus::default()),
            cover_counts: RwSignal::new(Default::default()),
            fixes: RwSignal::new(FixCounts::default()),
            fixes_rev: RwSignal::new(0),
            cover_search: RwSignal::new(None),
            auto: Autos::new(),
            replies: StoredValue::new_local(HashMap::new()),
            lidarr: RwSignal::new(LidarrState::default()),
            waiting: StoredValue::new_local(HashMap::new()),
            socket: StoredValue::new_local(None),
            pending: StoredValue::new(None),
            next_id: StoredValue::new(1),
            attempt: StoredValue::new(0),
            outbox: StoredValue::new_local(Vec::new()),
            retry_gen: StoredValue::new(0),
        }
    }

    pub fn start() -> Self {
        let conn = Self::new();
        provide_context(conn);
        provide_context(conn.live);
        connect(conn);
        // Back from a locked phone or another app: do not wait out the backoff.
        let wake = Closure::<dyn FnMut()>::new(move || {
            let visible = web_sys::window()
                .and_then(|w| w.document())
                .is_some_and(|d| !d.hidden());
            if visible && conn.socket.with_value(Option::is_none) {
                conn.reconnect_now();
            }
            // A hidden page has no use for meters.
            conn.sync_meters();
        });
        if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
            let _ = doc.add_event_listener_with_callback(
                "visibilitychange",
                wake.as_ref().unchecked_ref(),
            );
        }
        wake.forget();
        conn
    }

    /// A card that shows meters is on screen (`true`) or gone (`false`). The server streams
    /// them only while at least one is, and the page is visible.
    pub fn watch_meters(self, on: bool) {
        self.meter_watchers
            .update_value(|n| *n = if on { *n + 1 } else { n.saturating_sub(1) });
        self.sync_meters();
    }

    fn sync_meters(self) {
        let visible = web_sys::window()
            .and_then(|w| w.document())
            .is_some_and(|d| !d.hidden());
        let want = visible && self.meter_watchers.get_value() > 0;
        if want == self.meters_on.get_value() {
            return;
        }
        if self.send_text(
            &serde_json::to_string(&ClientMsg::Command {
                id: self.take_id(),
                cmd: Command::RoomMeters { on: want },
            })
            .unwrap_or_default(),
        ) {
            self.meters_on.set_value(want);
        }
        if !want {
            self.meters.set_value(crate::room::QUIET);
        }
    }

    pub fn ping(self) {
        let id = self.next_id.get_value();
        self.next_id.set_value(id.wrapping_add(1));
        let msg = ClientMsg::Command {
            id,
            cmd: Command::Ping,
        };
        let Ok(text) = serde_json::to_string(&msg) else {
            return;
        };
        let sent = self.socket.with_value(|s| {
            s.as_ref().is_some_and(|ws| {
                ws.ready_state() == WebSocket::OPEN && ws.send_with_str(&text).is_ok()
            })
        });
        if sent {
            self.pending.set_value(Some((id, perf::now())));
        }
    }

    fn send_text(self, text: &str) -> bool {
        self.socket.with_value(|s| {
            s.as_ref().is_some_and(|ws| {
                ws.ready_state() == WebSocket::OPEN && ws.send_with_str(text).is_ok()
            })
        })
    }

    fn take_id(self) -> u32 {
        let id = self.next_id.get_value();
        self.next_id.set_value(id.wrapping_add(1).max(1));
        id
    }

    pub fn command(self, cmd: Command, done: Option<Callback<Option<String>>>) {
        let id = self.take_id();
        let msg = ClientMsg::Command {
            id,
            cmd: cmd.clone(),
        };
        let sent = serde_json::to_string(&msg)
            .ok()
            .is_some_and(|t| self.send_text(&t));
        let outcome = move |result: Result<Option<String>, String>| {
            if result.is_err() {
                // What the tap guessed may be wrong.
                self.hello();
            }
            match (done, result) {
                (Some(cb), result) => cb.run(result.err()),
                (None, Err(e)) => self.refused.set(Some(e)),
                (None, Ok(_)) => {}
            }
        };
        if !sent {
            outcome(Err("Not connected to the server".to_owned()));
            return;
        }
        self.live.optimistic(&cmd);
        self.waiting.update_value(|w| {
            w.insert(id, Box::new(outcome));
        });
    }

    /// For lock screen and headset buttons: survives a closed or dead socket.
    pub fn deliver(self, cmd: Command) {
        let id = self.take_id();
        let msg = ClientMsg::Command {
            id,
            cmd: cmd.clone(),
        };
        let sent = serde_json::to_string(&msg).is_ok_and(|t| self.send_text(&t));
        if !sent {
            self.queue(cmd);
            self.reconnect_now();
            return;
        }
        self.live.optimistic(&cmd);
        let answered = Rc::new(Cell::new(false));
        let heard = answered.clone();
        let again = cmd.clone();
        self.waiting.update_value(|w| {
            w.insert(
                id,
                Box::new(move |result: Result<Option<String>, String>| {
                    heard.set(true);
                    match result {
                        Ok(_) => {}
                        Err(e) if e == LOST => self.queue(again),
                        Err(e) => {
                            self.hello();
                            self.refused.set(Some(e));
                        }
                    }
                }),
            );
        });
        set_timeout(
            move || {
                if answered.get() {
                    return;
                }
                // Open but dead.
                let _ = self.waiting.try_update_value(|w| w.remove(&id));
                self.queue(cmd);
                self.reconnect_now();
            },
            ACK_TIMEOUT,
        );
    }

    fn queue(self, cmd: Command) {
        let now = perf::now();
        self.outbox.update_value(|o| o.push((cmd, now)));
    }

    /// A socket still connecting is left to finish.
    fn reconnect_now(self) {
        let current = self
            .socket
            .with_value(|s| s.as_ref().map(WebSocket::ready_state));
        match current {
            Some(WebSocket::CONNECTING) => return,
            Some(_) => {
                if let Some(ws) = self.socket.try_update_value(Option::take).flatten() {
                    ws.set_onclose(None);
                    ws.set_onmessage(None);
                    let _ = ws.close();
                }
                lost(self);
            }
            None => {}
        }
        self.retry_gen.update_value(|g| *g = g.wrapping_add(1));
        self.status.set(Status::Connecting);
        connect(self);
    }

    fn flush_outbox(self) {
        let queued = self
            .outbox
            .try_update_value(std::mem::take)
            .unwrap_or_default();
        let now = perf::now();
        for (cmd, at) in queued {
            if now - at <= OUTBOX_MAX_AGE_MS {
                self.command(cmd, None);
            }
        }
    }

    fn hello(self) {
        if let Ok(text) = serde_json::to_string(&ClientMsg::Hello) {
            let _ = self.send_text(&text);
        }
    }

    pub fn send(self, cmd: Command, done: impl FnOnce(Result<(), String>) + 'static) {
        self.send_note(cmd, move |r| done(r.map(|_| ())));
    }

    pub fn send_note(
        self,
        cmd: Command,
        done: impl FnOnce(Result<Option<String>, String>) + 'static,
    ) {
        let id = self.take_id();
        let msg = ClientMsg::Command { id, cmd };
        let sent = serde_json::to_string(&msg).is_ok_and(|text| self.send_text(&text));
        if sent {
            self.waiting.update_value(|w| {
                w.insert(id, Box::new(done));
            });
        } else {
            done(Err("Not connected to the server".to_owned()));
        }
    }

    pub fn send_reply(
        self,
        cmd: Command,
        done: impl FnOnce(Result<Option<AutomationReply>, String>) + 'static,
    ) {
        let id = self.take_id();
        let msg = ClientMsg::Command { id, cmd };
        let sent = serde_json::to_string(&msg).is_ok_and(|text| self.send_text(&text));
        if !sent {
            done(Err("Not connected to the server".to_owned()));
            return;
        }
        self.waiting.update_value(|w| {
            w.insert(
                id,
                Box::new(move |r: Result<Option<String>, String>| {
                    let reply = self.replies.try_update_value(|m| m.remove(&id)).flatten();
                    done(r.map(|_| reply));
                }),
            );
        });
    }

    pub fn send_toast(self, cmd: Command) {
        // Looked up now: the answer arrives outside any component.
        let st = crate::ui::store();
        self.send(cmd, move |r| {
            if let Err(e) = r {
                st.tell(&e);
            }
        });
    }

    fn on_message(self, text: &str) {
        match parse_server_msg(text) {
            Some(ServerMsg::Welcome(w)) => {
                self.attempt.set_value(0);
                self.server_version.set(Some(w.version));
                self.server_beta.set(w.beta);
                self.server_ui_build.set(w.ui_build);
                self.protocol_ok.set(w.protocol == PROTOCOL_VERSION);
                self.status.set(Status::Connected);
                self.ratings.set(String::new());
                // A new connection starts without meters.
                self.meters_on.set_value(false);
                self.sync_meters();
                self.flush_outbox();
            }
            Some(ServerMsg::Snapshot(s)) => self.live.set_snapshot(s),
            Some(ServerMsg::Patch(p)) => {
                if !self.live.apply_patch(p) {
                    self.hello();
                }
            }
            Some(ServerMsg::Room(r)) => {
                self.room.set(r);
                self.room_known.set(true);
            }
            Some(ServerMsg::Headphones(h)) => self.headphones.set(h),
            Some(ServerMsg::RoomMeters(m)) => self.meters.set_value(crate::room::meter_bytes(&m)),
            Some(ServerMsg::Radios(list)) => self.radios.set(Some(list.stations)),
            Some(ServerMsg::Settings(s)) => self.settings.set(s.values),
            Some(ServerMsg::Update(u)) => self.update.set(Some(u)),
            Some(ServerMsg::Library(l)) => self.library.set(Some(l)),
            Some(ServerMsg::Playlists(p)) => self.playlists.set(p),
            Some(ServerMsg::Ratings { list }) => self.ratings.set(list),
            Some(ServerMsg::CoverStatus(c)) => {
                self.cover_counts.set(c.counts);
                self.covers.set(c);
            }
            Some(ServerMsg::Fixes(f)) => {
                self.fixes_rev.set(f.rev);
                self.fixes.set(f);
            }
            Some(ServerMsg::CoverSearch(s)) => self.cover_search.set(Some(s)),
            Some(ServerMsg::Automations(s)) => self.auto.set_state(s),
            Some(ServerMsg::Readings(r)) => self.auto.set_readings(&r),
            Some(ServerMsg::AutomationReply(r)) => {
                let id = match &r {
                    AutomationReply::Saved { id, .. }
                    | AutomationReply::DryRun { id, .. }
                    | AutomationReply::Tested { id, .. } => *id,
                };
                self.replies.update_value(|m| {
                    m.insert(id, r);
                });
            }
            Some(ServerMsg::Lidarr(l)) => self.lidarr.set(l),
            Some(ServerMsg::Ack(ack)) => {
                let waiter = self
                    .waiting
                    .try_update_value(|w| w.remove(&ack.id))
                    .flatten();
                if let Some(done) = waiter {
                    done(ack.error.map_or(Ok(ack.note), Err));
                    return;
                }
                if let Some((id, sent)) = self.pending.get_value()
                    && id == ack.id
                {
                    self.pending.set_value(None);
                    if ack.error.is_none() {
                        self.rtt_ms.set(Some(perf::now() - sent));
                    }
                }
            }
            None => {}
        }
    }
}

fn connect(conn: Conn) {
    let Some(url) = ws_url() else { return };
    let Ok(ws) = WebSocket::new(&url) else {
        schedule_retry(conn);
        return;
    };

    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
        if let Some(text) = ev.data().as_string() {
            conn.on_message(&text);
        }
    });
    ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));

    let on_close = Closure::<dyn FnMut(CloseEvent)>::new(move |_| {
        conn.socket.set_value(None);
        lost(conn);
        conn.status.set(Status::Offline);
        schedule_retry(conn);
    });
    ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));

    // One socket per page: leaking its handlers is the simplest ownership.
    on_message.forget();
    on_close.forget();
    conn.socket.set_value(Some(ws));
}

fn lost(conn: Conn) {
    conn.pending.set_value(None);
    conn.meters_on.set_value(false);
    conn.meters.set_value(crate::room::QUIET);
    conn.live.mark_stale();
    let waiting = conn
        .waiting
        .try_update_value(std::mem::take)
        .unwrap_or_default();
    for (_, done) in waiting {
        done(Err(LOST.to_owned()));
    }
    // Without our link the room cannot be driven; the server resends its state on reconnect.
    conn.room.update(|r| {
        r.connected = false;
        r.error = Some("Not connected to Tonearm".to_owned());
    });
}

fn schedule_retry(conn: Conn) {
    let attempt = conn.attempt.get_value();
    conn.attempt.set_value(attempt.saturating_add(1));
    let delay = backoff_ms(attempt, js_sys::Math::random());
    let generation = conn.retry_gen.get_value();
    set_timeout(
        move || {
            if conn.retry_gen.get_value() != generation || conn.socket.with_value(Option::is_some) {
                return;
            }
            conn.status.set(Status::Connecting);
            connect(conn);
        },
        Duration::from_millis(delay),
    );
}

fn ws_url() -> Option<String> {
    let loc = web_sys::window()?.location();
    ws_url_for(&loc.protocol().ok()?, &loc.host().ok()?)
}

fn ws_url_for(page_protocol: &str, host: &str) -> Option<String> {
    let scheme = match page_protocol {
        "https:" => "wss",
        "http:" => "ws",
        _ => return None,
    };
    Some(format!("{scheme}://{host}/ws"))
}

/// Jitter (`0.0..1.0`, up to 25 %) keeps clients from reconnecting in lockstep.
fn backoff_ms(attempt: u32, jitter: f64) -> u64 {
    let base = (500u64 << attempt.min(5)).min(15_000);
    base + (base as f64 * 0.25 * jitter.clamp(0.0, 1.0)) as u64
}

fn parse_server_msg(text: &str) -> Option<ServerMsg> {
    serde_json::from_str(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_follows_the_page_scheme() {
        assert_eq!(
            ws_url_for("http:", "h:8080").as_deref(),
            Some("ws://h:8080/ws")
        );
        assert_eq!(ws_url_for("https:", "h").as_deref(), Some("wss://h/ws"));
        assert_eq!(ws_url_for("file:", "h"), None);
    }

    #[test]
    fn backoff_grows_then_caps() {
        let ms: Vec<u64> = (0..8).map(|a| backoff_ms(a, 0.0)).collect();
        assert_eq!(ms, [500, 1000, 2000, 4000, 8000, 15_000, 15_000, 15_000]);
        assert_eq!(backoff_ms(0, 1.0), 625);
        assert_eq!(backoff_ms(99, 7.0), 18_750);
    }

    #[test]
    fn welcome_and_ack_parse_and_garbage_does_not() {
        let w =
            parse_server_msg(r#"{"type":"welcome","version":"1.2.3","protocol":1,"admin":false}"#);
        assert!(matches!(w, Some(ServerMsg::Welcome(w)) if w.version == "1.2.3"));
        let a = parse_server_msg(r#"{"type":"ack","id":4}"#);
        assert!(matches!(a, Some(ServerMsg::Ack(a)) if a.id == 4 && a.error.is_none()));
        assert!(parse_server_msg("{").is_none());
        assert!(
            parse_server_msg(r#"{"type":"from_a_newer_server","n":1}"#).is_none(),
            "a message this build does not know is ignored"
        );
    }
}
