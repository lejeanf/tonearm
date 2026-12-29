use crate::ui::failed;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use tonearm_proto::tidy::SpellingGroup;

use super::tidy::{Writes, plural};
use super::walk::{self, Steps, WalkKey, walk_keys};
use crate::http;
use crate::ui::bump;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Done {
    No,
    Merged,
    Skipped,
}

fn changed(g: &SpellingGroup, keep: &str) -> u32 {
    g.names
        .iter()
        .filter(|n| n.name != keep)
        .map(|n| n.tracks)
        .sum()
}

fn after(now: Done, how: Done) -> Done {
    if now == Done::Merged { now } else { how }
}

fn tally(done: &[Done]) -> String {
    let count = |what: Done| done.iter().filter(|d| **d == what).count();
    format!(
        "{} merged \u{b7} {} skipped \u{b7} {} left",
        count(Done::Merged),
        count(Done::Skipped),
        count(Done::No),
    )
}

#[derive(Clone, Copy)]
struct Walk {
    w: Writes,
    on: RwSignal<bool>,
    groups: StoredValue<Vec<SpellingGroup>>,
    kept: RwSignal<Vec<String>>,
    steps: Steps<Done>,
}

impl Walk {
    fn leave(self) {
        self.on.try_set(false);
    }
}

fn end(walk: Walk) -> impl IntoView {
    walk::end(
        move || walk.steps.done.with(|d| tally(d)),
        Some("The progress card says when the tags are written and lists any file left as it was."),
        move || walk.leave(),
    )
}

fn step(walk: Walk, i: usize, g: SpellingGroup, state: Done) -> impl IntoView {
    let open = state != Done::Merged;
    let total = walk.groups.with_value(Vec::len);
    let title = g.names.first().map(|n| n.name.clone()).unwrap_or_default();
    let tracks = g.names.iter().map(|n| n.tracks).sum::<u32>();
    let sub = format!(
        "{} spellings \u{b7} {}",
        g.names.len(),
        plural(tracks, "track")
    );
    let group = StoredValue::new(g);
    let keep = move || walk.kept.with(|k| k.get(i).cloned().unwrap_or_default());
    let choose = move |name: String| {
        walk.kept.update(|k| {
            if let Some(slot) = k.get_mut(i) {
                *slot = name;
            }
        });
    };
    let can = Memo::new(move |_| open && walk.w.writable());
    let ready = move || can.get() && !walk.steps.writing.get();
    let merge = move || {
        if !untrack(ready) {
            return;
        }
        let name = untrack(keep);
        walk.steps.writing.set(true);
        walk.steps.problem.set(None);
        spawn_local(async move {
            let asked = http::post("/api/tidy/spelling", &json!({ "name": name })).await;
            walk.steps.writing.try_set(false);
            match asked {
                Ok(_) => {
                    bump(walk.w.poll);
                    walk.steps.mark(|now| after(now, Done::Merged));
                }
                Err(e) => {
                    walk.steps.problem.try_set(Some(e.text));
                }
            }
        });
    };
    let skip = move || {
        if !walk.steps.writing.get_untracked() {
            walk.steps.mark(|now| after(now, Done::Skipped));
        }
    };
    let back = move || walk.steps.back();
    let pick = move |key: &str| {
        let nth = key.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        let name = nth.and_then(|n| group.with_value(|g| g.names.get(n).map(|s| s.name.clone())));
        match name {
            Some(name) if open && !walk.steps.writing.get_untracked() => {
                choose(name);
                true
            }
            _ => false,
        }
    };
    walk_keys(move |key, _| {
        match key {
            WalkKey::Leave => walk.leave(),
            WalkKey::Write => merge(),
            WalkKey::Other(key) => return pick(&key),
            WalkKey::Skip => skip(),
            WalkKey::Back => back(),
        }
        true
    });

    let body = match state {
        Done::Merged => view! {
            <p class="ok-msg" role="status">
                {move || format!("Merging into \u{201c}{}\u{201d}.", keep())}
            </p>
        }
        .into_any(),
        Done::No | Done::Skipped => view! {
            <fieldset class="sp-pick" inert=move || walk.steps.writing.get()>
                <legend>"Spelling to keep"</legend>
                {group
                    .with_value(|g| g.names.clone())
                    .into_iter()
                    .map(|n| {
                        let name = StoredValue::new(n.name.clone());
                        view! {
                            <label>
                                <input
                                    type="radio"
                                    name="spelling-to-keep"
                                    prop:checked=move || name.with_value(|v| *v == keep())
                                    on:change=move |_| choose(name.get_value())
                                />
                                {format!("{} \u{b7} {}", n.name, plural(n.tracks, "track"))}
                            </label>
                        }
                    })
                    .collect_view()}
            </fieldset>
            <p class="c-note">
                {move || {
                    let keep = keep();
                    let n = group.with_value(|g| changed(g, &keep));
                    let verb = if n == 1 { "changes" } else { "change" };
                    format!("{} {verb} to \u{201c}{keep}\u{201d}. It can be undone.", plural(n, "track"))
                }}
            </p>
        }
        .into_any(),
    };

    view! {
        <div class="fixstep">
            <div class="sect-h">
                <h2>{title}<small>{sub}</small></h2>
                <span class="fx-count">{format!("{} of {total}", i + 1)}</span>
            </div>
            {walk.steps.bar(i, |d| match d {
                Done::Merged => "written",
                Done::Skipped => "skipped",
                Done::No => "",
            })}
            {body}
            {move || walk.steps.problem.get().map(failed)}
            <div class="btns wrap fx-acts">
                {move || {
                    can.get()
                        .then(|| {
                            view! {
                                <button class="btn" type="button" on:click=move |_| merge()>
                                    "Merge and next"
                                </button>
                            }
                        })
                }}
                <button class="btn ghost" type="button" on:click=move |_| skip()>
                    {if open { "Skip" } else { "Next" }}
                </button>
                {(i > 0)
                    .then(|| {
                        view! {
                            <button class="btn ghost fx-back" type="button" on:click=move |_| back()>
                                "Back"
                            </button>
                        }
                    })}
            </div>
            <p class="fx-keys">
                <kbd>"Enter"</kbd>" merge and next "<kbd>"1"</kbd>"\u{2013}"<kbd>"9"</kbd>" choose "
                <kbd>"S"</kbd>" or "<kbd>"\u{2192}"</kbd>" skip "<kbd>"\u{2190}"</kbd>" back "
                <kbd>"Esc"</kbd>" leave"
            </p>
        </div>
    }
}

