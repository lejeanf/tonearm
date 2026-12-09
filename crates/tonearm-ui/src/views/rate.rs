//! The heart and ban of a track or an album.
//!
//! `HERE` gives each chunk its own copy of this code. Code that two chunks share is downloaded
//! by every tab (docs/ARCHITECTURE.md, "How to add a lazy screen").

use leptos::prelude::*;
use tonearm_proto::library::LibItem;
use tonearm_proto::{Command, Rating};

use crate::ui::{Ic, store};
use crate::ws::Conn;

/// Album pages and the player, which already share the track list.
pub const IN_MUSIC: u8 = 0;
pub const IN_LISTS: u8 = 1;

/// The item's own rating (a track does not show its album's here), read from the lines of
/// `ServerMsg::Ratings`.
fn rating_of<const HERE: u8>(conn: Conn, item: &LibItem) -> Option<Rating> {
    let album;
    let key = match item {
        LibItem::Track { uri } => uri.as_str(),
        LibItem::Album { id } => {
            album = format!("\t{id}");
            &album
        }
        LibItem::Artist { .. } => return None,
    };
    conn.ratings.with(|list| {
        let line = list.lines().find(|line| line.get(1..) == Some(key))?;
        Some(if line.starts_with('+') {
            Rating::Like
        } else {
            Rating::Dislike
        })
    })
}

/// One of the two buttons; tapping the lit one clears the rating. `class` is `ib` or `tg`.
/// A stream has no rating, so no button.
pub fn rate_button<const HERE: u8>(
    conn: Conn,
    item: LibItem,
    name: &str,
    wanted: Rating,
    class: &'static str,
) -> AnyView {
    if matches!(&item, LibItem::Track { uri } if uri.contains("://")) {
        return ().into_any();
    }
    let st = store();
    let (icon, verb, class) = match (wanted, class) {
        (Rating::Like, "tg") => ("heart", "Like", "tg like"),
        (Rating::Like, _) => ("heart", "Like", "ib like"),
        (Rating::Dislike, "tg") => ("ban", "Dislike", "tg dislike"),
        (Rating::Dislike, _) => ("ban", "Dislike", "ib dislike"),
    };
    let label = format!("{verb} {name}");
    let mine = item.clone();
    let on = move || rating_of::<HERE>(conn, &mine) == Some(wanted);
    let lit = on.clone();
    view! {
        <button
            class=class
            type="button"
            aria-label=label.clone()
            title=label
            aria-pressed=move || if lit() { "true" } else { "false" }
            on:click=move |_| {
                let cmd = Command::Rate {
                    item: item.clone(),
                    rating: (!untrack(&on)).then_some(wanted),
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
