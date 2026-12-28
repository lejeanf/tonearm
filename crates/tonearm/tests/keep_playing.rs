#![cfg(unix)]

mod support;

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use support::fake_room::FakeRoom;
use support::*;
use tokio_tungstenite::tungstenite::Message;
use tonearm::autofill::FILE_NAME;
use tonearm::automation::{ClockRef, FixedClock};
use tonearm::map::listen::{Helper, REQUEST, RUNNING, STATUS};
use tonearm::mpd::conn::Endpoint;
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server};
use tonearm::secrets::Secret;
use tonearm::settings::{Settings, Values};
use tonearm_proto::automation::{Action, Rule, Trigger};
use tonearm_proto::keep_playing::Quiet;
use tonearm_proto::library::LibItem;
use tonearm_proto::setting::{
    PLAYBACK_ARTIST_LINKS, PLAYBACK_KEEP_PLAYING, PLAYBACK_KEEP_PLAYING_MODE, PLAYBACK_SOUND,
    ROOM_CUEMIX_URL,
};
use tonearm_proto::{ClientMsg, Command, KeepAct, KeepPlaying, Rating, ServerMsg, Single};

type Failed = Box<dyn std::error::Error>;
type TestResult = Result<(), Failed>;

const LONG: Duration = Duration::from_secs(10);
const SETTLED: Duration = Duration::from_millis(400);
const START_MS: u64 = 1_765_000_000_000;
const THREE_HOURS_MS: u64 = 10_800_000;

fn path(artist: usize, song: usize) -> String {
    format!("Artist {artist}/Album/{song:02}.flac")
}

fn artist(uri: &str) -> &str {
    uri.split('/').next().unwrap_or_default()
}

fn songs(artists: usize, each: usize) -> Vec<FakeSong> {
    let one = |a: usize, n: usize| {
        FakeSong::new(
            &path(a, n),
            &format!("Song {a}-{n}"),
            &format!("Artist {a}"),
            "Album",
            200,
        )
        .date("1975")
        .genre("Krautrock")
    };
    (0..artists)
        .flat_map(|a| (1..=each).map(move |n| (a, n)))
        .map(|(a, n)| one(a, n))
        .collect()
}

struct Rig {
    mpd: MpdRig,
    web: Harness,
    ws: Ws,
    seen: Arc<Mutex<KeepPlaying>>,
    settings: Arc<Settings>,
    clock: Arc<FixedClock>,
    net: Option<SocketAddr>,
    dir: TempDir,
    next: u32,
}

async fn serve(
    mpd: &MpdRig,
    dir: &Path,
    settings: &Arc<Settings>,
    clock: &Arc<FixedClock>,
    net: Option<SocketAddr>,
) -> Result<(Harness, Ws, Arc<Mutex<KeepPlaying>>), Failed> {
    let (player, library) = (mpd.player.clone(), mpd.library.clone());
    let playlists = tonearm::playlists::spawn(tonearm::playlists::PlaylistsConfig {
        client: mpd.client.clone(),
        player: player.clone(),
        library: Some(library.clone()),
    });
    let (state, settings, clock) = (dir.join("state"), settings.clone(), clock.clone());
    let blissify = Some(dir.join("blissify"));
    let web = harness_tuned(None, fixture_assets(), move |cfg| {
        cfg.player = Some(player);
        cfg.library = Some(library);
        cfg.playlists = Some(playlists);
        cfg.state_dir = Some(state);
        cfg.settings = settings;
        cfg.automation_clock = Some(ClockRef(clock));
        cfg.discover_connect_to = net;
        cfg.covers_connect_to = net;
        cfg.listenbrainz_url = Some("http://labs.api.listenbrainz.org".to_owned());
        cfg.cover_urls.musicbrainz = "http://musicbrainz.org".to_owned();
        cfg.map_pause = Some(Duration::from_millis(10));
        cfg.blissify = blissify;
    })
    .await?;
    let seen = Arc::new(Mutex::new(KeepPlaying::default()));
    let (mut watcher, latest) = (connect(&web).await?, seen.clone());
    tokio::spawn(async move {
        while let Some(Ok(message)) = watcher.next().await {
            if let Message::Text(t) = message
                && let Ok(ServerMsg::KeepPlaying(k)) = serde_json::from_str(t.as_ref())
            {
                *latest.lock().unwrap() = k;
            }
        }
    });
    let ws = connect(&web).await?;
    Ok((web, ws, seen))
}

impl Rig {
    async fn start(tag: &str) -> Result<Self, Failed> {
        Self::with(tag, songs(30, 3), Values::new()).await
    }

    async fn with(tag: &str, songs: Vec<FakeSong>, values: Values) -> Result<Self, Failed> {
        Self::reaching(None, tag, songs, values).await
    }

    async fn reaching(
        net: Option<SocketAddr>,
        tag: &str,
        songs: Vec<FakeSong>,
        values: Values,
    ) -> Result<Self, Failed> {
        let dir = TempDir::new(&format!("keep-{tag}"))?;
        let mpd = mpd_rig(FakeMpd::new(songs), &dir, None)?;
        eventually("the library", LONG, || mpd.library.index().built_ms > 0).await?;
        let (settings, clock) = (Settings::in_memory(values), FixedClock::at(START_MS));
        let (web, ws, seen) = serve(&mpd, &dir, &settings, &clock, net).await?;
        Ok(Self {
            mpd,
            web,
            ws,
            seen,
            settings,
            clock,
            net,
            dir,
            next: 1,
        })
    }

    async fn ask(&mut self, cmd: Command) -> Result<Option<String>, Failed> {
        self.next += 1;
        send(&mut self.ws, self.next, cmd).await
    }

    async fn tell(&mut self, cmd: Command) -> TestResult {
        let error = self.ask(cmd.clone()).await?;
        assert_eq!(error, None, "{cmd:?}");
        Ok(())
    }

    async fn play(&mut self, uri: &str) -> TestResult {
        self.tell(Command::LibraryPlay {
            item: LibItem::Track {
                uri: uri.to_owned(),
            },
            shuffle: false,
            from: None,
        })
        .await
    }

    async fn append(&mut self, uri: &str, next: bool) -> TestResult {
        self.tell(Command::LibraryQueue {
            item: LibItem::Track {
                uri: uri.to_owned(),
            },
            next,
        })
        .await
    }

    async fn burst(&mut self, cmds: &[Command]) -> TestResult {
        for cmd in cmds.iter().cloned() {
            self.next += 1;
            let msg = ClientMsg::Command { id: self.next, cmd };
            let text = serde_json::to_string(&msg)?;
            self.ws.send(Message::text(text)).await?;
        }
        let last = self.next;
        let done = |m: &ServerMsg| matches!(m, ServerMsg::Ack(a) if a.id == last).then_some(());
        until(&mut self.ws, done).await
    }

    async fn act(&mut self, act: KeepAct) -> TestResult {
        self.tell(Command::KeepPlaying { act }).await
    }

    async fn options(&mut self, random: Option<bool>, repeat: Option<bool>) -> TestResult {
        self.tell(Command::SetOptions {
            repeat,
            random,
            single: None,
            consume: None,
            crossfade_s: None,
        })
        .await
    }

    fn queue(&self) -> Vec<String> {
        self.mpd.mpd.queue_uris()
    }

    fn not_queued(&self, n: usize) -> Vec<String> {
        let there = self.queue();
        let all = (0..30).flat_map(|a| (1..=3).map(move |s| path(a, s)));
        all.filter(|u| !there.contains(u)).take(n).collect()
    }

    fn view(&self) -> KeepPlaying {
        self.seen.lock().unwrap().clone()
    }

    async fn playing(&self) -> Result<Option<u32>, Failed> {
        let snap = self.mpd.player.subscribe().await.ok_or("no player")?.0;
        Ok(snap.player.current.map(|t| t.id))
    }

