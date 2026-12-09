//! The heart and ban of a track or an album.

use leptos::prelude::*;
use tonearm_proto::library::LibItem;
use tonearm_proto::{Command, Rating};

use crate::ui::{Ic, store};
use crate::ws::Conn;

/// The item's own rating (a track does not show its album's here).
pub fn rating_of(conn: Conn, item: &LibItem) -> Option<Rating> {
    conn.ratings.with(|r| match item {
        LibItem::Track { uri } => r.track(uri),
        LibItem::Album { id } => r.album(*id),
        LibItem::Artist { .. } => None,
    })
}

/// One of the two buttons; tapping the lit one clears the rating. `class` is `ib` or `tg`.
pub fn rate_button(
    conn: Conn,
    item: LibItem,
    name: &str,
    wanted: Rating,
    class: &'static str,
) -> AnyView {
    let st = store();
    let (icon, verb, kind) = match wanted {
        Rating::Like => ("heart", "Like", "like"),
        Rating::Dislike => ("ban", "Dislike", "dislike"),
    };
    let label = format!("{verb} {name}");
    let mine = item.clone();
    let on = Memo::new(move |_| rating_of(conn, &mine) == Some(wanted));
    view! {
        <button
            class=format!("{class} {kind}")
            type="button"
            aria-label=label.clone()
            title=label
            aria-pressed=move || on.get().to_string()
            on:click=move |_| {
                let cmd = Command::Rate {
                    item: item.clone(),
                    rating: (!on.get_untracked()).then_some(wanted),
                };
                conn.send(cmd, move |r| {
                    if let Err(e) = r {
                        st.tell(&e);
                    }
                });
            }
        >
            <Ic n=icon/>
        </button>
    }
    .into_any()
}
