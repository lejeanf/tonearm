//! The volume without cuemix-web: the player's own, and a second sound card's, in the boxes
//! the room's outputs use.

use leptos::prelude::*;
use tonearm_proto::Command;

use crate::room;
use crate::ui::{Ic, Knob, Scale};
use crate::ws::{Conn, Status};

/// One dial with its level and mute button. `level` is the server's: while muted, the level
/// unmuting returns to.
#[component]
fn Dial(
    label: &'static str,
    icon: &'static str,
    level: Signal<i32>,
    muted: Signal<bool>,
    disabled: Signal<bool>,
    /// No control to turn: the level shows a dash.
    fixed: Signal<bool>,
    on_set: Callback<u8>,
    on_mute: Callback<bool>,
) -> impl IntoView {
    let value = RwSignal::new(level.get_untracked());
    let hold = room::Hold::new();
    Effect::new(move |_| {
        let v = level.get();
        if !hold.held() {
            value.set(v);
        }
    });
    let throttle = room::Throttle::new();
    let send = move |v: i32| on_set.run(u8::try_from(v.clamp(0, 100)).unwrap_or(0));
    let on_input = Callback::new(move |v: i32| {
        hold.turned();
        throttle.push(v, send);
    });
    view! {
        <div class="lvl" class:off=move || muted.get()>
            <Knob
                value=value
                label=label
                scale=Scale::Percent
                disabled=disabled
                grey=Signal::derive(move || muted.get())
                on_input=on_input
            />
            <div class="dbv">
                {move || {
                    if fixed.get() {
                        "\u{2014}".to_owned()
                    } else {
                        Scale::Percent.text(value.get())
                    }
                }}
            </div>
            <div class="lbl">{label}</div>
            <button
                class="onoff"
                type="button"
                disabled=disabled
                // A label has to hold the word on the button.
                aria-label=move || {
                    format!("{}: {label} power", if muted.get() { "Muted" } else { "On" })
                }
                aria-pressed=move || if muted.get() { "false" } else { "true" }
                on:click=move |_| on_mute.run(!muted.get_untracked())
            >
                <Ic n=icon/>
                {move || if muted.get() { "Muted" } else { "On" }}
            </button>
        </div>
    }
}

#[component]
pub fn Volume() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let live = conn.live;
    let up = Memo::new(move |_| live.mpd_up.get() && !live.stale.get());
    let fixed = Memo::new(move |_| live.audio.with(|a| a.volume.is_none()));
    let phones =
        Memo::new(move |_| conn.headphones.with(|h| h.available) && room::headphones_shown(conn));
    let card_up = Memo::new(move |_| conn.status.get() == Status::Connected);
    view! {
        <section class="levels" class:solo=move || !phones.get() aria-label="Volume">
            <Dial
                label="Volume"
                icon="volume"
                level=Signal::derive(move || {
                    live.audio.with(|a| a.muted_from.or(a.volume).map_or(0, i32::from))
                })
                muted=Signal::derive(move || live.audio.with(|a| a.volume == Some(0)))
                disabled=Signal::derive(move || !up.get() || fixed.get())
                fixed=fixed.into()
                on_set=Callback::new(move |percent| conn.send_toast(Command::SetVolume { percent }))
                on_mute=Callback::new(move |on| conn.send_toast(Command::SetMute { on }))
            />
            {move || {
                phones
                    .get()
                    .then(|| {
                        view! {
                            <Dial
                                label="Headphones"
                                icon="headphones"
                                level=Signal::derive(move || i32::from(conn.headphones.with(|h| h.volume)))
                                muted=Signal::derive(move || conn.headphones.with(|h| h.muted))
                                disabled=Signal::derive(move || !card_up.get())
                                fixed=Signal::derive(|| false)
                                on_set=Callback::new(move |percent| {
                                    conn.send_toast(Command::HeadphonesSet { percent })
                                })
                                on_mute=Callback::new(move |on| {
                                    conn.send_toast(Command::HeadphonesMute { on })
                                })
                            />
                        }
                    })
            }}
        </section>
        <p class="muted pad" role="status" hidden=move || !(up.get() && fixed.get())>
            "This output has no volume control: use your amplifier, or run the installer again."
        </p>
    }
}
