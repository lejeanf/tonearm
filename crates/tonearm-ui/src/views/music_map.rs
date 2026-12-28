use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::map::{MapStatus, Sound};
use tonearm_proto::setting;
use tonearm_proto::tidy::{grouped, plural};

use super::settings::Group;
use super::updates::bound_switch;
use crate::http;
use crate::ui::Toggle;
use crate::ws::Conn;

fn of(done: u32, all: u32) -> String {
    format!("{} of {}", grouped(done), grouped(all))
}

fn unnamed(s: &MapStatus) -> Option<String> {
    (s.artists_unnamed > 0).then(|| {
        format!(
            "{} left out: no MusicBrainz id in the files",
            plural(s.artists_unnamed, "artist")
        )
    })
}

#[component]
fn Progress(
    label: &'static str,
    count: Signal<String>,
    note: Signal<Option<String>>,
) -> impl IntoView {
    view! {
        <div class="setrow">
            <span class="grow">
                {label}
                {move || note.get().map(|n| view! { <small role="status">{n}</small> })}
            </span>
            <span class="val">{count}</span>
        </div>
    }
}

fn sound_note(s: &MapStatus) -> Option<String> {
    Some(match s.sound {
        Sound::Waiting if s.songs_heard < s.songs => {
            "Goes on when nothing has played for a minute".to_owned()
        }
        Sound::Listening => "Listening now, until you play something".to_owned(),
        Sound::NoHelper => {
            "The helper did not start. Run the Tonearm installer again on the server".to_owned()
        }
        Sound::Failed => format!(
            "Stopped, and tries again tomorrow: {}",
            s.error.as_deref().unwrap_or("no reason was given")
        ),
        _ => return None,
    })
}

#[component]
pub fn MusicMap() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let links = bound_switch(conn, setting::PLAYBACK_ARTIST_LINKS);
    let sound = bound_switch(conn, setting::PLAYBACK_SOUND);
    let status = RwSignal::new(None::<MapStatus>);
    spawn_local(async move {
        while !status.is_disposed() {
            if let Ok(s) = http::get::<MapStatus>("/api/music-map").await {
                status.try_set(Some(s));
            }
            for _ in 0..5 {
                super::host::pause().await;
            }
        }
    });
    let read = move |f: fn(&MapStatus) -> String| {
        Signal::derive(move || status.with(|s| s.as_ref().map(f).unwrap_or_default()))
    };
    let note = move |f: fn(&MapStatus) -> Option<String>| {
        Signal::derive(move || status.with(|s| s.as_ref().and_then(f)))
    };
    let missing =
        Memo::new(move |_| status.with(|s| s.as_ref().is_some_and(|s| s.sound == Sound::Missing)));
    view! {
        <Group title="Radio mix">
            <Toggle
                label="Follow artist links"
                on=links
                hint="Looks up your artists on MusicBrainz and ListenBrainz, one every few seconds: shared members, side projects, similar artists"
            />
            {move || {
                links
                    .get()
                    .then(|| {
                        view! {
                            <Progress
                                label="Artists looked up"
                                count=read(|s| of(s.artists_read, s.artists))
                                note=note(unnamed)
                            />
                        }
                    })
            }}
            {move || {
                if missing.get() {
                    view! {
                        <Toggle
                            label="Follow the sound"
                            on=RwSignal::new(false)
                            disabled=true
                            quiet=true
                            hint="Needs blissify, a free separate program. The install guide says how to add it"
                        />
                    }
                        .into_any()
                } else {
                    view! {
                        <Toggle
                            label="Follow the sound"
                            on=sound
                            hint="While nothing plays, blissify listens to your songs, so that songs that sound alike follow each other"
                        />
                        {move || {
                            sound
                                .get()
                                .then(|| {
                                    view! {
                                        <Progress
                                            label="Songs listened to"
                                            count=read(|s| of(s.songs_heard, s.songs))
                                            note=note(sound_note)
                                        />
                                    }
                                })
                        }}
                    }
                        .into_any()
                }
            }}
        </Group>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_and_trouble_are_said_in_words() {
        let mut s = MapStatus {
            songs: 9800,
            songs_heard: 1204,
            sound: Sound::Waiting,
            ..MapStatus::default()
        };
        assert_eq!(of(s.songs_heard, s.songs), "1,204 of 9,800");
        assert!(sound_note(&s).is_some_and(|n| n.contains("nothing has played")));
        s.sound = Sound::Done;
        assert_eq!(sound_note(&s), None);
        s.sound = Sound::Failed;
        s.error = Some("no such database".into());
        assert!(sound_note(&s).is_some_and(|n| n.ends_with("no such database")));
        assert_eq!(unnamed(&s), None);
        s.artists_unnamed = 1;
        assert!(unnamed(&s).is_some_and(|n| n.starts_with("1 artist left out")));
    }
}
