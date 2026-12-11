//! "Check this album" on an album page: what the fixing pages would change in this album,
//! one line per problem with the button that leads there.

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::album_check::{AlbumCheck as Check, AlbumProblem, AlbumProblemKind as Kind};

use crate::http;
use crate::route::{Route, intern};
use crate::ui::Ic;

/// The page that looks for what a line of `unchecked` names before its colon.
fn scans(line: &str) -> Option<Route> {
    match line.split(':').next()? {
        "Tags & names" => Some(Route::Tidy),
        "Duplicates" => Some(Route::Duplicates),
        "Covers" => Some(Route::Covers),
        _ => None,
    }
}

fn heading(kind: Kind) -> &'static str {
    match kind {
        Kind::Cover => "Cover",
        Kind::Tags => "Tags",
        Kind::Names => "File names",
        Kind::Duplicates => "Duplicates",
    }
}

fn line(p: AlbumProblem, find_cover: Callback<()>) -> impl IntoView {
    let link = |to: Route, text: &'static str| {
        view! { <a class="btn sm ghost" href=to.href()>{text}</a> }.into_any()
    };
    let button = match p.kind {
        Kind::Cover => view! {
            <button class="btn sm" type="button" on:click=move |_| find_cover.run(())>
                "Find cover"
            </button>
        }
        .into_any(),
        Kind::Tags => link(Route::TidyAlbum(intern(&p.target)), "Fix tags"),
        Kind::Names => link(Route::TidyNames(intern(&p.target)), "See the names"),
        Kind::Duplicates => link(
            p.target
                .parse()
                .map_or(Route::Duplicates, Route::DuplicatesOf),
            "Compare",
        ),
    };
    view! {
        <li>
            <span class="grow">{heading(p.kind)}<small>{p.words}</small></span>
            {button}
        </li>
    }
}

#[component]
pub fn AlbumCheck(album: u32, open: RwSignal<bool>, find_cover: Callback<()>) -> impl IntoView {
    let found = RwSignal::new(None::<Result<Check, String>>);
    spawn_local(async move {
        let r = http::get::<Check>(&format!("/api/library/album/{album}/check")).await;
        found.try_set(Some(r.map_err(String::from)));
    });
    view! {
        <section class="alb-check" aria-labelledby="h-chk">
            <p class="chk-head">
                <strong id="h-chk">"Album check"</strong>
                <button class="btn ghost sm" type="button" on:click=move |_| open.set(false)>"Close"</button>
            </p>
            {move || match found.get() {
                None => view! { <p class="muted" role="status">"Checking\u{2026}"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
                Some(Ok(c)) => {
                    let fine = c.problems.is_empty() && c.unchecked.is_empty();
                    let none = c.problems.is_empty() && !c.unchecked.is_empty();
                    view! {
                        {fine
                            .then(|| {
                                view! {
                                    <p class="ok" role="status">
                                        <Ic n="check"/>
                                        "Nothing to fix: cover, tags, file names and duplicates are fine."
                                    </p>
                                }
                            })}
                        {none.then(|| view! { <p role="status">"Nothing to fix in what could be checked."</p> })}
                        {(!c.problems.is_empty())
                            .then(|| {
                                view! {
                                    <ul aria-label="To fix">
                                        {c.problems.into_iter().map(|p| line(p, find_cover)).collect_view()}
                                    </ul>
                                }
                            })}
                        {c
                            .unchecked
                            .into_iter()
                            .map(|text| {
                                let page = scans(&text);
                                view! {
                                    <p class="muted unchecked">
                                        {format!("Not checked. {text}. ")}
                                        {page.map(|r| view! { <a class="link" href=r.href()>{format!("Open {}", r.label())}</a> })}
                                    </p>
                                }
                            })
                            .collect_view()}
                    }
                        .into_any()
                }
            }}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_that_could_not_run_links_to_the_page_that_scans_it() {
        assert!(scans("Tags & names: not scanned yet") == Some(Route::Tidy));
        assert!(
            scans("Duplicates: the library has not been looked through yet")
                == Some(Route::Duplicates)
        );
        assert!(scans("Something else").is_none());
    }
}
