use leptos::prelude::*;
use tonearm_proto::Command;

use super::playlists::{name_form, tracks};
use crate::ui::{Ic, Sheet, store};
use crate::ws::Conn;

#[component]
pub fn AddToPlaylist() -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let creating = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let add = move |to: String, create: bool| {
        let Some(t) = st.add_target.get_untracked() else {
            return;
        };
        conn.send_note(
            Command::PlaylistAdd {
                name: to,
                create,
                add: t.add,
            },
            move |r| match r {
                Ok(note) => {
                    st.add_open.try_set(false);
                    name.try_set(String::new());
                    creating.try_set(false);
                    st.flash(&note.unwrap_or_default());
                }
                Err(e) => st.tell(&e),
            },
        );
    };
    view! {
        <Sheet open=st.add_open title="Add to playlist">
            {move || {
                st.add_target
                    .get()
                    .map(|t| view! { <p class="muted">{t.label}</p> })
            }}
            {move || {
                if creating.get() {
                    name_form(st, name, "Create and add", Box::new(move |n| add(n, true)))
                } else {
                    let list = conn.playlists.get().playlists;
                    view! {
                        <ul class="list">
                            <li>
                                <button class="row add" type="button" on:click=move |_| creating.set(true)>
                                    <span class="ico"><Ic n="plus"/></span>
                                    <span class="rt">"New playlist"</span>
                                </button>
                            </li>
                            {list
                                .into_iter()
                                .map(|p| {
                                    let (n, sub) = (p.name.clone(), tracks(p.tracks));
                                    view! {
                                        <li>
                                            <button class="row" type="button" on:click=move |_| add(n.clone(), false)>
                                                <span class="ico"><Ic n="list-music"/></span>
                                                <span class="rt">{p.name.clone()}<small>{sub}</small></span>
                                            </button>
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                    }
                        .into_any()
                }
            }}
        </Sheet>
    }
}