    async fn moved_from(&self, before: Option<u32>) -> TestResult {
        for _ in 0..500 {
            if self.playing().await? != before {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Err(format!(
            "the next song: never happened, playing {}, {} in the queue",
            self.mpd.mpd.is_playing(),
            self.queue().len()
        )
        .into())
    }

    async fn end_song(&mut self) -> TestResult {
        let before = self.playing().await?;
        self.mpd.mpd.end_song();
        self.moved_from(before).await
    }

    async fn next_song(&mut self) -> TestResult {
        let before = self.playing().await?;
        self.tell(Command::Next).await?;
        self.moved_from(before).await
    }

    async fn unhurried(&mut self) -> TestResult {
        self.next_song().await?;
        self.three_to_come().await
    }

    async fn play_on(&mut self) -> TestResult {
        let before = self.playing().await?;
        let ids = self.ids().await?;
        let at = ids.iter().position(|id| Some(*id) == before);
        let after = at.and_then(|at| ids.get(at + 1));
        let id = *after.ok_or("the queue ended")?;
        self.tell(Command::PlayFrom { id }).await?;
        self.moved_from(before).await?;
        self.three_to_come().await
    }

    async fn three_to_come(&self) -> TestResult {
        for _ in 0..1000 {
            let snap = self.mpd.player.subscribe().await.ok_or("no player")?.0;
            let at = snap.player.position.ok_or("the music stopped")? as usize;
            if snap.queue.tracks.len() >= at + 4 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Err("three to come: never happened".into())
    }

    fn on_disk(&self, key: &str) -> serde_json::Value {
        let file = self.dir.join("state").join(FILE_NAME);
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let all: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        all[key].clone()
    }

    async fn saved(&self, key: &str, wanted: impl Fn(&serde_json::Value) -> bool) -> TestResult {
        let mut last = serde_json::Value::Null;
        let done = eventually("the file", LONG, || {
            last = self.on_disk(key);
            wanted(&last)
        })
        .await;
        done.map_err(|_| format!("{key} on disk: {last}").into())
    }

    fn tries(&self) -> usize {
        let seen = self.mpd.mpd.commands_seen();
        seen.iter().filter(|c| c.starts_with("addid")).count()
    }

    async fn someone_adds_two_at(&mut self, command: &str) -> TestResult {
        self.act(KeepAct::Off).await?;
        self.play(&path(0, 1)).await?;
        self.queue_of(1).await?;
        self.stays(1).await?;
        let theirs = [path(20, 1), path(21, 1)];
        self.mpd.mpd.cut_in_at(command, &theirs);
        self.act(KeepAct::On).await?;
        self.queue_of(3).await?;
        self.stays(3).await?;
        assert_eq!(self.queue()[1..], theirs, "their songs and no other");
        assert!(self.view().songs.is_empty(), "{:?}", self.view());
        Ok(())
    }

    async fn queue_of(&self, n: usize) -> Result<Vec<String>, Failed> {
        let mut last = 0;
        let done = eventually("the queue", LONG, || {
            last = self.queue().len();
            last == n
        })
        .await;
        done.map_err(|_| format!("{n} songs wanted, {last} there: {:?}", self.view()))?;
        Ok(self.queue())
    }

    async fn quiet(&self, why: Option<Quiet>) -> TestResult {
        let done = eventually("quiet", LONG, || self.view().quiet == why).await;
        done.map_err(|_| format!("{why:?} wanted: {:?}", self.view()).into())
    }

    async fn stays(&self, n: usize) -> TestResult {
        tokio::time::sleep(SETTLED).await;
        assert_eq!(self.queue().len(), n, "{:?}", self.queue());
        Ok(())
    }

    async fn suggested(&self, n: usize) -> Result<KeepPlaying, Failed> {
        eventually("the state", LONG, || self.view().songs.len() == n).await?;
        Ok(self.view())
    }

    async fn ids(&self) -> Result<Vec<u32>, Failed> {
        let snap = self.mpd.player.subscribe().await.ok_or("no player")?.0;
        Ok(snap.queue.tracks.iter().map(|t| t.id).collect())
    }

    async fn restart(&mut self) -> TestResult {
        let again = self.dir.join(format!("again-{}", self.next));
        std::fs::create_dir_all(&again)?;
        self.mpd = mpd_rig(self.mpd.mpd.clone(), &again, None)?;
        eventually("the library", LONG, || {
            self.mpd.library.index().built_ms > 0
        })
        .await?;
        let (web, ws, seen) =
            serve(&self.mpd, &self.dir, &self.settings, &self.clock, self.net).await?;
        (self.web, self.ws, self.seen) = (web, ws, seen);
        Ok(())
    }
}

#[tokio::test]
async fn the_music_goes_on_after_your_last_song() -> TestResult {
    let mut rig = Rig::start("on").await?;
    rig.play(&path(0, 1)).await?;
    let q = rig.queue_of(11).await?;
    assert_eq!(q[0], path(0, 1));
    assert_eq!(q.iter().collect::<HashSet<_>>().len(), 11, "no repeat");
    let view = rig.suggested(10).await?;
    assert!(view.on);
    assert_eq!(view.quiet, None);
    assert_eq!(view.songs[0].why, "Krautrock, 1975");
    let ids = rig.ids().await?;
    let named: Vec<u32> = view.songs.iter().map(|s| s.id).collect();
    assert_eq!(named, ids[1..], "each suggestion is named, in queue order");
    rig.mpd.mpd.end_song();
    rig.stays(11).await?;
    assert!(rig.mpd.mpd.is_playing());
    let plays = rig.mpd.mpd.commands_seen();
    let plays = plays
        .iter()
        .filter(|c| *c == "play" || c.starts_with("play ") || c.starts_with("playid"))
        .count();
    assert_eq!(plays, 1, "only your own play");
    Ok(())
}

#[tokio::test]
async fn it_waits_for_the_end_of_your_queue_and_tops_up_its_own() -> TestResult {
    let mut rig = Rig::start("when").await?;
    for n in 0..5 {
        assert!(rig.mpd.mpd.add_from_outside(&path(n, 1)));
    }
    rig.stays(5).await?;
    rig.tell(Command::Play).await?;
    rig.stays(5).await?;
    for _ in 0..2 {
        rig.tell(Command::Next).await?;
    }
    rig.stays(5).await?;
    rig.tell(Command::Next).await?;
    rig.queue_of(15).await?;
    for _ in 0..8 {
        rig.tell(Command::Next).await?;
    }
    rig.stays(15).await?;
    rig.tell(Command::Next).await?;
    let q = rig.queue_of(23).await?;
    assert_eq!(q.iter().collect::<HashSet<_>>().len(), 23, "no repeat");
    Ok(())
}

#[tokio::test]
async fn nothing_is_added_while_paused_or_stopped() -> TestResult {
    let mut rig = Rig::start("paused").await?;
    assert!(rig.mpd.mpd.add_from_outside(&path(0, 1)));
    rig.stays(1).await?;
    rig.act(KeepAct::Off).await?;
    rig.tell(Command::Play).await?;
    rig.tell(Command::Pause).await?;
    rig.act(KeepAct::On).await?;
    rig.stays(1).await?;
    assert!(!rig.mpd.mpd.is_playing());
    rig.tell(Command::Play).await?;
    rig.queue_of(11).await?;
    Ok(())
}

#[tokio::test]
async fn the_switch_off_takes_the_suggestions_away_and_undo_brings_them_back() -> TestResult {
    let mut rig = Rig::start("off").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    rig.suggested(10).await?;
    rig.act(KeepAct::Off).await?;
    rig.queue_of(1).await?;
    assert_eq!(rig.settings.get(PLAYBACK_KEEP_PLAYING), "off");
    assert!(!rig.suggested(0).await?.on);
    rig.stays(1).await?;
    rig.act(KeepAct::Undo).await?;
    assert_eq!(rig.queue_of(11).await?, before, "the same songs");
    assert_eq!(rig.settings.get(PLAYBACK_KEEP_PLAYING), "on");
    assert!(rig.suggested(10).await?.on);
    let late = rig.ask(Command::KeepPlaying { act: KeepAct::Undo }).await?;
    assert_eq!(late.as_deref(), Some("It is too late to undo that"));
    Ok(())
}

#[tokio::test]
async fn an_undo_at_once_brings_back_the_same_songs() -> TestResult {
    let mut rig = Rig::start("at-once").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    let turns = [KeepAct::NotThisTime, KeepAct::Off];
    for (round, off) in turns.into_iter().cycle().take(10).enumerate() {
        let acts = [off, KeepAct::Undo, off, KeepAct::Undo];
        let cmds = acts.map(|act| Command::KeepPlaying { act });
        rig.burst(&cmds[..2 + 2 * (round / 2 % 2)]).await?;
        rig.stays(11).await?;
        rig.suggested(10).await?;
        assert_eq!(rig.queue(), before, "round {round}");
    }
    Ok(())
}

#[tokio::test]
async fn an_undo_before_the_songs_are_seen_adds_them_once() -> TestResult {
    let mut rig = Rig::start("unseen").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    for round in 0..20 {
        rig.act(KeepAct::Off).await?;
        rig.queue_of(1).await?;
        rig.suggested(0).await?;
        let acts = [KeepAct::On, KeepAct::NotThisTime, KeepAct::Undo];
        rig.burst(&acts.map(|act| Command::KeepPlaying { act }))
            .await?;
        rig.queue_of(11)
            .await
            .map_err(|e| format!("round {round}: {e}"))?;
        rig.stays(11).await?;
    }
    Ok(())
}

#[tokio::test]
async fn song_changes_that_arrive_after_your_taps_are_not_failures() -> TestResult {
    let mut rig = Rig::start("fast").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    rig.burst(&[const { Command::SetVolume { percent: 40 } }; 4])
        .await?;
    for _ in 0..4 {
        rig.end_song().await?;
    }
    rig.stays(11).await?;
    assert_eq!(rig.queue(), before, "nothing was taken away");
    assert_eq!(rig.view().quiet, None);
    Ok(())
}

#[tokio::test]
async fn not_this_time_lasts_until_you_start_something_else() -> TestResult {
    let mut rig = Rig::start("hold").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    rig.act(KeepAct::NotThisTime).await?;
    rig.queue_of(1).await?;
    rig.quiet(Some(Quiet::ThisQueue)).await?;
    assert!(rig.view().on, "the setting stays on");
    rig.act(KeepAct::Undo).await?;
    assert_eq!(rig.queue_of(11).await?, before);
    rig.act(KeepAct::NotThisTime).await?;
    rig.queue_of(1).await?;
    let id = rig.ids().await?[0];
    rig.tell(Command::PlayFrom { id }).await?;
    rig.append(&path(3, 1), false).await?;
    rig.stays(2).await?;
    rig.quiet(Some(Quiet::ThisQueue)).await?;
    rig.play(&path(1, 1)).await?;
    rig.queue_of(11).await?;
    rig.act(KeepAct::NotThisTime).await?;
    rig.queue_of(1).await?;
    rig.tell(Command::QueueClear).await?;
    rig.queue_of(0).await?;
    rig.quiet(None).await?;
    Ok(())
}

#[tokio::test]
async fn repeat_and_single_keep_it_quiet() -> TestResult {
    let mut rig = Rig::start("repeat").await?;
    rig.options(None, Some(true)).await?;
    rig.play(&path(0, 1)).await?;
    rig.quiet(Some(Quiet::Repeat)).await?;
    rig.stays(1).await?;
    rig.options(None, Some(false)).await?;
    rig.queue_of(11).await?;
    rig.options(None, Some(true)).await?;
    rig.queue_of(1).await?;
    rig.options(None, Some(false)).await?;
    rig.queue_of(11).await?;
    let single = Command::SetOptions {
        repeat: None,
        random: None,
        single: Some(Single::On),
        consume: None,
        crossfade_s: None,
    };
    rig.tell(single).await?;
    rig.play(&path(1, 1)).await?;
    rig.quiet(Some(Quiet::Repeat)).await?;
    rig.stays(1).await
}

#[tokio::test]
async fn a_radio_station_is_left_alone() -> TestResult {
    let mut rig = Rig::start("radio").await?;
    let station = station("One", "http://radio.example.com/stream");
    rig.tell(Command::RadioAdd {
        station: Box::new(station),
    })
    .await?;
    let id = until(&mut connect(&rig.web).await?, |m| match m {
        ServerMsg::Radios(r) => r.stations.first().map(|s| s.id),
        _ => None,
    })
    .await?;
    rig.tell(Command::RadioPlay { id }).await?;
    rig.quiet(Some(Quiet::Stream)).await?;
    rig.stays(1).await
}

#[tokio::test]
async fn a_podcast_is_kept_out_of_the_library_and_nothing_follows_it() -> TestResult {
    const EPISODE: &str = "Podcasts/Show/episode-01234567.mp3";
    let mut all = songs(30, 3);
    all.push(FakeSong::new(EPISODE, "Episode", "Host", "Show", 3000));
    let rig = Rig::with("podcast", all, Values::new()).await?;
    let index = rig.mpd.library.index();
    assert!(index.track(EPISODE).is_none(), "a podcast is not music");
    assert!(index.track(&path(0, 1)).is_some());
    rig.mpd.client.run(&format!("add \"{EPISODE}\"")).await?;
    rig.mpd.client.run("play").await?;
    rig.quiet(Some(Quiet::Podcast)).await?;
    rig.stays(1).await
}

fn station(name: &str, url: &str) -> tonearm_proto::radio::StationDraft {
    serde_json::from_value(serde_json::json!({ "name": name, "streams": [url] })).unwrap()
}

#[tokio::test]
async fn your_songs_play_before_the_suggestions() -> TestResult {
    let mut rig = Rig::start("first").await?;
    rig.play(&path(0, 1)).await?;
    let suggested = rig.queue_of(11).await?[1..].to_vec();
    let mine: Vec<String> = (1..=3)
        .map(|n| path(29, n))
        .filter(|u| !suggested.contains(u))
        .collect();
    rig.append(&mine[0], false).await?;
    let wanted = |yours: &[String]| {
        let mut all = vec![path(0, 1)];
        all.extend_from_slice(yours);
        all.extend(suggested.clone());
        all
    };
    let one = wanted(&mine[..1]);
    eventually("your song first", LONG, || rig.queue() == one).await?;
    assert!(rig.mpd.mpd.add_from_outside(&mine[1]));
    let two = wanted(&mine[..2]);
    eventually("another app's too", LONG, || rig.queue() == two).await?;
    rig.suggested(10).await?;
    Ok(())
}

#[tokio::test]
async fn a_song_put_first_leaves_the_suggestions_where_they_are() -> TestResult {
    let mut rig = Rig::start("next").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    let mine = (1..=3)
        .map(|n| path(29, n))
        .find(|u| !before.contains(u))
        .ok_or("all taken")?;
    rig.append(&mine, true).await?;
    let q = rig.queue_of(12).await?;
    assert_eq!(q[1], mine);
    assert_eq!(q[2..], before[1..]);
    rig.stays(12).await?;
    let moves = rig.mpd.mpd.commands_seen();
    assert!(!moves.iter().any(|c| c.starts_with("moveid")));
    Ok(())
}

#[tokio::test]
async fn a_suggestion_moved_among_your_songs_becomes_yours() -> TestResult {
    let mut rig = Rig::start("adopt").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    let mine = rig.not_queued(1).remove(0);
    rig.append(&mine, false).await?;
    rig.queue_of(12).await?;
    eventually("yours first", LONG, || rig.queue()[1] == mine).await?;
    rig.stays(12).await?;
    let ids = rig.ids().await?;
    rig.tell(Command::QueueMove { id: ids[2], to: 1 }).await?;
    let left = rig.suggested(9).await?;
    assert!(left.why(ids[2]).is_none());
    rig.act(KeepAct::NotThisTime).await?;
    assert_eq!(rig.queue_of(3).await?[2], mine);
    Ok(())
}

#[tokio::test]
async fn with_shuffle_it_waits_until_everything_was_played() -> TestResult {
    let mut rig = Rig::start("shuffle").await?;
    rig.options(Some(true), None).await?;
    for n in 0..4 {
        assert!(rig.mpd.mpd.add_from_outside(&path(n, 1)));
    }
    rig.tell(Command::Play).await?;
    rig.stays(4).await?;
    for _ in 0..2 {
        rig.tell(Command::Next).await?;
    }
    rig.stays(4).await?;
    rig.tell(Command::Next).await?;
    rig.queue_of(14).await?;
    rig.suggested(10).await?;
    assert!(rig.mpd.mpd.add_from_outside(&path(9, 1)));
    eventually("yours alone", LONG, || {
        let q = rig.queue();
        q.len() == 5 && q.contains(&path(9, 1))
    })
    .await?;
    rig.stays(5).await
}

#[tokio::test]
async fn turning_shuffle_on_takes_the_suggestions_out() -> TestResult {
    let mut rig = Rig::start("mixing").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    for mine in rig.not_queued(3) {
        rig.append(&mine, false).await?;
    }
    rig.queue_of(14).await?;
    rig.options(Some(true), None).await?;
    rig.queue_of(4).await?;
    rig.stays(4).await
}

#[tokio::test]
async fn a_suggestion_you_take_out_is_not_offered_again() -> TestResult {
    let mut rig = Rig::with("cross", songs(6, 2), Values::new()).await?;
    rig.play(&path(0, 1)).await?;
    eventually("suggestions", LONG, || rig.queue().len() > 3).await?;
    tokio::time::sleep(SETTLED).await;
    let taken = rig.queue()[1].clone();
    let id = rig.ids().await?[1];
    rig.tell(Command::QueueRemove { id }).await?;
    for _ in 0..25 {
        rig.play_on().await?;
        assert!(!rig.queue().contains(&taken), "{taken} came back");
    }
    assert!(rig.queue().len() > 12, "the others do come back");
    Ok(())
}

#[tokio::test]
async fn a_disliked_suggestion_leaves_and_a_disliked_song_is_passed() -> TestResult {
    let mut rig = Rig::start("dislike").await?;
    rig.play(&path(0, 1)).await?;
    let q = rig.queue_of(11).await?;
    let dislike = |uri: &str| Command::Rate {
        item: LibItem::Track {
            uri: uri.to_owned(),
        },
        rating: Some(Rating::Dislike),
    };
    rig.tell(dislike(&q[4])).await?;
    let left = rig.queue_of(10).await?;
    assert!(!left.contains(&q[4]));
    rig.tell(Command::Next).await?;
    tokio::time::sleep(SETTLED).await;
    let nexts = |rig: &Rig| {
        let seen = rig.mpd.mpd.commands_seen();
        seen.iter().filter(|c| *c == "next").count()
    };
    assert_eq!(nexts(&rig), 1);
    rig.tell(dislike(&q[1])).await?;
    eventually("the song is passed", LONG, || nexts(&rig) == 2).await?;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(nexts(&rig), 2, "once");
    Ok(())
}

#[tokio::test]
async fn an_artist_you_skip_twice_is_left_out() -> TestResult {
    let mut rig = Rig::with("skips", songs(6, 12), Values::new()).await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    let mut skips: HashMap<String, usize> = HashMap::new();
    let mut known = 11;
    for at in 1..60 {
        rig.next_song().await?;
        eventually("the queue is settled", LONG, || {
            let (q, view) = (rig.queue().len(), rig.view());
            view.songs.len() + 1 == q && (q > at + 3 || view.quiet == Some(Quiet::FewSongs))
        })
        .await?;
        let q = rig.queue();
        for uri in &q[known.min(q.len())..] {
            let n = skips.get(artist(uri)).copied().unwrap_or(0);
            assert!(n < 2, "{uri} after {n} skips of the artist");
        }
        known = q.len();
        if rig.view().quiet == Some(Quiet::FewSongs) {
            assert!(q.len() < 72, "songs were left, but not their artists");
            return Ok(());
        }
        if at > 1 {
            let passed = q.get(at - 1).ok_or("the queue ended")?;
            *skips.entry(artist(passed).to_owned()).or_default() += 1;
        }
    }
    Err("it never ran out of artists".into())
}

#[tokio::test]
async fn skips_made_while_it_is_adding_are_all_counted() -> TestResult {
    let mut rig = Rig::start("busy").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    for _ in 0..7 {
        rig.next_song().await?;
    }
    let before = rig.tries();
    rig.mpd.mpd.hold(Some("addid"));
    rig.next_song().await?;
    eventually("the adding", LONG, || rig.tries() > before).await?;
    for _ in 0..2 {
        rig.next_song().await?;
    }
    rig.mpd.mpd.hold(None);
    rig.saved("skips", |skips| {
        let counts = skips.as_object().into_iter().flat_map(|s| s.values());
        counts.filter_map(serde_json::Value::as_u64).sum::<u64>() == 9
    })
    .await
}

#[tokio::test]
async fn fast_taps_count_one_skip_for_a_song() -> TestResult {
    let mut rig = Rig::start("taps").await?;
    rig.play(&path(0, 1)).await?;
    let q = rig.queue_of(11).await?;
    rig.tell(Command::Next).await?;
    tokio::time::sleep(SETTLED).await;
    rig.burst(&[const { Command::Next }; 5]).await?;
    rig.saved("skips", |skips| {
        skips.as_object().is_some_and(|s| !s.is_empty())
    })
    .await?;
    let saved = rig.on_disk("skips");
    let skips = saved.as_object().ok_or("no skips")?;
    for (name, n) in skips {
        let passed = q[1..6]
            .iter()
            .filter(|uri| artist(uri).eq_ignore_ascii_case(name));
        let songs = passed.count() as u64;
        assert!(
            n.as_u64() <= Some(songs),
            "{name}: {n} skips of {songs} songs"
        );
    }
    Ok(())
}

#[tokio::test]
async fn taps_before_the_song_changes_count_one_skip() -> TestResult {
    let mut rig = Rig::start("held").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    rig.next_song().await?;
    rig.mpd.mpd.hold(Some("next"));
    let tap = serde_json::to_string(&ClientMsg::Command {
        id: 1,
        cmd: Command::Next,
    })?;
    let mut taps = Vec::new();
    for _ in 0..3 {
        let mut ws = connect(&rig.web).await?;
        ws.send(Message::text(tap.clone())).await?;
        taps.push(ws);
    }
    let counted = |skips: &serde_json::Value| {
        let counts = skips.as_object().into_iter().flat_map(|s| s.values());
        counts.filter_map(serde_json::Value::as_u64).sum::<u64>()
    };
    rig.saved("skips", |skips| counted(skips) >= 1).await?;
    tokio::time::sleep(SETTLED).await;
    let skips = rig.on_disk("skips");
    rig.mpd.mpd.hold(None);
    assert_eq!(
        counted(&skips),
        1,
        "skips counted for one song tapped three times: {skips}"
    );
    Ok(())
}

#[tokio::test]
async fn three_hours_without_you_end_it() -> TestResult {
    let mut rig = Rig::start("away").await?;
    for n in 0..4 {
        assert!(rig.mpd.mpd.add_from_outside(&path(n, 1)));
    }
    rig.tell(Command::Play).await?;
    rig.stays(4).await?;
    rig.clock.set(START_MS + THREE_HOURS_MS);
    for _ in 0..2 {
        rig.mpd.mpd.end_song();
    }
    rig.quiet(Some(Quiet::Away)).await?;
    rig.stays(4).await?;
    rig.tell(Command::RoomRefresh).await?;
    rig.stays(4).await?;
    rig.tell(Command::SetVolume { percent: 40 }).await?;
    rig.queue_of(14).await?;
    rig.quiet(None).await
}

#[tokio::test]
async fn just_under_three_hours_it_goes_on() -> TestResult {
    let mut rig = Rig::start("nearly").await?;
    for n in 0..4 {
        assert!(rig.mpd.mpd.add_from_outside(&path(n, 1)));
    }
    rig.tell(Command::Play).await?;
    rig.stays(4).await?;
    rig.clock.set(START_MS + THREE_HOURS_MS - 1);
    for _ in 0..2 {
        rig.mpd.mpd.end_song();
    }
    rig.queue_of(14).await?;
    Ok(())
}

#[tokio::test]
async fn the_three_hours_begin_at_the_first_start_and_outlast_a_restart() -> TestResult {
    let mut rig = Rig::start("first").await?;
    for n in 0..2 {
        assert!(rig.mpd.mpd.add_from_outside(&path(n, 1)));
    }
    let file = rig.dir.join("state").join(FILE_NAME);
    tokio::time::sleep(SETTLED).await;
    if file.exists() {
        std::fs::remove_file(&file)?;
    }
    rig.restart().await?;
    rig.mpd.client.run("play").await?;
    rig.queue_of(12).await?;
    rig.act(KeepAct::Off).await?;
    rig.queue_of(2).await?;
    rig.act(KeepAct::On).await?;
    rig.queue_of(12).await?;
    rig.mpd.client.run("pause 1").await?;
    let suggested = rig.ids().await?.split_off(2);
    rig.saved("songs", |songs| {
        let kept = songs.as_array().into_iter().flatten();
        let kept = kept.filter_map(|song| song["id"].as_u64());
        kept.eq(suggested.iter().map(|&id| u64::from(id)))
    })
    .await?;
    rig.clock.set(START_MS + THREE_HOURS_MS);
    rig.restart().await?;
    for _ in 0..9 {
        rig.mpd.mpd.end_song();
    }
    rig.mpd.client.run("play").await?;
    rig.quiet(Some(Quiet::Away)).await?;
    rig.stays(12).await
}

#[tokio::test]
async fn a_silent_room_ends_it_and_switching_on_resumes() -> TestResult {
    let room = FakeRoom::start().await;
    let values = Values::from([(ROOM_CUEMIX_URL.to_owned(), room.url())]);
    let mut rig = Rig::with("room", songs(30, 3), values).await?;
    until(&mut connect(&rig.web).await?, |m| match m {
        ServerMsg::Room(r) if r.connected => Some(()),
        _ => None,
    })
    .await?;
    rig.play(&path(0, 1)).await?;
    rig.quiet(Some(Quiet::RoomOff)).await?;
    rig.stays(1).await?;
    let on = Command::RoomPower {
        channel: tonearm_proto::RoomChannel::Main,
        on: true,
    };
    rig.tell(on).await?;
    rig.queue_of(11).await?;
    rig.quiet(None).await
}

#[tokio::test]
async fn a_queue_started_by_an_automation_ends() -> TestResult {
    let mut rig = Rig::start("rule").await?;
    let list = [path(5, 1), path(6, 1)];
    rig.mpd
        .mpd
        .add_stored_playlist("Morning", &[&list[0], &list[1]]);
    let rule = Rule {
        id: 0,
        name: "Morning".into(),
        enabled: true,
        trigger: Trigger::PlaybackStops,
        conditions: vec![],
        actions: vec![Action::PlayPlaylist {
            name: "Morning".into(),
            shuffle: false,
        }],
    };
    rig.tell(Command::RuleSave { rule }).await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    rig.tell(Command::Pause).await?;
    eventually("only the songs of the rule", LONG, || rig.queue() == list).await?;
    rig.quiet(Some(Quiet::Automation)).await?;
    rig.stays(2).await?;
    rig.play(&path(1, 1)).await?;
    rig.queue_of(11).await?;
    Ok(())
}

#[tokio::test]
async fn without_a_player_the_page_stays_connected() -> TestResult {
    let web = harness().await?;
    let mut ws = connect(&web).await?;
    let on = |m: &ServerMsg| match m {
        ServerMsg::KeepPlaying(k) => Some(k.on),
        _ => None,
    };
    assert!(until(&mut ws, on).await?, "on from the start");
    let act = Command::KeepPlaying { act: KeepAct::Off };
    let error = send(&mut ws, 1, act).await?;
    assert_eq!(error.as_deref(), Some("The player is not available"));
    assert_eq!(send(&mut ws, 2, Command::Ping).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_small_library_says_so() -> TestResult {
    let mut rig = Rig::with("small", songs(3, 3), Values::new()).await?;
    rig.play(&path(0, 1)).await?;
    rig.quiet(Some(Quiet::FewSongs)).await?;
    rig.stays(1).await
}

#[tokio::test]
async fn a_missing_song_is_passed_over_and_three_end_it() -> TestResult {
    let mut rig = Rig::start("missing").await?;
    rig.mpd.mpd.refuse(Some("Artist 1/"));
    rig.play(&path(0, 1)).await?;
    eventually("others", LONG, || rig.queue().len() > 7).await?;
    tokio::time::sleep(SETTLED).await;
    assert!(!rig.queue().iter().any(|u| u.starts_with("Artist 1/")));
    rig.act(KeepAct::NotThisTime).await?;
    rig.queue_of(1).await?;
    rig.mpd.mpd.refuse_after(2);
    rig.play(&path(0, 1)).await?;
    rig.queue_of(2).await?;
    rig.stays(2).await?;
    assert_eq!(rig.view().quiet, None, "one song was taken");
    rig.mpd.mpd.refuse(Some(".flac"));
    rig.act(KeepAct::NotThisTime).await?;
    rig.queue_of(1).await?;
    rig.act(KeepAct::On).await?;
    rig.quiet(Some(Quiet::Unplayable)).await?;
    let before = rig.tries();
    tokio::time::sleep(SETTLED).await;
    assert_eq!(rig.tries(), before, "it does not keep trying");
    let log = until(&mut connect(&rig.web).await?, |m| match m {
        ServerMsg::Snapshot(s) => s
            .activity
            .iter()
            .find(|e| e.code == "keep_playing.stopped")
            .map(|e| e.message.clone()),
        _ => None,
    })
    .await?;
    assert!(log.contains("refused three songs"), "{log}");
    rig.mpd.mpd.refuse(None);
    rig.tell(Command::SetVolume { percent: 40 }).await?;
    rig.queue_of(11).await?;
    Ok(())
}

#[tokio::test]
async fn songs_that_end_at_once_stop_it() -> TestResult {
    let mut rig = Rig::start("broken").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    for _ in 0..4 {
        rig.end_song().await?;
    }
    rig.quiet(Some(Quiet::Unplayable)).await?;
    rig.queue_of(5).await?;
    rig.stays(5).await
}

#[tokio::test]
async fn played_suggestions_stay_in_the_queue_when_the_music_stops() -> TestResult {
    let mut rig = Rig::start("stopped").await?;
    rig.play(&path(0, 1)).await?;
    let q = rig.queue_of(11).await?;
    for _ in 0..3 {
        rig.tell(Command::Next).await?;
    }
    rig.mpd.client.run("stop").await?;
    rig.stays(11).await?;
    rig.act(KeepAct::Off).await?;
    assert_eq!(rig.queue_of(4).await?, q[..4]);
    rig.stays(4).await
}

#[tokio::test]
async fn a_restart_still_knows_what_it_suggested() -> TestResult {
    let mut rig = Rig::start("restart").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    let known = rig.suggested(10).await?;
    let file = rig.dir.join("state").join(FILE_NAME);
    let saved = || std::fs::read_to_string(&file).unwrap_or_default();
    eventually("the file", LONG, || saved().contains("Krautrock, 1975")).await?;
    rig.restart().await?;
    assert_eq!(rig.suggested(10).await?.songs, known.songs);
    assert_eq!(rig.queue(), before);
    rig.act(KeepAct::NotThisTime).await?;
    rig.queue_of(1).await?;
    eventually("the hold in the file", LONG, || {
        saved().contains("this_queue")
    })
    .await?;
    rig.restart().await?;
    rig.quiet(Some(Quiet::ThisQueue)).await?;
    rig.stays(1).await
}

#[tokio::test]
async fn a_queue_that_changes_during_the_adding_gets_nothing() -> TestResult {
    let mut rig = Rig::start("during").await?;
    let before = rig.tries();
    rig.someone_adds_two_at("addid").await?;
    assert!(rig.tries() > before, "the adding had begun");
    Ok(())
}

#[tokio::test]
async fn a_song_that_ends_during_the_adding_is_followed() -> TestResult {
    let mut rig = Rig::start("ends-during").await?;
    rig.mpd.mpd.end_song_with(4);
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    rig.stays(11).await?;
    assert!(rig.mpd.mpd.is_playing(), "the music goes on");
    let ids = rig.ids().await?;
    assert_eq!(rig.playing().await?, Some(ids[1]));
    assert_eq!(rig.suggested(10).await?.songs[0].id, ids[1]);
    Ok(())
}

#[tokio::test]
async fn a_station_another_app_starts_during_the_adding_is_left_alone() -> TestResult {
    let mut rig = Rig::start("taken-over").await?;
    let theirs = "http://radio.example.com/stream";
    rig.mpd.mpd.take_over_with(4, theirs);
    rig.play(&path(0, 1)).await?;
    rig.quiet(Some(Quiet::Stream)).await?;
    assert_eq!(rig.queue_of(1).await?, [theirs]);
    rig.stays(1).await?;
    assert!(rig.mpd.mpd.is_playing());
    assert!(rig.view().songs.is_empty(), "{:?}", rig.view());
    Ok(())
}

#[tokio::test]
async fn a_queue_that_changed_before_the_adding_gets_nothing() -> TestResult {
    let mut rig = Rig::start("changed").await?;
    let before = rig.tries();
    rig.someone_adds_two_at("status").await?;
    assert_eq!(rig.tries(), before, "nothing was even tried");
    Ok(())
}

#[tokio::test]
async fn two_starts_at_once_leave_no_suggestion_of_the_first() -> TestResult {
    let mut rig = Rig::start("race").await?;
    for round in 0..15 {
        let (a, b) = (path(round, 1), path(round, 2));
        rig.play(&a).await?;
        rig.play(&b).await?;
        let q = rig.queue_of(11).await?;
        assert_eq!(q[0], b, "round {round}");
        assert!(rig.mpd.mpd.is_playing());
        rig.suggested(10).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_network_output_counts_as_a_listener_in_a_silent_room() -> TestResult {
    let room = FakeRoom::start().await;
    let values = Values::from([(ROOM_CUEMIX_URL.to_owned(), room.url())]);
    let mut rig = Rig::with("stream-out", songs(30, 3), values).await?;
    until(&mut connect(&rig.web).await?, |m| match m {
        ServerMsg::Room(r) if r.connected => Some(()),
        _ => None,
    })
    .await?;
    for (plugin, enabled) in [("alsa", true), ("httpd", false)] {
        rig.mpd.mpd.output(plugin, enabled);
        rig.play(&path(0, 1)).await?;
        rig.stays(1).await?;
        rig.quiet(Some(Quiet::RoomOff)).await?;
    }
    rig.mpd.mpd.output("httpd", true);
    rig.play(&path(1, 1)).await?;
    rig.queue_of(11).await?;
    rig.quiet(None).await
}

#[tokio::test]
async fn your_songs_guide_the_choice_and_its_own_do_not() -> TestResult {
    let mut rig = Rig::start("guide").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    rig.append(&path(20, 1), false).await?;
    eventually("yours is next", LONG, || {
        rig.queue().get(1) == Some(&path(20, 1))
    })
    .await?;
    tokio::time::sleep(SETTLED).await;
    rig.next_song().await?;
    rig.next_song().await?;
    tokio::time::sleep(SETTLED).await;
    let yours = serde_json::json!([path(0, 1), path(20, 1)]);
    rig.saved("recent", |recent| *recent == yours).await
}

#[tokio::test]
async fn only_the_latest_fifty_played_suggestions_stay() -> TestResult {
    let mut rig = Rig::with("fifty", songs(60, 3), Values::new()).await?;
    rig.play(&path(0, 1)).await?;
    let first = rig.queue_of(11).await?;
    for _ in 0..50 {
        rig.unhurried().await?;
    }
    tokio::time::sleep(SETTLED).await;
    assert!(rig.queue().contains(&first[1]), "forty-nine were played");
    rig.unhurried().await?;
    tokio::time::sleep(SETTLED).await;
    assert!(rig.queue().contains(&first[1]), "fifty were played");
    rig.unhurried().await?;
    eventually("the oldest leaves", LONG, || {
        !rig.queue().contains(&first[1])
    })
    .await?;
    tokio::time::sleep(SETTLED).await;
    let q = rig.queue();
    assert_eq!(q[..2], [first[0].clone(), first[2].clone()], "only one");
    rig.unhurried().await?;
    eventually("the next leaves", LONG, || !rig.queue().contains(&first[2])).await?;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(rig.queue()[..2], [first[0].clone(), first[3].clone()]);
    for _ in 0..12 {
        rig.unhurried().await?;
    }
    Ok(())
}

#[tokio::test]
async fn an_emptied_queue_forgets_not_this_time() -> TestResult {
    let mut rig = Rig::start("emptied").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    rig.act(KeepAct::NotThisTime).await?;
    rig.quiet(Some(Quiet::ThisQueue)).await?;
    rig.tell(Command::QueueClear).await?;
    rig.queue_of(0).await?;
    rig.quiet(None).await?;
    assert!(rig.mpd.mpd.add_from_outside(&path(1, 1)));
    rig.mpd.client.run("play").await?;
    rig.queue_of(11).await?;
    Ok(())
}

#[tokio::test]
async fn an_undo_after_some_were_played_brings_back_the_rest() -> TestResult {
    let mut rig = Rig::start("some").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    for _ in 0..3 {
        rig.next_song().await?;
    }
    for off in [KeepAct::NotThisTime, KeepAct::Off] {
        rig.act(off).await?;
        assert_eq!(rig.queue_of(4).await?, before[..4]);
        rig.act(KeepAct::Undo).await?;
        assert_eq!(rig.queue_of(11).await?, before);
        rig.stays(11).await?;
    }
    Ok(())
}

#[tokio::test]
async fn songs_that_end_at_once_stop_it_after_a_tap_too() -> TestResult {
    let mut rig = Rig::start("tapped").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    rig.tell(Command::SetVolume { percent: 40 }).await?;
    for _ in 0..4 {
        rig.end_song().await?;
    }
    rig.quiet(Some(Quiet::Unplayable)).await
}

#[tokio::test]
async fn with_shuffle_the_played_ones_stay_and_the_others_leave() -> TestResult {
    let mut rig = Rig::start("mixed").await?;
    rig.options(Some(true), None).await?;
    assert!(rig.mpd.mpd.add_from_outside(&path(0, 1)));
    rig.tell(Command::Play).await?;
    rig.queue_of(11).await?;
    for _ in 0..3 {
        rig.next_song().await?;
    }
    tokio::time::sleep(SETTLED).await;
    let heard = rig.playing().await?.ok_or("nothing plays")?;
    rig.act(KeepAct::Off).await?;
    rig.queue_of(4).await?;
    rig.stays(4).await?;
    assert!(rig.ids().await?.contains(&heard));
    Ok(())
}

#[tokio::test]
async fn a_disliked_last_song_is_not_cut_short() -> TestResult {
    let mut rig = Rig::start("last").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    rig.next_song().await?;
    rig.tell(Command::SetOptions {
        repeat: None,
        random: None,
        single: Some(Single::On),
        consume: None,
        crossfade_s: None,
    })
    .await?;
    tokio::time::sleep(SETTLED).await;
    for id in rig.ids().await?.split_off(2) {
        rig.tell(Command::QueueRemove { id }).await?;
    }
    let q = rig.queue_of(2).await?;
    tokio::time::sleep(SETTLED).await;
    let last = q.last().ok_or("empty")?.clone();
    let before = rig.playing().await?;
    let item = LibItem::Track { uri: last };
    let rating = Some(Rating::Dislike);
    rig.tell(Command::Rate { item, rating }).await?;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(rig.playing().await?, before);
    assert_eq!(rig.queue(), q);
    Ok(())
}

#[tokio::test]
async fn a_song_that_has_just_started_is_not_removed() -> TestResult {
    let mut rig = Rig::start("started").await?;
    for (round, off) in [KeepAct::NotThisTime, KeepAct::Off]
        .into_iter()
        .cycle()
        .take(10)
        .enumerate()
    {
        rig.act(KeepAct::On).await?;
        rig.play(&path(round, 1)).await?;
        let q = rig.queue_of(11).await?;
        rig.suggested(10).await?;
        let first = rig.playing().await?;
        rig.burst(&[Command::Next, Command::KeepPlaying { act: off }])
            .await?;
        rig.moved_from(first).await?;
        rig.queue_of(2)
            .await
            .map_err(|e| format!("round {round}: {e}"))?;
        rig.stays(2).await?;
        assert_eq!(rig.queue(), q[..2], "round {round}");
        assert_eq!(rig.playing().await?, rig.ids().await?.last().copied());
    }
    Ok(())
}

#[tokio::test]
async fn a_song_disliked_as_it_ends_does_not_take_the_next_one_along() -> TestResult {
    let mut rig = Rig::start("as-it-ends").await?;
    for round in 0..10 {
        rig.play(&path(round, 1)).await?;
        let q = rig.queue_of(11).await?;
        rig.suggested(10).await?;
        rig.next_song().await?;
        tokio::time::sleep(SETTLED).await;
        let item = LibItem::Track { uri: q[1].clone() };
        let rating = Some(Rating::Dislike);
        rig.burst(&[Command::Next, Command::Rate { item, rating }])
            .await?;
        tokio::time::sleep(SETTLED).await;
        let at = rig.playing().await?.ok_or("nothing plays")?;
        let ids = rig.ids().await?;
        assert_eq!(
            ids.iter().position(|id| *id == at),
            Some(2),
            "round {round}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn shuffle_and_a_skip_at_once_still_take_the_suggestions_out() -> TestResult {
    let mut rig = Rig::start("mixing-fast").await?;
    let random = |on| Command::SetOptions {
        repeat: None,
        random: Some(on),
        single: None,
        consume: None,
        crossfade_s: None,
    };
    for round in 0..15 {
        rig.play(&path(round, 1)).await?;
        rig.queue_of(11).await?;
        rig.suggested(10).await?;
        for mine in rig.not_queued(3) {
            rig.append(&mine, false).await?;
        }
        rig.queue_of(14).await?;
        rig.suggested(10).await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        rig.burst(&[random(true), Command::Next]).await?;
        let what = format!("round {round}: all but the one playing");
        let left = || (rig.queue().len(), rig.view().songs.len());
        eventually(&what, LONG, || matches!(left(), (4, 0) | (5, 1))).await?;
        rig.burst(&[random(false)]).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_disliked_song_is_no_failure_and_leaves_your_tap_its_one() -> TestResult {
    let mut rig = Rig::start("excused").await?;
    rig.play(&path(0, 1)).await?;
    let q = rig.queue_of(11).await?;
    rig.next_song().await?;
    let before = rig.playing().await?;
    let item = LibItem::Track { uri: q[1].clone() };
    let rating = Some(Rating::Dislike);
    rig.tell(Command::Rate { item, rating }).await?;
    rig.moved_from(before).await?;
    for _ in 0..3 {
        rig.end_song().await?;
    }
    tokio::time::sleep(SETTLED).await;
    assert_eq!(rig.queue().len(), 11, "one excused, two failed");
    assert_eq!(rig.view().quiet, None);
    rig.end_song().await?;
    rig.quiet(Some(Quiet::Unplayable)).await
}

#[tokio::test]
async fn with_shuffle_a_suggestion_at_the_top_is_still_not_yours() -> TestResult {
    let mut rig = Rig::start("top").await?;
    rig.options(Some(true), None).await?;
    assert!(rig.mpd.mpd.add_from_outside(&path(0, 1)));
    rig.tell(Command::Play).await?;
    rig.queue_of(11).await?;
    let ids = rig.ids().await?;
    let before = rig.playing().await?;
    rig.tell(Command::PlayFrom { id: ids[5] }).await?;
    rig.moved_from(before).await?;
    rig.tell(Command::QueueRemove { id: ids[0] }).await?;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(rig.ids().await?.first(), Some(&ids[1]));
    rig.act(KeepAct::Off).await?;
    rig.queue_of(1).await?;
    rig.stays(1).await?;
    assert_eq!(rig.ids().await?, [ids[5]]);
    Ok(())
}

#[tokio::test]
async fn songs_you_queued_guide_the_choice_before_they_play() -> TestResult {
    let mut all = songs(30, 3);
    let jazz = songs(60, 3).split_off(90);
    all.extend(jazz.into_iter().map(|s| s.date("1960").genre("Jazz")));
    let mut rig = Rig::with("queued", all, Values::new()).await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    let view = rig.suggested(10).await?;
    let jazzy = |v: &KeepPlaying| v.songs.iter().any(|s| s.why == "Jazz, 1960");
    assert!(!jazzy(&view), "{view:?}");
    rig.act(KeepAct::Off).await?;
    rig.queue_of(1).await?;
    rig.append(&path(40, 1), false).await?;
    rig.queue_of(2).await?;
    rig.act(KeepAct::On).await?;
    rig.queue_of(12).await?;
    let view = rig.suggested(10).await?;
    assert!(jazzy(&view), "none like the song you queued: {view:?}");
    Ok(())
}

fn queued_first(before: &[String], yours: &[String]) -> Vec<String> {
    let mut all = vec![before[0].clone()];
    all.extend_from_slice(yours);
    all.extend(before[1..].iter().filter(|u| !yours.contains(u)).cloned());
    all
}

#[tokio::test]
async fn a_suggested_song_you_queue_plays_once() -> TestResult {
    let mut rig = Rig::start("twice").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    let yours = [before[4].clone(), before[2].clone(), before[7].clone()];
    rig.append(&yours[0], false).await?;
    let one = queued_first(&before, &yours[..1]);
    let done = eventually("once, before the others", LONG, || rig.queue() == one).await;
    done.map_err(|_| format!("queued last: {:?}", rig.queue()))?;
    let view = rig.suggested(9).await?;
    let ids = rig.ids().await?;
    assert!(view.why(ids[1]).is_none(), "yours: {view:?}");
    assert!(rig.mpd.mpd.add_from_outside(&yours[1]));
    let two = queued_first(&before, &yours[..2]);
    let done = eventually("another app's once", LONG, || rig.queue() == two).await;
    done.map_err(|_| format!("from another app: {:?}", rig.queue()))?;
    rig.stays(11).await
}

#[tokio::test]
async fn a_suggested_song_you_put_next_plays_once() -> TestResult {
    let mut rig = Rig::start("twice-next").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    let yours = [before[6].clone()];
    rig.append(&yours[0], true).await?;
    let wanted = queued_first(&before, &yours);
    let done = eventually("once, next", LONG, || rig.queue() == wanted).await;
    done.map_err(|_| format!("put next: {:?}", rig.queue()))?;
    rig.suggested(9).await?;
    rig.stays(11).await
}

#[tokio::test]
async fn an_undo_does_not_double_a_song_you_queued_meanwhile() -> TestResult {
    let mut rig = Rig::start("twice-undo").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    rig.suggested(10).await?;
    rig.act(KeepAct::NotThisTime).await?;
    rig.queue_of(1).await?;
    let yours = [before[3].clone()];
    rig.append(&yours[0], false).await?;
    rig.queue_of(2).await?;
    rig.act(KeepAct::Undo).await?;
    let wanted = queued_first(&before, &yours);
    let done = eventually("once after undo", LONG, || rig.queue() == wanted).await;
    done.map_err(|_| format!("after undo: {:?}", rig.queue()))?;
    rig.stays(11).await
}

#[tokio::test]
async fn a_suggestion_that_plays_can_be_queued_again() -> TestResult {
    let mut rig = Rig::start("again").await?;
    rig.play(&path(0, 1)).await?;
    let before = rig.queue_of(11).await?;
    rig.end_song().await?;
    rig.append(&before[1], false).await?;
    let mut wanted = before.clone();
    wanted.insert(2, before[1].clone());
    let done = eventually("again after it", LONG, || rig.queue() == wanted).await;
    done.map_err(|_| format!("played and queued: {:?}", rig.queue()))?;
    rig.stays(12).await?;
    assert!(rig.mpd.mpd.is_playing());
    Ok(())
}

#[tokio::test]
async fn songs_you_already_heard_may_be_suggested_in_a_small_library() -> TestResult {
    for shuffle in [false, true] {
        let mut rig = Rig::with("heard", songs(12, 1), Values::new()).await?;
        rig.options(Some(shuffle), None).await?;
        for n in 0..12 {
            assert!(rig.mpd.mpd.add_from_outside(&path(n, 1)));
        }
        rig.tell(Command::Play).await?;
        rig.stays(12).await?;
        for _ in 0..11 {
            rig.next_song().await?;
        }
        eventually("suggestions", LONG, || rig.queue().len() > 12).await?;
        tokio::time::sleep(SETTLED).await;
        if shuffle {
            let (first, before) = (rig.ids().await?[0], rig.playing().await?);
            if before != Some(first) {
                rig.tell(Command::PlayFrom { id: first }).await?;
                rig.moved_from(before).await?;
            }
            tokio::time::sleep(SETTLED).await;
        }
        let there = rig.queue().len();
        assert!(there > 12, "shuffle {shuffle}: taken out again");
        let removed = rig.mpd.mpd.commands_seen();
        let removed = removed.iter().filter(|c| c.starts_with("deleteid")).count();
        assert_eq!(removed, 0, "shuffle {shuffle}");
        rig.stays(there).await?;
    }
    Ok(())
}

#[tokio::test]
async fn every_genre_of_a_song_counts() -> TestResult {
    let mut all = songs(12, 1);
    for s in &mut all {
        s.genre = "Opera".into();
    }
    all[0].genre = "Electronic\nKrautrock".into();
    all[5].genre = "Folk\nKrautrock".into();
    all[7].genre = "Rock; Krautrock".into();
    let mut rig = Rig::with("genres", all, Values::new()).await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    let first: HashSet<String> = rig.queue()[1..3].iter().cloned().collect();
    assert_eq!(first, HashSet::from([path(5, 1), path(7, 1)]));
    let view = rig.suggested(10).await?;
    for s in &view.songs[..2] {
        assert_eq!(s.why, "Krautrock, 1975", "the genre they share is named");
    }
    Ok(())
}

fn plays(rig: &Rig) -> Vec<serde_json::Value> {
    let text = std::fs::read_to_string(rig.dir.join("state").join("plays.jsonl"));
    let lines = text.unwrap_or_default();
    lines
        .lines()
        .map(|l| serde_json::from_str(l).expect(l))
        .collect()
}

#[tokio::test]
async fn plays_and_skips_are_written_down_and_outlast_a_restart() -> TestResult {
    let mut rig = Rig::start("plays").await?;
    rig.play(&path(0, 1)).await?;
    let q = rig.queue_of(11).await?;
    rig.suggested(10).await?;
    rig.end_song().await?;
    rig.next_song().await?;
    eventually("two lines", LONG, || plays(&rig).len() == 2).await?;
    let two = plays(&rig);
    assert_eq!(two[0]["uri"], path(0, 1));
    assert_eq!(
        (&two[0]["ours"], &two[0]["end"]),
        (&false.into(), &"left".into())
    );
    assert_eq!(two[0]["after"], serde_json::Value::Null);
    assert_eq!(two[1]["uri"], q[1]);
    assert_eq!(
        (&two[1]["ours"], &two[1]["end"]),
        (&true.into(), &"skipped".into())
    );
    assert_eq!(two[1]["after"], path(0, 1));
    assert_eq!(two[1]["why"], "Krautrock, 1975");
    assert_eq!(two[1]["of_ms"], 200_000);
    assert_eq!(two[1]["at"], START_MS);
    rig.restart().await?;
    rig.next_song().await?;
    eventually("a third line", LONG, || plays(&rig).len() == 3).await?;
    assert_eq!(plays(&rig)[..2], two, "the older ones stay");
    Ok(())
}

#[tokio::test]
async fn a_song_cut_off_by_a_new_queue_is_written_down_once() -> TestResult {
    let mut rig = Rig::start("cutoff").await?;
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    rig.play(&path(3, 1)).await?;
    eventually("one line", LONG, || plays(&rig).len() == 1).await?;
    let first = &plays(&rig)[0];
    assert_eq!(first["uri"], path(0, 1));
    assert_eq!(first["end"], "left", "starting something else is no skip");
    rig.queue_of(11).await?;
    rig.stays(11).await?;
    assert_eq!(plays(&rig).len(), 1);
    Ok(())
}

fn mbid(n: usize) -> String {
    format!("11111111-aaaa-4bbb-8ccc-{n:012}")
}

type Asked = Arc<Mutex<Vec<String>>>;

async fn the_net() -> Result<(SocketAddr, Asked), Failed> {
    use axum::extract::{RawQuery, Request, State};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    async fn answer(
        State(log): State<Asked>,
        RawQuery(q): RawQuery,
        r: Request,
    ) -> axum::response::Response {
        let asked = format!("{}?{}", r.uri().path(), q.unwrap_or_default());
        log.lock().unwrap().push(asked.clone());
        let is = |n: usize| asked.contains(&mbid(n));
        let member = serde_json::json!({"relations": [{
            "type": "member of band", "target-type": "artist", "direction": "backward",
            "artist": {"id": mbid(900), "name": "Shared Person"},
        }]});
        let similar = serde_json::json!([
            {"artist_mbid": mbid(7), "name": "Artist 7", "score": 90},
            {"artist_mbid": mbid(800), "name": "A Stranger", "score": 80},
        ]);
        if asked.starts_with("/ws/2/artist/") {
            if is(0) || is(4) {
                return axum::Json(member).into_response();
            }
            return axum::Json(serde_json::json!({"relations": []})).into_response();
        }
        if asked.starts_with("/similar-artists/") && is(0) {
            return axum::Json(similar).into_response();
        }
        StatusCode::NOT_FOUND.into_response()
    }
    let asked = Asked::default();
    let app = axum::Router::new()
        .fallback(answer)
        .with_state(asked.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((addr, asked))
}

fn named_artists() -> Vec<FakeSong> {
    let mut all = songs(12, 1);
    for (n, s) in all.iter_mut().enumerate() {
        s.mb_artist = mbid(n);
        s.genre = String::new();
        s.date = String::new();
    }
    all
}

#[tokio::test]
async fn nothing_is_asked_about_your_artists_until_you_switch_it_on() -> TestResult {
    let (net, asked) = the_net().await?;
    let mut rig = Rig::reaching(Some(net), "links-off", named_artists(), Values::new()).await?;
    assert_eq!(rig.settings.get(PLAYBACK_ARTIST_LINKS), "off");
    rig.play(&path(0, 1)).await?;
    rig.queue_of(11).await?;
    rig.stays(11).await?;
    assert_eq!(*asked.lock().unwrap(), [""; 0], "off by default");
    Ok(())
}

#[tokio::test]
async fn linked_artists_come_first_and_the_reason_names_the_link() -> TestResult {
    let (net, asked) = the_net().await?;
    let values = Values::from([(PLAYBACK_ARTIST_LINKS.to_owned(), "on".to_owned())]);
    let mut rig = Rig::reaching(Some(net), "links-on", named_artists(), values).await?;
    let file = rig.dir.join("state").join(tonearm::map::FILE_NAME);
    eventually("the links", Duration::from_secs(40), || file.is_file()).await?;
    rig.play(&path(0, 1)).await?;
    let q = rig.queue_of(11).await?;
    let first: HashSet<String> = q[1..3].iter().cloned().collect();
    assert_eq!(first, HashSet::from([path(4, 1), path(7, 1)]));
    let view = rig.suggested(10).await?;
    let mut why: Vec<&str> = view.songs[..2].iter().map(|s| s.why.as_str()).collect();
    why.sort_unstable();
    assert_eq!(
        why,
        ["Shares a member with Artist 0", "Similar to Artist 0"]
    );
    let before = asked.lock().unwrap().len();
    assert_eq!(before, 24, "each artist once at each place");
    let sent = asked.lock().unwrap().join(" ");
    assert!(
        !sent.contains("Artist") && !sent.contains(".flac"),
        "{sent}"
    );
    rig.settings.set(PLAYBACK_ARTIST_LINKS, "off")?;
    rig.restart().await?;
    rig.play(&path(4, 1)).await?;
    eventually("the links kept", LONG, || {
        let first = rig.view().songs.first().map(|s| s.why.clone());
        first.as_deref() == Some("Shares a member with Artist 4")
    })
    .await?;
    assert_eq!(asked.lock().unwrap().len(), before, "and not asked again");
    Ok(())
}

fn listing(root: &Path, sounds: &[(String, f32)]) -> String {
    let one = |(uri, n): &(String, f32)| {
        let numbers = vec![n.to_string(); 23].join(", ");
        let path = root.join(uri);
        format!(
            "{}: Analysis (Version 2) {{ }} /* [{numbers}] */",
            path.display()
        )
    };
    sounds.iter().map(one).collect::<Vec<_>>().join("\n")
}

fn fake_blissify(dir: &Path, analyse: &str, listing: &str) -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let program = dir.join("blissify");
    let list = dir.join("listing");
    std::fs::write(&list, listing)?;
    let (list, args) = (list.display(), dir.join("args"));
    let script = format!(
        "#!/bin/sh\necho \"$MPD_HOST $*\" >> {}\n[ \"$1\" = list-db ] && exec /bin/cat {list}\n{analyse}\n",
        args.display()
    );
    std::fs::write(&program, script)?;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

const LOCKED: &str = "s3cret @word";

fn locked_mpd(dir: &Path) -> std::io::Result<Server> {
    let mpd = FakeMpd::new(songs(1, 1)).with_password(LOCKED);
    Ok(serve_fake(&mpd, dir)?.0)
}

fn helper(dir: &Path) -> Helper {
    Helper {
        program: dir.join("blissify"),
        state_dir: dir.join("state"),
        music_root: dir.join("music"),
        mpd: Endpoint::Unix(dir.join("mpd.sock")),
        password: Some(Secret::new(LOCKED)),
        look_every: Duration::from_millis(20),
    }
}

fn result_of(dir: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(dir.join("state").join(STATUS)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

#[tokio::test]
async fn the_helper_runs_blissify_on_one_core_and_keeps_its_numbers() -> TestResult {
    let dir = TempDir::new("listen-whole")?;
    let _mpd = locked_mpd(&dir)?;
    let state = dir.join("state");
    std::fs::create_dir_all(&state)?;
    fake_blissify(
        &dir,
        "exit 0",
        &listing(&dir.join("music"), &[(path(1, 1), 0.5)]),
    )?;
    helper(&dir).run().await?;
    assert!(
        !dir.join("args").exists(),
        "nothing is run without a request"
    );
    std::fs::write(state.join(REQUEST), "42")?;
    helper(&dir).run().await?;
    assert_eq!(result_of(&dir)["done_for"], 42);
    assert!(!state.join(REQUEST).exists() && !state.join(RUNNING).exists());
    let kept = std::fs::read_to_string(state.join(tonearm::map::sound::FILE_NAME))?;
    assert!(kept.contains(&path(1, 1)), "{kept}");
    let args = std::fs::read_to_string(dir.join("args"))?;
    let first = args.lines().next().unwrap_or_default();
    let door = state.join("blissify/mpd").display().to_string();
    assert!(
        first.starts_with(&format!("{door} init --number-cores 1 ")),
        "{args}"
    );
    assert!(!args.contains(LOCKED), "the password stays in Tonearm");
    Ok(())
}

#[tokio::test]
async fn blissify_ends_at_once_when_music_starts() -> TestResult {
    let dir = TempDir::new("listen-stop")?;
    let _mpd = locked_mpd(&dir)?;
    let state = dir.join("state");
    std::fs::create_dir_all(&state)?;
    let pid = dir.join("pid");
    fake_blissify(
        &dir,
        &format!("echo $$ > {}\nexec /bin/sleep 60", pid.display()),
        "",
    )?;
    std::fs::write(state.join(REQUEST), "42")?;
    let run = tokio::spawn({
        let helper = helper(&dir);
        async move { helper.run().await }
    });
    let there = || std::fs::read_to_string(&pid).is_ok_and(|p| p.ends_with('\n'));
    eventually("blissify", LONG, there).await?;
    std::fs::remove_file(state.join(RUNNING))?;
    tokio::time::timeout(Duration::from_secs(4), run).await???;
    let pid = std::fs::read_to_string(&pid)?;
    assert!(!Path::new("/proc").join(pid.trim()).exists(), "still there");
    assert_eq!(result_of(&dir)["done_for"], serde_json::Value::Null);
    assert_eq!(
        result_of(&dir)["error"],
        serde_json::Value::Null,
        "no failure"
    );
    Ok(())
}

#[tokio::test]
async fn blissify_reaches_an_mpd_that_asks_for_a_password() -> TestResult {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let dir = TempDir::new("listen-door")?;
    let _mpd = locked_mpd(&dir)?;
    let state = dir.join("state");
    std::fs::create_dir_all(&state)?;
    fake_blissify(&dir, "exec /bin/sleep 60", "")?;
    std::fs::write(state.join(REQUEST), "42")?;
    let run = tokio::spawn({
        let helper = helper(&dir);
        async move { helper.run().await }
    });
    let args = dir.join("args");
    let there = || std::fs::read_to_string(&args).is_ok_and(|a| a.ends_with('\n'));
    eventually("blissify", LONG, there).await?;
    let given = std::fs::read_to_string(&args)?;
    let host = given.split(" init ").next().unwrap_or_default().to_owned();
    for _ in 0..2 {
        let mut mpd = BufReader::new(tokio::net::UnixStream::connect(&host).await?);
        let mut line = String::new();
        mpd.read_line(&mut line).await?;
        assert!(line.starts_with("OK MPD "), "{line}");
        mpd.write_all(b"status\n").await?;
        line.clear();
        mpd.read_line(&mut line).await?;
        assert!(!line.starts_with("ACK"), "{line}");
    }
    std::fs::remove_file(state.join(RUNNING))?;
    tokio::time::timeout(Duration::from_secs(4), run).await???;
    assert!(!Path::new(&host).exists(), "the way in is closed");
    std::fs::write(state.join(REQUEST), "42")?;
    let wrong = Helper {
        password: Some(Secret::new("wrong")),
        ..helper(&dir)
    };
    wrong.run().await?;
    let error = result_of(&dir)["error"].to_string();
    assert!(error.contains("MPD refused the password"), "{error}");
    Ok(())
}

#[tokio::test]
async fn blissify_starts_over_when_the_music_folder_changes() -> TestResult {
    let dir = TempDir::new("listen-moved")?;
    let _mpd = locked_mpd(&dir)?;
    let (state, folder) = (dir.join("state"), dir.join("state").join("blissify"));
    std::fs::create_dir_all(&state)?;
    let keeps = format!(
        r#"if [ "$1" = init ]; then
for ROOT; do :; done
[ -e {0}/songs.db ] && exit 4
echo "{{\"mpd_base_path\": \"$ROOT\"}}" > {0}/config.json
echo "$ROOT" > {0}/songs.db
fi"#,
        folder.display()
    );
    let ran = |root: &str| {
        let helper = Helper {
            music_root: dir.join(root),
            ..helper(&dir)
        };
        let (state, dir) = (state.clone(), &dir);
        async move {
            let _ = std::fs::remove_file(dir.join("args"));
            std::fs::write(state.join(REQUEST), "42")?;
            helper.run().await?;
            assert_eq!(result_of(dir)["error"], serde_json::Value::Null);
            let args = std::fs::read_to_string(dir.join("args"))?;
            let verb = args.split(' ').nth(1).unwrap_or_default().to_owned();
            Ok::<_, Failed>(verb)
        }
    };
    fake_blissify(&dir, &keeps, "")?;
    assert_eq!(ran("music").await?, "init");
    assert_eq!(ran("music").await?, "update", "goes on from there");
    assert_eq!(ran("moved").await?, "init", "another folder");
    let base = std::fs::read_to_string(folder.join("songs.db"))?;
    assert!(base.trim().ends_with("/moved"), "{base}");
    assert_eq!(ran("moved").await?, "update");
    Ok(())
}

#[tokio::test]
async fn a_failure_of_blissify_is_told_in_its_own_words() -> TestResult {
    let dir = TempDir::new("listen-fail")?;
    let _mpd = locked_mpd(&dir)?;
    std::fs::create_dir_all(dir.join("state"))?;
    fake_blissify(&dir, "echo 'no such database' >&2\nexit 3", "")?;
    std::fs::write(dir.join("state").join(REQUEST), "42")?;
    helper(&dir).run().await?;
    let error = result_of(&dir)["error"].to_string();
    assert!(error.contains("no such database"), "{error}");
    assert!(!dir.join("state").join(RUNNING).exists());
    Ok(())
}

#[tokio::test]
async fn after_a_failure_the_switch_asks_again_at_once() -> TestResult {
    let rig = Rig::with("sound-again", songs(3, 1), Values::new()).await?;
    let state = rig.dir.join("state");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let failed = serde_json::json!({ "at_ms": now.as_millis() as u64, "error": "no player" });
    std::fs::write(state.join(STATUS), failed.to_string())?;
    fake_blissify(&rig.dir, "exit 0", "")?;
    tokio::time::sleep(SETTLED).await;
    assert!(!state.join(REQUEST).exists(), "a failure waits");
    let (_, status) = http_json(rig.web.addr, "GET", "/api/music-map", None).await?;
    assert_eq!(status["sound"], "failed");
    rig.settings.set(PLAYBACK_SOUND, "off")?;
    eventually("forgotten", LONG, || !state.join(STATUS).exists()).await?;
    assert!(!state.join(REQUEST).exists(), "off");
    rig.settings.set(PLAYBACK_SOUND, "on")?;
    eventually("a request", LONG, || state.join(REQUEST).exists()).await?;
    Ok(())
}

#[tokio::test]
async fn songs_that_sound_alike_follow_and_only_silence_asks_for_more() -> TestResult {
    let mut all = songs(60, 1);
    for s in &mut all {
        s.genre = String::new();
        s.date = String::new();
    }
    let sounds: Vec<(String, f32)> = (0..60)
        .map(|n| {
            let near = n == 0 || n == 41;
            (path(n, 1), if near { 0.0 } else { 0.5 + n as f32 / 120.0 })
        })
        .collect();
    let tag = "sound";
    let dir = TempDir::new("sound-program")?;
    let mut rig = Rig::with(tag, all, Values::new()).await?;
    fake_blissify(&rig.dir, "exit 0", &listing(&dir.join("music"), &sounds))?;
    let state = rig.dir.join("state");
    eventually("a request", LONG, || state.join(REQUEST).exists()).await?;
    rig.act(KeepAct::Off).await?;
    rig.play(&path(0, 1)).await?;
    let gone = || !state.join(REQUEST).exists();
    eventually("no request while music plays", LONG, gone).await?;
    tokio::time::sleep(SETTLED).await;
    assert!(gone(), "asked again while music plays");
    rig.tell(Command::Pause).await?;
    eventually("a request again", LONG, || state.join(REQUEST).exists()).await?;
    let own = Helper {
        program: rig.dir.join("blissify"),
        state_dir: state.clone(),
        mpd: Endpoint::Unix(rig.dir.join("mpd.sock")),
        password: None,
        ..helper(&dir)
    };
    own.run().await?;
    let status = http_json(rig.web.addr, "GET", "/api/music-map", None);
    assert_eq!(status.await?.0, 200);
    tokio::time::sleep(SETTLED).await;
    assert!(gone(), "nothing more to hear");
    let (_, status) = http_json(rig.web.addr, "GET", "/api/music-map", None).await?;
    assert_eq!(
        (&status["sound"], &status["songs_heard"]),
        (&"done".into(), &60.into())
    );
    rig.act(KeepAct::On).await?;
    rig.tell(Command::Play).await?;
    let q = rig.queue_of(11).await?;
    assert_eq!(q[1], path(41, 1));
    let view = rig.suggested(10).await?;
    assert_eq!(view.songs[0].why, "Sounds like Song 0-1");
    Ok(())
}

fn by_album() -> Values {
    Values::from([(PLAYBACK_KEEP_PLAYING_MODE.to_owned(), "albums".to_owned())])
}

fn album_of(songs: &[String]) -> HashSet<&str> {
    songs.iter().map(|u| artist(u)).collect()
}

#[tokio::test]
async fn whole_albums_follow_one_after_the_other() -> TestResult {
    let mut rig = Rig::with("albums", songs(20, 6), by_album()).await?;
    rig.play(&path(0, 1)).await?;
    let q = rig.queue_of(7).await?;
    let first = artist(&q[1]).to_owned();
    assert_ne!(first, "Artist 0", "another artist");
    let whole = |a: &str| -> Vec<String> {
        let n = a.trim_start_matches("Artist ").parse().unwrap_or_default();
        (1..=6).map(|s| path(n, s)).collect()
    };
    assert_eq!(q[1..], whole(&first), "a whole album, in order");
    assert_eq!(rig.suggested(6).await?.songs[0].why, "Krautrock, 1975");
    for _ in 0..3 {
        rig.next_song().await?;
    }
    rig.stays(7).await?;
    rig.next_song().await?;
    let q = rig.queue_of(13).await?;
    let second = artist(&q[7]);
    assert!(second != first && second != "Artist 0", "{second} again");
    assert_eq!(q[7..], whole(second));
    Ok(())
}

#[tokio::test]
async fn the_other_mode_replaces_what_is_to_come() -> TestResult {
    let mut rig = Rig::with("mode", songs(20, 6), Values::new()).await?;
    rig.play(&path(0, 1)).await?;
    let q = rig.queue_of(11).await?;
    assert_eq!(album_of(&q).len(), 11, "every song by another artist");
    rig.settings.set(PLAYBACK_KEEP_PLAYING_MODE, "albums")?;
    let q = rig.queue_of(7).await?;
    assert_eq!(album_of(&q[1..]).len(), 1, "one album: {q:?}");
    rig.settings.set(PLAYBACK_KEEP_PLAYING_MODE, "radio")?;
    let q = rig.queue_of(11).await?;
    assert_eq!(album_of(&q).len(), 11);
    assert!(rig.mpd.mpd.is_playing());
    Ok(())
}
