//! The volume without cuemix-web: MPD's own, in the box the room's outputs use.

use std::time::Duration;

use leptos::prelude::*;
use tonearm_proto::{Audio, Command};

use crate::room;
use crate::ui::{Ic, Knob, Scale};
use crate::ws::Conn;

/// The level to show: while muted, the one unmuting returns to.
fn shown(a: &Audio, prev: i32) -> i32 {
    a.muted_from.or(a.volume).map_or(prev, i32::from)
}

#[component]
pub fn Volume() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let live = conn.live;
    let muted = Memo::new(move |_| live.audio.with(|a| a.volume == Some(0)));
    let fixed = Memo::new(move |_| live.audio.with(|a| a.volume.is_none()));
    let up = Memo::new(move |_| live.mpd_up.get() && !live.stale.get());
    let disabled = Signal::derive(move || !up.get() || fixed.get());
    let value = RwSignal::new(live.audio.with_untracked(|a| shown(a, 0)));
    // Older echoes must not pull the dial back while it is turned.
    let held = RwSignal::new(false);
    let grip = StoredValue::new(0u32);
    Effect::new(move |_| {
        let a = live.audio.get();
        if !held.get() {
            value.set(shown(&a, value.get_untracked()));
        }
    });
    let throttle = room::Throttle::new();
    let send = move |v: i32| {
        let percent = u8::try_from(v.clamp(0, 100)).unwrap_or(0);
        conn.send_toast(Command::SetVolume { percent });
    };
    let on_input = Callback::new(move |v: i32| {
        held.set(true);
        let n = grip.get_value().wrapping_add(1);
        grip.set_value(n);
        set_timeout(
            move || {
                if grip.try_get_value() == Some(n) {
                    held.try_set(false);
                }
            },
            Duration::from_millis(800),
        );
        throttle.push(v, send);
    });
    view! {
        <section class="levels solo" aria-label="Volume">
            <div class="lvl" class:off=move || muted.get()>
                <Knob
                    value=value
                    label="Volume"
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
                <div class="lbl">"Volume"</div>
                <button
                    class="onoff"
                    type="button"
                    disabled=disabled
                    // A label has to hold the word on the button.
                    aria-label=move || if muted.get() { "Muted: Volume power" } else { "On: Volume power" }
                    aria-pressed=move || if muted.get() { "false" } else { "true" }
                    on:click=move |_| conn.send_toast(Command::SetMute { on: !muted.get_untracked() })
                >
                    <Ic n="volume"/>
                    {move || if muted.get() { "Muted" } else { "On" }}
                </button>
            </div>
        </section>
        <p class="muted pad" role="status" hidden=move || !(up.get() && fixed.get())>
            "This output has no volume control: use your amplifier, or run the installer again."
        </p>
    }
}