#[component]
pub(super) fn FixSpellings(
    w: Writes,
    on: RwSignal<bool>,
    groups: Vec<SpellingGroup>,
) -> impl IntoView {
    let kept = groups
        .iter()
        .map(|g| g.names.first().map(|n| n.name.clone()).unwrap_or_default())
        .collect::<Vec<_>>();
    let walk = Walk {
        w,
        on,
        steps: Steps::new(vec![Done::No; groups.len()]),
        kept: RwSignal::new(kept),
        groups: StoredValue::new(groups),
    };
    let state = Memo::new(move |_| {
        let i = walk.steps.at.get();
        (i, walk.steps.done.with(|d| d.get(i).copied()))
    });
    view! {
        <section aria-label="Fix all spellings">
            {move || {
                let (i, state) = state.get();
                match (walk.groups.with_value(|g| g.get(i).cloned()), state) {
                    (Some(g), Some(state)) => step(walk, i, g, state).into_any(),
                    _ => end(walk).into_any(),
                }
            }}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::tidy::Spelling;

    fn group(names: &[(&str, u32)]) -> SpellingGroup {
        SpellingGroup {
            names: names
                .iter()
                .map(|(name, tracks)| Spelling {
                    name: (*name).to_owned(),
                    tracks: *tracks,
                })
                .collect(),
        }
    }

    #[test]
    fn the_tracks_of_every_other_spelling_change() {
        let g = group(&[("Nova", 12), ("NOVA", 3), ("N\u{f3}va", 1)]);
        assert_eq!(changed(&g, "Nova"), 4, "the kept spelling does not change");
        assert_eq!(changed(&g, "NOVA"), 13);
    }

    #[test]
    fn a_merged_artist_stays_merged_when_passed_again() {
        assert_eq!(
            after(Done::Merged, Done::Skipped),
            Done::Merged,
            "a merge is not forgotten"
        );
        assert_eq!(after(Done::Skipped, Done::Merged), Done::Merged);
        assert_eq!(after(Done::No, Done::Skipped), Done::Skipped);
    }

    #[test]
    fn the_end_counts_each_outcome() {
        let done = [Done::Merged, Done::Skipped, Done::No, Done::Merged];
        assert_eq!(tally(&done), "2 merged \u{b7} 1 skipped \u{b7} 1 left");
    }
}
