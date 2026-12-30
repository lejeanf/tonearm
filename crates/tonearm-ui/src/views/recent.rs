use leptos::prelude::*;
use tonearm_proto::library::IndexAlbum;

use super::music::{album_cover, album_on, waiting};
use crate::library::{Catalog, lib};
use crate::route::Route;
use crate::ui::store;
use crate::ws::Conn;

const PAGE: usize = 60;
const DAY: i64 = 86_400;
const GROUPS: [&str; 4] = [
    "Added today",
    "Added in the last 7 days",
    "Added in the last 30 days",
    "Added earlier",
];

fn group(added: u64, now_s: i64, off_s: i64) -> usize {
    let day = |s: i64| (s + off_s).div_euclid(DAY);
    match day(now_s) - day(i64::try_from(added).unwrap_or(0)) {
        ..=0 => 0,
        1..7 => 1,
        7..30 => 2,
        _ => 3,
    }
}

fn newest(albums: &[IndexAlbum]) -> Vec<&IndexAlbum> {
    let mut all: Vec<&IndexAlbum> = albums.iter().filter(|a| a.added > 0).collect();
    all.sort_by_key(|a| std::cmp::Reverse(a.added));
    all
}

fn tile(c: &Catalog, al: &IndexAlbum) -> impl IntoView + use<> {
    let on = album_on(al.id);
    view! {
        <li class="tilebox">
            <a class="tile" class:now=on aria-current=move || on().then_some("true") href=Route::Album(al.id).href()>
                {album_cover(al, false, false)}
                <span class="tt">{al.title.clone()}</span>
                <span class="muted">{c.artist_name(al.artist).to_owned()}</span>
            </a>
        </li>
    }
}

#[component]
pub fn Recent() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let lib = lib();
    let shown = store().recent_shown;
    move || {
        let Some(c) = lib.catalog.get().filter(|c| !c.idx.albums.is_empty()) else {
            return waiting(conn).into_any();
        };
        let date = js_sys::Date::new_0();
        let now_s = (date.get_time() / 1000.0) as i64;
        let off_s = -(date.get_timezone_offset() as i64) * 60;
        let all = newest(&c.idx.albums);
        let more = all.len() > shown.get();
        let page = &all[..all.len().min(shown.get())];
        let sections = page
            .chunk_by(|a, b| group(a.added, now_s, off_s) == group(b.added, now_s, off_s))
            .map(|albums| {
                let name = GROUPS[group(albums[0].added, now_s, off_s)];
                view! {
                    <section aria-label=name>
                        <h2 class="gh">{name}</h2>
                        <ul class="grid">{albums.iter().map(|al| tile(&c, al)).collect_view()}</ul>
                    </section>
                }
            })
            .collect_view();
        view! {
            {sections}
            {more
                .then(|| {
                    view! {
                        <div class="btns">
                            <button class="btn ghost sm" type="button" on:click=move |_| shown.update(|n| *n += PAGE)>
                                "Show more"
                            </button>
                        </div>
                    }
                })}
        }
        .into_any()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::library::CoverFlag;

    #[test]
    fn days_are_counted_on_the_clock_of_the_reader() {
        let noon = 20_000 * DAY + 12 * 3600;
        let at = |s: i64, off| GROUPS[group(s as u64, noon, off)];
        assert_eq!(at(noon - 11 * 3600, 0), "Added today");
        assert_eq!(at(noon - 13 * 3600, 0), "Added in the last 7 days");
        assert_eq!(at(noon - 13 * 3600, 2 * 3600), "Added today");
        assert_eq!(at(noon - 6 * DAY, 0), "Added in the last 7 days");
        assert_eq!(at(noon - 7 * DAY, 0), "Added in the last 30 days");
        assert_eq!(at(noon - 30 * DAY, 0), "Added earlier");
        assert_eq!(at(noon + 3 * DAY, 0), "Added today");
    }

    #[test]
    fn the_newest_album_comes_first_and_undated_ones_are_left_out() {
        let album = |id, added| IndexAlbum {
            id,
            title: String::new(),
            artist: 1,
            year: None,
            tracks: 1,
            multi_disc: false,
            compilation: false,
            secs: 1,
            format: String::new(),
            cover: CoverFlag::Ok,
            cover_v: String::new(),
            added,
        };
        let all = [album(1, 5), album(2, 0), album(3, 9), album(4, 5)];
        let ids: Vec<u32> = newest(&all).iter().map(|a| a.id).collect();
        assert_eq!(ids, [3, 1, 4]);
    }
}
