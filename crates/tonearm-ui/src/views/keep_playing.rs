use leptos::prelude::*;
use tonearm_proto::keep_playing::Quiet;
use tonearm_proto::{Command, KeepAct, KeepPlaying};

use crate::ui::{Switch, store};
use crate::ws::Conn;

fn act(conn: Conn, act: KeepAct) {
    conn.send(Command::KeepPlaying { act }, |r| {
        if let Err(e) = r {
            store().tell(&e);
        }
    });
}

fn act_with_undo(conn: Conn, which: KeepAct, said: &'static str, failed: impl FnOnce() + 'static) {
    conn.send(Command::KeepPlaying { act: which }, move |r| match r {
        Ok(()) => store().say_undo(said, Callback::new(move |()| act(conn, KeepAct::Undo))),
        Err(e) => {
            store().tell(&e);
            failed();
        }
    });
}

pub(super) fn keep_switch(conn: Conn) -> RwSignal<bool> {
    let server = Memo::new(move |_| conn.keep.with(|k| k.on));
    let on = RwSignal::new(server.get_untracked());
    let failed = move || {
        on.try_set(!on.get_untracked());
    };
    Effect::new(move |_| on.set(server.get()));
    Effect::new(move |_| match (on.get(), server.get_untracked()) {
        (true, false) => conn.send(Command::KeepPlaying { act: KeepAct::On }, move |r| {
            if let Err(e) = r {
                store().tell(&e);
                failed();
            }
        }),
        (false, true) => act_with_undo(conn, KeepAct::Off, "Keep playing is off", failed),
        _ => {}
    });
    on
}

fn status(k: &KeepPlaying, listed: bool) -> &'static str {
    match k.quiet {
        _ if !k.on => "The music stops at the end of your queue.",
        Some(Quiet::ThisQueue) => "Not this time: the music stops at the end of this queue.",
        Some(Quiet::Automation) => "An automation started this queue, so the music stops with it.",
        Some(Quiet::Repeat) => "Nothing is added while repeat is on.",
        Some(Quiet::Stream) => "Nothing is added after a radio station.",
        Some(Quiet::Podcast) => "Nothing is added after a podcast.",
        Some(Quiet::Away) => "Nothing is added: Tonearm was not used for 3 hours.",
        Some(Quiet::RoomOff) => "Nothing is added while the monitors and headphones are off.",
        Some(Quiet::FewSongs) => "Nothing is added: too few songs in the library fit.",
        Some(Quiet::Unplayable) => "Stopped: three songs in a row did not play.",
        None if listed => "Added from your library, to follow your queue.",
        None => "Songs from your library follow when your queue is about to end.",
    }
}

#[component]
pub(super) fn KeepHead(#[prop(into)] listed: Signal<bool>) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let on = keep_switch(conn);
    let held = Memo::new(move |_| {
        conn.keep
            .with(|k| k.on && matches!(k.quiet, Some(Quiet::ThisQueue | Quiet::Automation)))
    });
    view! {
        <div class="kp-hd">
            <h2 class="gh">"Keep playing"</h2>
            {move || {
                if held.get() {
                    view! {
                        <button class="btn ghost sm" type="button" on:click=move |_| act(conn, KeepAct::On)>
                            "Resume"
                        </button>
                    }
                        .into_any()
                } else if listed.get() {
                    view! {
                        <button
                            class="btn ghost sm"
                            type="button"
                            on:click=move |_| act_with_undo(conn, KeepAct::NotThisTime, "The music stops after your queue", || {})
                        >
                            "Not this time"
                        </button>
                    }
                        .into_any()
                } else {
                    ().into_any()
                }
            }}
            <Switch on=on label="Keep playing"/>
        </div>
        <p class="kp-say muted">{move || conn.keep.with(|k| status(k, listed.get()))}</p>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_has_its_own_sentence() {
        let of = |on, quiet, listed| {
            let k = KeepPlaying {
                on,
                quiet,
                songs: Vec::new(),
            };
            status(&k, listed)
        };
        let mut all = vec![
            of(false, None, false),
            of(true, None, false),
            of(true, None, true),
        ];
        for q in [
            Quiet::ThisQueue,
            Quiet::Automation,
            Quiet::Repeat,
            Quiet::Stream,
            Quiet::Podcast,
            Quiet::Away,
            Quiet::RoomOff,
            Quiet::FewSongs,
            Quiet::Unplayable,
        ] {
            all.push(of(true, Some(q), false));
            assert_eq!(of(false, Some(q), false), all[0], "off says only that");
        }
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), n);
    }
}
