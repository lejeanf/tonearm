use leptos::prelude::*;
use tonearm_proto::{Command, RoomChannel};

use crate::room;
use crate::ui::{Ic, Knob, Meter, fmt_db};
use crate::ws::Conn;

#[component]
pub fn RoomCard() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let connected = Memo::new(move |_| conn.room.with(|r| r.connected));
    let phones = Memo::new(move |_| room::headphones_shown(conn));
    view! {
        <p class="roomnote" role="status" hidden=move || connected.get()>
            <i></i>
            {move || conn.room.with(|r| format!("The room isn't reachable: {}", room::status(r)))}
        </p>
        <section class="levels" class:solo=move || !phones.get() aria-label="Room audio">
            <Level name="Monitors" icon="volume" channel=RoomChannel::Main/>
            {move || {
                phones
                    .get()
                    .then(|| {
                        view! { <Level name="Headphones" icon="headphones" channel=RoomChannel::Phones/> }
                    })
            }}
        </section>
    }
}

#[component]
fn Level(name: &'static str, icon: &'static str, channel: RoomChannel) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let level = Memo::new(move |_| {
        conn.room.with(|r| match channel {
            RoomChannel::Main => r.main,
            RoomChannel::Phones => r.phones,
        })
    });
    let connected = Memo::new(move |_| conn.room.with(|r| r.connected));
    let value = RwSignal::new(room::shown_db(&level.get_untracked()));
    let hold = room::Hold::new();
    Effect::new(move |_| {
        let l = level.get();
        if !hold.held() {
            value.set(room::shown_db(&l));
        }
    });
    let send = move |db: i32| {
        let cmd = if room::drag_sets_return_level(&level.get_untracked()) {
            Command::RoomReturnLevel { channel, db }
        } else {
            Command::RoomSet { channel, db }
        };
        hold.sent();
        conn.send_toast_then(cmd, move || hold.answered());
    };
    let throttle = room::Throttle::new(Callback::new(send));
    let on_input = Callback::new(move |db: i32| {
        hold.turned();
        throttle.push(db);
    });
    let on = Memo::new(move |_| room::intent(&level.get()));
    let grey = Memo::new(move |_| room::greyed(&level.get()));
    let first = if channel == RoomChannel::Main { 0 } else { 2 };
    view! {
        <div class="lvl room" class:off=move || grey.get()>
            <Knob
                value=value
                label=name
                disabled=Signal::derive(move || !connected.get())
                grey=Signal::derive(move || grey.get())
                on_input=on_input
                on_grip=Callback::new(move |down: bool| {
                    if !down {
                        throttle.flush();
                    }
                    hold.grip(down);
                })
            />
            <Meter first=first/>
            <div class="dbv">
                {move || if grey.get() { "Off".to_owned() } else { fmt_db(value.get()) }}
            </div>
            <div class="lbl">{name}</div>
            <div class="ret" aria-live="polite">
                {move || room::returns_to(grey.get(), value.get())}
            </div>
            <button
                class="onoff"
                class:quiet=move || !on.get()
                type="button"
                disabled=move || !connected.get()
                aria-label=move || format!("{}: {name} power", if on.get() { "On" } else { "Off" })
                aria-pressed=move || if on.get() { "true" } else { "false" }
                on:click=move |_| {
                    conn.send_toast(Command::RoomPower {
                        channel,
                        on: !on.get_untracked(),
                    })
                }
            >
                <Ic n=icon/>
                {move || if on.get() { "On" } else { "Off" }}
            </button>
        </div>
    }
}
