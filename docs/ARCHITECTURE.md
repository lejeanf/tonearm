# Architecture

Tonearm is a web interface and a small server in front of an MPD daemon. This document is
the public overview and holds the reasoning behind the code; the code is the
reference.

- Finding your way: [Code map](#code-map), [Data flows](#data-flows),
  [Where to change things](#where-to-change-things).
- Per feature: [Room audio](#room-audio), [Automations](#automations), [Library](#library),
  [Playlists](#playlists), [Cover finder](#cover-finder), [Tags and names](#tags-and-names),
  [Duplicates](#duplicates), [Ratings](#ratings), [Keep playing](#keep-playing), [Trash](#trash),
  [Station directory](#station-directory),
  [Requests](#requests-lidarr), [Activity log](#activity-log).
- Running it: [Installer](#installer), [Host helper](#host-helper), [Updater](#updater).
- [Configuration and state](#configuration-and-state), [Security model](#security-model),
  Interface rules: [DESIGN-GUIDELINES.md](DESIGN-GUIDELINES.md).

## Overview

```
 Browser / phone PWA   (Leptos, client-side rendered, compiled to WASM, embedded in the binary)
        |  one WebSocket (JSON: snapshot + patches + commands) + REST (index, covers, search)
        v
 tonearm  (axum + tokio, one static musl binary, sandboxed systemd service)
   mpd/        async client: one idle connection (push) + a small command pool, reconnects
   engine/     actor: mirrors MPD state and the queue, fans events out to clients
   library/    index built from MPD's database, kept in server memory (snapshot on disk
               for a fast start); the browser keeps a cached copy
   covers/     embedded art and folder images -> thumbnails; online finder -> cover.jpg
   net/        the one guarded outbound HTTP client (logos, cover sources, pasted addresses)
   playlists/  MPD stored playlists: the list pushed to clients, tracks on request, edits
   tidy/       Tags & names: finds tag problems, writes tags and renames files on request
   duplicates/ copies of the same song: compare, flag, set aside
   ratings/    likes and dislikes, and what they do to shuffle and suggestions
   autofill/   Keep playing: songs from the library that follow the queue
   map/        what brings two artists or two songs together: links on MusicBrainz, sound
   trash/      removed albums: moved aside, restored or deleted for good
   radio/      favourites, radio-browser directory search, pasted-address resolver, logo proxy
   lidarr/     requests: ask Lidarr for music, follow it to the import, rescan
   room/       cuemix-web link: one WebSocket mirror plus short HTTP commands (no token)
   automation/ triggers -> conditions -> actions
   update/     release check, download, signature check; the root install helper
   host/       music folder and audio output asked for in Settings; their root helper
   web/        server, hardening, admin token, health and update endpoints
        |  unix socket only (no TCP), password
        v
 mpd  (distribution package + hardening drop-in): reads the music share, plays through ALSA
```

Planned work is in [ROADMAP.md](ROADMAP.md).

## Code map

### Crates and folders

| Path | Role |
|---|---|
| `crates/tonearm` | The server: a library plus the `tonearm` binary. Embeds the built interface (`TONEARM_UI_DIST`). |
| `crates/tonearm-ui` | The Leptos 0.8 interface (PWA), built by trunk to WASM. |
| `crates/tonearm-proto` | Wire types and input checks shared by both. |
| `deploy/` | Installers, systemd units, the release public key. `systemd-analyze security` rates `tonearm.service` 1.7 OK as a user-manager approximation (check on the real host); `make lint` runs `shellcheck -x` over the scripts, `lib/common.sh` through its `source=` directives. |
| `scripts/` | Release, version, privacy checks, which CI jobs a change needs, the pinned `wasm-split-cli` install, the local dev instance. |
| `e2e/` | Playwright tests, performance budgets and screenshots; never shipped. |
| `fuzz/` | `cargo-fuzz` targets for the MPD protocol and the Lidarr JSON. |

### Server (`crates/tonearm/src/`)

| Module | Role |
|---|---|
| `main.rs`, `lib.rs` | Command line (serve by default, `--pair-link`, `import-mympd`, `update-apply`, `host-apply`, `listen`, `setup`), start-up order, shutdown. |
| `config.rs` | `config.toml` and the `TONEARM_*` overrides. |
| `secrets.rs` | `secrets.json` and systemd credentials. |
| `space.rs` | Free space of a disk and the reserve that is kept ([Trash](#trash), Free space). |
| `text.rs` | Takes characters that cannot be seen out of a tag value or a file name (`visible`). |
| `settings.rs` | Settings changed from the interface (`settings.json`). |
| `playback.rs` | Puts the Playback settings on MPD ([Playback settings](#playback-settings)). |
| `assets.rs`, `inline_hashes.rs`, `../build.rs` | Embedded, precompressed interface; CSP hashes of its inline code. |
| `mpd/` | `protocol` parses replies and quotes arguments, `conn` is one connection, `client` the pool and the idle connection, `fake` the test MPD, compiled only for tests and with the `fake-mpd` feature. |
| `engine/` | The player actor (`mod`), its mirror of MPD and the patches (`state`), the Activity log (`activity`). |
| `library/` | `scan` reads MPD, `model` groups albums and artists, `snapshot` saves the index, `art` makes thumbnails, `photos` finds artist photos ([Artist images](#artist-images)), `play` turns library items into MPD commands. |
| `playlists/` | Stored playlists: the watched list (`mod`) and the MPD command planning (`plan`). |
| `covers/` | Cover finder. `mod` holds `Covers` (overview, keys, saving, undo, marks); its other methods are in `search` (one album: ask the sources, keep, pick the best), `bulk` (many albums, approval, the weekly re-check, the job file) and `saved` (`cover-suggestions.json`). `candidates` keeps the pictures, `sources` asks the online sources, `image` decodes, `write` writes `cover.jpg` safely, `store` keeps the marks, `album` is the library trait, `custom` the admin's sources. |
| `podcasts/` | [Podcasts](#podcasts): `directory` (Podcast Index: signing, search, lookup), `store` (`podcasts.json`), and `Podcasts` (`mod`: the key and secret, search, subscribe). |
| `radio/` | `store` of favourites, `validate`, `import` and `cli`, `directory` (radio-browser), `resolve` (pasted address), `logo` proxy. |
| `lidarr/` | `api` (the keyed request on `net::http`), HTTP `client`, JSON `model`, request `store`, the request follower (`mod`); `unstick` ([Stuck requests](#stuck-requests)), its `slskd` client and `unzip`; `discover` and `related` (suggestions), `explore` (projects and labels), `mb` (the cached MusicBrainz reads), `daily` (a value kept in a file and refreshed in the background). |
| `tidy/` | [Tags and names](#tags-and-names): `analyze` and `naming` (pure), `suggest`, `tags` and `files` (writing), `sound` (what a tag write must not change), `atoms` (MP4 items copied as they are), `behind` (APE and ID3v1 tags behind an MP3), `work` (fixes, renames, undo, retry), `link` (artists without a MusicBrainz id), `refused` (files that cannot be written), `journal`, `sync` (MPD follows renamed files). |
| `duplicates/` | [Duplicates](#duplicates): `detect` and `norm` (grouping), `audio` (exact copies), `rank` (the copy to keep), `store`, the work (`mod`). |
| `ratings/` | [Ratings](#ratings): `store` (`ratings.json`), `resolve` (finds rated music after renames), `taste` (the weights, pure), `skip` (random mode). |
| `autofill/` | [Keep playing](#keep-playing): the task that edits the queue (`mod`), what it remembers (`state`, `autofill.json`), the plays and skips (`plays`, `plays.jsonl`), the choice of songs or an album (`pick`, pure), the mood of a genre (`mood`, pure). |
| `map/` | [What brings songs together](#what-brings-songs-together): the crawl of artist links and the state of listening (`mod`), links between artists (`ties`, pure), blissify's numbers (`sound`) and the helper that runs it (`listen`). |
| `trash/` | [Trash](#trash): `bin` (the folder, the list, the job), `plan` (what an album removal moves), `mover` (the one way a file moves), `migrate` (the start-up check and the move of `.tonearm-removed`), album removal and restore (`mod`). |
| `fileerror.rs` | `FileError`: why a file could not be read, written or moved, the sentence the page shows for it and whether trying again can help. Tags & names, Duplicates and the trash share it. |
| `jobs.rs` | One long job (`Job`): a watch channel of `tidy::WorkStatus` with begin, update, stop and end, a count of what moved and failed (`step`, with the keys to try again), a queue of work that joins the running job (`Queue`) and a guard that ends the job if its task panics. [Writing](#writing) and [the trash](#trash) use it. |
| `fixes.rs` | [Fix counts](#fix-counts): what each fixing page has left to do, counted in one place. |
| `waveform/` | Peak envelopes for the seek bar ([Seek bar and waveform](#seek-bar-and-waveform)). |
| `room.rs`, `room_meters.rs` | The cuemix-web link and its output meters. |
| `coalesce.rs` | A reply that comes later, and the last-value-wins write of a knob (the room's and the second card's). |
| `headphones.rs`, `mixer.rs` | The second sound card's volume, and `tonearm mixer`, the process that turns it. |
| `automation/` | Runner (`mod`), pure trigger and condition `logic`, `shelly` devices, `store`. |
| `net/` | `fetch` is the guarded client for third-party fetches; `http` the one wire client for the updater, Lidarr, slskd, the room and Shelly devices; `ssrf` the address rules and `check_url`; `cidr` the address ranges of `[web] trusted_proxies`, read by the configuration and the web server. |
| `update/` | `github`, `verify`, `service` (unprivileged), `apply` (root helper). |
| `host/` | [Host helper](#host-helper): the server's side (`mod`), `apply` (root), `probe` (a look at a folder), `files` (the text of `mpd.conf` and the drop-ins), `setup` (the installer's commands). |
| `web/` | `server` (router, host and origin checks, headers, timeouts), `ws` (the socket), `admin` (pairing token), `guard` (the same-origin check and the pairing gate, put on a route as a layer with `origin_layer` and `Gate::layer`; the JSON body with its size limit, read behind the gate; `no-store`: every `*_api` file uses these and writes none of its own), the `body` helper, and one `*_api` file per HTTP area (`library`, `playlist`, `radio`, `covers`, `lidarr`, `tidy`, `duplicates`, `ratings` with the trash, `waveform`, `host`) plus `automation_ws`. |

### Interface (`crates/tonearm-ui/src/`)

| Module | Role |
|---|---|
| `main.rs`, `app.rs` | Mounts over the skeleton of `index.html`; the shell (header, tabs, now-playing bar) and route switching. |
| `route.rs` | Hash routes (no router crate). |
| `trail.rs`, `place.rs` | The pages of the tab's history entries, and the [scroll place](#scroll-place) each was left at. |
| `lazy.rs` | The [chunks](#chunks) and when each is fetched. |
| `dates.rs` | Month names, the calendar day of a moment, and "3 h ago". |
| `ws.rs` | The one WebSocket: reconnect, command delivery, dispatch of every `ServerMsg` into signals. |
| `live.rs` | Player and queue state: snapshot, patches, optimistic changes. |
| `library.rs` | The browser copy of the library. |
| `auto.rs`, `room.rs`, `station.rs` | State and pure logic for automations, the room card and radio display. |
| `http.rs` | `fetch` helpers for the HTTP API. |
| `media.rs`, `keys.rs` | Lock-screen controls (Media Session) and keyboard shortcuts. |
| `now_playing.rs`, `perf.rs` | The now-playing text saved in `localStorage` for the skeleton, whose inline script in `index.html` reads the same JSON shape; performance marks for the budgets. A failing mark is ignored. |
| `ui.rs` | Shared components: icons, app store, bottom sheet, knob, settings controls, cover art and avatars; `bump` for a signal that counts changes and `Counter` for "the latest request wins". |
| `views/` | One file per page or page group: `player` (also the queue), `seek` (its slider), `music`, `playlists`, `radios`, `radio_import`, `requests` with `unstick`, `discover` and `explore`, `lidarr` (its settings), `covers`, `artist_pictures`, `tidy` (Tags & names) with its tabs `tidy_albums` and `tidy_names`, `job_card` (a running job and its end report, for any `JobOf`), `duplicates` and `trash`, which share `bin_table` (the tick-box table, the job card), `confirm` (the confirmation sheet and its `Ask`, shared with `tidy`), `rate` (the heart and ban buttons), `rated` (Liked & disliked, removal sheet), `settings`, `host` (music folder and audio output), `room_card` (the cuemix-web card), `volume` (the dial without cuemix-web), `automations`, `updates`. |

Outside `src/`: `index.html` (critical CSS and skeleton), `style/app.css`,
`sw/sw.template.js` (service worker, filled in by `crates/tonearm-ui/scripts/gen-sw.sh`), `crates/tonearm-ui/scripts/split-wasm.sh`
(cuts out the chunks), `public/`.

### Shared types (`crates/tonearm-proto/src/`)

| Module | Role |
|---|---|
| `lib.rs` | `ServerMsg`, `ClientMsg`, `Command`, `Snapshot`, `Patch`, `PROTOCOL_VERSION`, setting keys, room and Activity types. |
| `library.rs`, `playlist.rs`, `radio.rs`, `podcasts.rs`, `covers.rs`, `lidarr.rs`, `unstick.rs`, `automation.rs`, `update.rs`, `tidy.rs`, `duplicates.rs`, `ratings.rs`, `host.rs` | The types of that feature, with the pure rules both sides use. |
| `validate.rs` | Checks the server enforces and the interface shows before sending. |

## Data flows

### Player: MPD to the screen and back

1. One connection waits in MPD's `idle` (`mpd/client.rs`); up to three pooled connections
   run commands. The idle connection reconnects after 200 ms, backing off to 2 s.
2. The engine actor reads what changed (`status` and `plchanges` in one command list),
   updates its mirror and broadcasts a `Patch`.
3. A new WebSocket calls `engine::Handle::subscribe` and gets a `Snapshot` plus the patches
   after it, with no gap. A client more than 128 messages behind gets a new snapshot.
4. `web/ws.rs` also forwards the other features' state. `feeds` is the table of watched
   sources: each row subscribes, reads the current value and then follows the changes. A new
   client gets `Welcome` and `Snapshot`, then each row's first value in table order (radios,
   updates, room, headphones, settings, cover status, Lidarr, fix counts, keep playing,
   library, playlists, automations, readings, ratings unless empty), then the tidy and trash jobs.
   Later changes go out as they come. A closed source ends the connection, except the library
   and playlists, which only stop reporting. Player patches, cover searches, job progress
   and room meters have their own arms.
5. In the browser `ws.rs` dispatches each message into signals; `live.rs` applies patches.
6. A tap sends a `Command` and may show its effect at once. The server runs it on the pool,
   outside the actor, and answers `Ack`; MPD's idle event then produces the real patch. A
   refused command makes the page ask for a fresh snapshot.

#### MPD connections

The client keeps a small pool of command connections plus one connection that only waits in `idle`. Pooled connections are opened on demand, reused, and dropped on any error that is not an MPD `ACK`, because the stream may be out of step. A command that fails on a reused connection is retried once on a fresh one: MPD closes quiet command connections after its `connection_timeout`, and that must not surface as an error. The idle connection reconnects forever with a short backoff, so the interface is back within seconds of an MPD restart; losing it also drops the pool, and a refused password waits 30 s before the next try. A quiet idle connection is probed with `noidle`, so a wedged MPD is noticed. MPD's `binarylimit` is 8 KiB by default and can be raised to a few MiB. TCP (`host:port`) is for tests and development: the installer never enables it in MPD.

#### MPD protocol parsing

`mpd/protocol.rs` is pure (no I/O), so it can be tested with recorded replies and fuzzed. It is strict about framing (unrecognised lines, control characters, invalid UTF-8, over-long lines and over-large replies are errors) and tolerant about content: unknown keys are ignored because newer MPD versions add them. A known key with a malformed value is an error, never a guess. A line is capped at 64 KiB, a reply at 32 MiB (the queue of a big library is a few MiB) and a song's joined artists at 1,024 bytes (deduplicating without a cap takes quadratic time). Values quoted in error messages are shortened, so a hostile reply cannot flood the log.

#### Player engine

One actor mirrors MPD. MPD pushes changes over the idle connection; the actor reads what changed and sends a patch. A new client subscribes and gets a snapshot plus every patch after it, with nothing missed in between. Client commands run on the command pool, not inside the actor, so a slow MPD does not delay the fan-out; their effect reaches clients as a normal MPD event.

#### WebSocket session

On connect the server sends `Welcome`, the player snapshot, then the current state of each feature (radios, updater, room, settings, covers, Lidarr, library, playlists, automations); each is sent again when it changes. `Hello` asks for a fresh player snapshot. Commands are answered with an `Ack` carrying their id. A frame that cannot be parsed gets an `Ack` with an error (id 0 if it has none) and the connection stays open. Every write has a timeout, so a client that stops reading is disconnected and cannot pin memory.

### Library and covers

MPD database → `library/scan` → index in server memory (and `library.json.gz`) →
`ServerMsg::Library` names a hash → the browser fetches `/api/library/index/{hash}` once.
Details: [Library](#library). After a build the art pass makes thumbnails and flags albums;
the cover finder works from those flags, and its weekly Wanted re-check only suggests
([Cover finder](#cover-finder)).

### Requests

Search → request → Lidarr downloads and imports → Tonearm polls album statistics and the
queue → first sight of "imported" triggers one MPD rescan → the album appears through the
library flow. Details: [Requests (Lidarr)](#requests-lidarr).

### Updates

CI builds and signs a release → the server checks, downloads, verifies and stages it →
`tonearm-update.path` starts the root helper, which verifies again, swaps the binary, checks
health and rolls back on failure → open pages see the new version in `Welcome` and reload.
Details: [Updater](#updater) and [RELEASING.md](RELEASING.md).

### Automations and radio

- Shelly readings, relay changes, the clock and playback state → `automation` triggers and
  conditions → one run at a time → room, playlists, radio or player actions → Activity log
  ([Automations](#automations)).
- Discover → `/api/radio/search` → radio-browser, or a pasted address resolved behind the
  SSRF guard → confirmation sheet → `radio_add` → `radios.json`; MPD fetches the stream
  itself ([Station directory](#station-directory)).

## Wire types

What `tonearm-proto` means beyond its names. Each feature section below has the behaviour.

### Socket (`lib.rs`)

- JSON over one WebSocket (`/ws`). No message holds a secret: passwords and API keys travel
  only from client to server.
- `Welcome.beta` says what a beta build was made from (`scripts/beta-deploy.sh`) and is absent
  on releases. `Welcome.ui_build` is the hash of the interface the server embeds: a page built
  otherwise reloads.
- `RadioMove.delta` below 0 moves up; `QueueMove.to` is a 0-based position. `SetOptions` changes only
  the options given.
- Room volumes are whole dB under the room controller's own JSON names, -100 is silence. The
  server keeps the last value of a burst and acknowledges each. An off or fading-out channel
  reports the dB the next On returns to; an on one is above the minimum or fading in.
- `RoomMeters` is one byte per channel, the controller's unit: the level is `-byte / 2` dBFS
  and 255 means silence; monitors are left and right. Meters go to the asking connection only
  and stop with it.
- Both volumes (MPD's and the second card's) are 0..=100. Setting one while muted sets the
  level unmuting returns to. MPD's is `None` when no enabled output has a mixer.
- `CheckUpdate` checks at most every 30 s; a click inside that window gets the last answer.
- `PlayAlbum.from` starts at that track of the album. `Rate` takes a track or an album and
  `None` clears the rating.
- `DeviceSave` to `RuleDryRun` are admin actions when the admin token is on. `id` 0 adds.
  `password: None` keeps the saved one and `Some("")` removes it; `DeviceTest` uses the saved
  password of its `device` when `password` is `None`. A dry run changes nothing, needs no
  saved rule and needs a track in the library.
- `PlaylistAdd` skips tracks already present; `create` refuses a taken name, without it the
  playlist must exist. `PlaylistRemove.uri` is what the client saw at `pos`: refused when the
  playlist changed meanwhile. The last removal can be undone for a minute.
- `Snapshot` leaves the player out while it is not running. A queue entry's id stays while it
  is queued, unlike its position; its `uri` is relative to the music root or a stream URL, the
  title falls back to the file name, and `name` is a stream's station name. The elapsed time
  is as the server read it: the interface extrapolates while playing. The audio format is
  MPD's (`44100:16:2`).
- A queue `Delta` applies only to version `from`, otherwise the client asks for a new
  snapshot; its length cuts the tail, entries are matched by id, and positions of new ones
  cannot be guessed. The queue limit is far below MPD's million.
- `KeepPlaying` (`keep_playing.rs`) names the queue entries Tonearm added, by queue id, each with
  its reason in words; played ones stay named while they are queued. `quiet` says why nothing is
  added although `on` is true. The command needs no pairing, like shuffle. `NotThisTime` lasts
  until the listener starts something else, `Undo` answers for 60 s after `Off` or
  `NotThisTime`.
- An Activity entry has a stable `code`; `items` is what it is about (`items_more` counts what
  was not kept), `failed` what did not work, and identical consecutive entries merge. History
  is oldest first.
- Setting values (`on`/`off` are strings; the default is named first): the cuemix address is
  `http://host[:port]` or empty; Headphones box on; history hours 24 (6, 12, 168); automatic
  updates off; artist photos on (off: album covers only); crossfade 2 s (`CROSSFADES`);
  ReplayGain off (`REPLAYGAINS`); no crossfade inside an album on; Keep playing on, with the radio mix; Lidarr
  `http://host:8686` with an optional URL base, or empty; slskd's address, empty is off, and
  its download folder as Lidarr sees it (for a Soulseek folder the user gives); Lidarr's
  root folder and profiles by Lidarr's names, empty is the first; similar artists
  (ListenBrainz) and related artists (MusicBrainz) on, both send MusicBrainz artist ids.

### Library, playlists, covers (`library.rs`, `album_check.rs`, `playlist.rs`, `covers.rs`)

- `ServerMsg::Library` follows `Welcome` and every change. Its hash keys the browser's copy of
  the index and is empty while there is none; `updating` covers an MPD rescan and a rebuild;
  `built` is Unix ms, 0 without an index.
- The fixing pages' counts are made once on the server and shown by the Music chips and the
  page headings; their revision moves when the library or a page's lists change.
- Artist ids hash the folded name, album ids the MusicBrainz release id or album artist and
  title. Artists are album artists only, in `sort_key` order; albums follow their artists,
  then the year. Tracks are in disc and track order; disc is 1 when the files say nothing,
  track number and length 0 when unknown. Search returns track titles only: artists and
  albums are searched in the browser.
- A sort key is the folded name with a leading "The " moved away; a sort tag from the files is
  taken as written. A-Z rail letters end with `#`.
- A cover under `LOW_RES_PX` on its short side is low-res.
- Album check: `id` leads to the Tags & names album for tags and names, the album for
  duplicates, nothing for a cover. `Tags` stands for tags and names, which one scan finds. A
  check that could not run says why and is never a problem.
- A playlist name becomes a file in MPD's playlist folder: no separators, controls or leading
  dot; existing ones are accepted more loosely. A playlist id stays a hash of the name (bumped
  on a clash) because routes and automations rely on it. Paths never come from the client:
  they are checked against the index or MPD's queue. The revision moves on every
  `stored_playlist` event, also for a reorder. A track outside the library is shown dimmed,
  never dropped.
- Cover finder: "nothing found" is re-checked weekly; candidates are best first, their size is
  the one written after the re-encode, and a search's generation makes the client drop older
  results. A bulk run takes `albums`, else every album in `states`, else every missing and
  wanted (with `low_res`, low-res) one. Approving runs in the background. Saved keys are never
  sent back; a given key field is set (empty clears), an absent one stays.

### Duplicates, ratings and trash (`duplicates.rs`, `ratings.rs`)

- Paths are relative to the music root, as MPD knows them.
- Copies with the same non-zero `same` hold the same audio; 0 is no match or not checked yet.
  `spare` is an exact copy of a kept one, movable without a choice. A group's id is stable
  while its members stay; `keep` indexes `copies`; `wasted` is what the other open copies
  take. Groups are ordered by confidence, wasted space, artist, title.
- `ghosts` are items in the trash folder the list does not know (a removal cut short, or put
  there by hand); `left_behind` counts files the one-time move left, tried again at each start.

### Requests (`lidarr.rs`, `unstick.rs`)

- A request's id is the MusicBrainz release group id; artists and labels use MusicBrainz ids,
  which the server accepts as 36 characters of hex and dashes. Times are Unix ms. A request
  removed from the list is kept as history.
- `next_search_ms` is when Tonearm next asks Lidarr to search for a request still without a
  source. `paused` says why new downloads wait while the music disk is nearly full, and is empty
  otherwise.
- The server classifies a failed Lidarr call: unreachable, timed out (a long search), 401
  refused key, another refusal (a reverse proxy's 403), not Lidarr's API v1, or other text.
- `complete`: the release is identified by the MusicBrainz id in the files, or by artist,
  album and every track title.
- The stuck-request types are read only by the Requests screen, over HTTP, so they stay out of
  the first load.

### Other (`automation.rs`, `radio.rs`, `update.rs`, `host.rs`, `validate.rs`)

- Automation sentences live in the shared crate so editor, dry run and Activity log say the
  same. Weekdays are 1 (Monday) to 7. Every `HH:MM` is read in the reported time zone (IANA or
  `UTC`); a window includes `from`, excludes `to` and wraps past midnight. A device id 0 asks
  the server to pick one; `switch` is 0, or 1 on a 2PM's second output. A suggested power
  threshold sits under the measured peak so the rule fires reliably. `Password` is never
  printed by `Debug`. The reading history comes only in a connection's first message.
- Radio: empty text and bitrate 0 are unknown; station ids are never reused; the logo's `v`
  changes with its address and is a cache key only. Two addresses are the same stream ignoring
  scheme and host case, trailing slash and fragment (the query often picks the stream). A pasted
  stream is validated again on arrival; its logo is fetched only once the station is added.
- Updates: the server and the root helper both check a release. Versions are strict
  `x.y.z[-pre]` (a leading `v` accepted, no build metadata). A release is installable when the
  binary, checksums and both signatures are present. The first three update stages run in the
  server, the rest in the helper; release dates are `YYYY-MM-DD`.
- Host: a music folder is absolute, outside system and home folders, and free of characters
  that mean something in `mpd.conf` or a systemd unit. A test that can read the folder allows
  saving it; warnings do not stop a save. A second sound card applies to `alsa` only.
- Addresses the server connects to: a saved cuemix address may not be loopback or link-local
  (private LAN is fine, IPv4-mapped IPv6 counts as IPv4, names are checked after resolving);
  the operator's own (`config.toml`, environment, installer) may name this machine. Lidarr's
  may be loopback.

## Interface

- **Shell:** four tabs (Radios, Podcasts, Music, Settings), a now-playing bar (previous, play/pause,
  next, queue), a Queue page and a full player. Hash routes (`#/music/album/12`,
  `#/settings/updates`, ...), so deep links work without server routing.
- **Look:** Apple-friendly: system fonts, large titles, inset grouped lists, switches,
  bottom sheets, safe areas. Compact rows (44 px, 56 px with a subtitle).
- **iOS status bar:** the Home Screen app uses the opaque `black` style; `black-translucent`
  leaves an empty strip, about the status bar's height, under the tab bar.
  `scripts/test-ios-status-bar.sh` holds the value.
- **Bottom bars:** the page scrolls inside `.shell` (fixed, `inset:0`); the tab bar and the
  now-playing bar are fixed to its bottom, above `env(safe-area-inset-bottom)`. In a narrow Home
  Screen app (`display-mode: standalone`) the bars' content ends at
  `min(100%, 100lvh - safe area)`: WebKit can end the layout viewport, and with it the fixed
  elements' containing block and their painted area, a status bar's height above the screen's
  bottom, while `100lvh` is the screen. The tab bar's background still runs to the containing
  block's bottom. `e2e/artists-list.spec.ts` checks the bars with and without an iPhone safe area,
  and emulates the short layout viewport with a transformed, shorter `<body>`: every tab icon and
  label must lie inside the viewport and every ancestor's clip rect, above the bottom inset.
- **Settings apply at once.** There are no Save buttons: a switch or choice sends one
  `SetSetting` command and shows a "Saved" check when the server acknowledges it; a text
  field applies on Enter or blur when valid. Only secrets, destructive confirmations and
  forms that create something keep a button.
- **Screens:** see the [user guide](USER-GUIDE.md).

### How the pages behave

- **The server is right.** A tap shows its effect at once; every message from the server
  replaces what the page guessed. Queue entries are addressed by id, because positions shift,
  and only the server knows which track comes next.
- **Switches and choices keep the last tap.** While a command is unanswered they ignore the
  server's values (`echoed` in `ui.rs`); another client's change arriving just before the answer
  shows only with the next push.
- **A late answer is dropped.** Where a push makes a page read again (covers while the library
  is scanned, a playlist after a reorder), only the answer to the newest request is shown.
- **Signals and memos.** A memo follows its sources only when its value is read, so reading it
  is what subscribes. Two effects that mirror each other write only on a real change, or they
  notify each other for ever.
- **Start.** `index.html`'s skeleton stays until the opening page's chunk is here; clearing and
  mounting happen in one task, so the browser never paints the gap. The first connect is not
  shown as an outage.
- **The full player** is a modal: focus moves into it, Escape closes it, and the page under it
  is `inert`. With the keyboard, the close button takes focus and the now-playing bar gets it
  back. A finger held on a `[data-tip]` button shows its label, and letting go then does nothing.
- **What the CSP rules out.** No `style` attribute in parsed HTML and no `blob:` images, so
  colours come from classes or the CSSOM and a chosen photo is shown as a `data:` URL. SVG
  `<use>` elements are built with runtime strings, which is what the `view!` macro does not
  template.
- **Keyboard.** Space and the media key toggle playback even while a button has focus: `keys.rs`
  prevents the default on keydown, or the button is pressed and the page scrolls, and on keyup,
  because Firefox presses a focused button on Space release. Space is left alone in text
  fields, dialogs and controls that use it (switches, check boxes, radios, tabs, sliders), and
  with a modifier held.
- **A stream without a title.** Without an MPD `Title` the server puts the stream address in
  `title`; the page never shows it over a station's name.
- **Radios.** Adding with **+** only turns the button into a tick; the server's list decides. A tap
  on the favourite that is playing does not restart it. The directory search waits longer than
  the server's three attempts, because `fetch` has no time limit of its own.
- **Lidarr settings.** The chosen Lidarr root folder stands for Tonearm's music folder, whatever
  the two are called. When Tonearm's own time limit runs out before Lidarr answers, the page says
  what it says for a slow Lidarr.
- **Tags & names.** Whether a folder is mixed is judged on the file names (the current values
  without them), so choosing another source does not change the answer.
- **Requests.** Lidarr lists releases only for artists it holds, so an unknown artist is first
  added with nothing monitored, and the page reads again every 2 s until releases appear.
  A search Lidarr has not made before can take half a minute; the page says so.
- **Updates.** A page left on another version or build reloads once no update job is running,
  through `window.taRefresh` of `index.html`, at most once per version.
  A failed job does not say where it stopped; a rolled-back one means the health check failed.

### Room card design (Settings, simple view)

Two boxes side by side, centred, at most 560 px wide together (374 px from 700 px of window
width, so they stay narrow on a desktop), each read top to bottom: the arc dial with its stereo
meter to the right, the level, the output's name, the On/Off button.

- **The dial stays centred** in its box; the meter takes the free space beside it and is as
  tall as the dial. The meter is not interactive.
- **On/Off is a state, not a hint.** On is an accent outline with a tinted fill; Off is a grey
  outline with no fill, and the dial, the level and the meter turn grey with it. The text says
  what is, `aria-pressed` carries it.
- **Connection state** is a banner above the boxes in the warning colours (dot + the reason),
  with the boxes disabled and their meters empty while it lasts; it is gone when connected.
- **Colour.** Meter segments use the status tokens: green up to −18 dBFS, accent to −6, orange
  to −0.9, red at the top (clip).
- **Scale.** −60 to 0 dBFS, with marks at −40, −18 and −6.
- **Off** shows what is not heard: the incoming signal still moves on the meter, in grey, and
  the arc and needle turn grey rather than fainter, with the value kept. Unreachable is faint.

### Lock screen (Media Session)

The music plays on the server, and mobile browsers show media controls only for a page that is playing media. While MPD plays, the page therefore loops silence (`/silence.wav`) in an `<audio>` element. The browser may refuse until the first tap on the page; the next tap retries. The loop can only start inside a button press, so the lock screen's Play starts it before the server answers.

Play maps to the player's Play; pause and stop both map to Pause. Next and previous go to the neighbouring favourite (wrapping) while a favourite radio is current, otherwise to the queue. There are no `seekforward`/`seekbackward` handlers: iOS draws +-10 s buttons instead of the track buttons when they exist. Library tracks still seek through `seekto`. A stream has no position, which is cleared, and `setPositionState` throws while the numbers disagree for a moment; the next event sets it. An action the browser does not know is ignored.

The Media Session API has a fixed list of actions, none for volume or a custom button, so room volume and power cannot be on the lock screen (see USER-GUIDE, "Lock screen"). The code uses `Reflect` calls because the web-sys Media Session types are behind its unstable-API flag.

The picture shown when no station logo applies is the one named by `<meta name="ta-artwork">` in `index.html`; the build adds its `?v=<hash>`.

### Commands from a woken phone

A phone that was locked may hand the page back with its socket closed, or open but dead. Lock screen and headset commands go through `Conn::deliver`: if the send fails, or no `Ack` arrives within 2.5 s, the command is queued, the socket is replaced at once (skipping the backoff) and the command is sent again after the next `Welcome`. Queued commands older than 20 s are dropped.

### Service worker

`crates/tonearm-ui/scripts/gen-sw.sh` writes `dist/sw.js` from the template, filling in a build hash over every shipped file and the asset list, so the bytes of `sw.js` change whenever any asset does and the browser installs the new worker. The worker precaches the whole shell in a cache named after the build and answers assets cache-first. Navigations are network-first with a 1.5 s timeout, falling back to the precached `index.html`, so a rebuild shows on the very next reload. A new worker skips waiting, claims open pages and deletes the old cache. `/api`, `/api/*` and `/ws` are never intercepted.

- The precache is fetched with `cache: "reload"`, past the HTTP cache, so a half-updated proxy cannot poison it.
- Cached assets are matched ignoring the query: icon links carry a `?v=<hash>` that is not part of the cached name.
- Any answer to a navigation is shown, so a `421` from the host guard is not masked; only errors fall back.
- What the browser keeps for a long time under a fixed URL (the apple touch icon, the lock screen artwork, the manifest's icons) gets `?v=<content hash>` from `gen-sw.sh`, and the manifest points at the hashed SVG that trunk produced (the favicon link is hashed by trunk).

### Embedded assets

`build.rs` precompresses the trunk output (at a low brotli quality in debug builds, skipping dotfiles such as `.trunk-lock`; without a UI build it embeds a placeholder page), so serving never compresses: it picks brotli, gzip or identity from `Accept-Encoding`. Each variant has a strong `ETag`. Files with a trunk content hash in the name (`-<16 or more hex digits>`) are `immutable`; the rest (`index.html`, `sw.js`, manifest) are `no-cache`, revalidated cheaply through the ETag.

## The player's own volume

Without a configured cuemix-web (`RoomState::configured`), the top of Settings is MPD's own
volume. The choice is made by the interface (`room::card`): **configured** keeps the room card
even while unreachable, so a hiccup never changes the layout; nothing is drawn until the server
has said which it is. Each card is its own on-demand chunk, so a setup downloads only the one it
uses. `room.headphones` (`on`, `off`) hides the Headphones box; the switch is disabled unless
cuemix-web or a second sound card has a second box.

- The engine mirrors `status`'s `volume` (absent or -1: no output has a mixer)
  into `Audio`, refreshed on MPD's `mixer` events, sent in the `Snapshot` and as
  patches.
- `SetVolume` is `setvol`. MPD has no mute, so `SetMute` sets 0 and remembers the level
  (`muted_from`, not saved: after a restart unmuting goes to 25 %). A volume above 0, from
  anywhere, ends the mute. Open to any client, like the room's commands.
- **Previous** restarts the track when it is more than 3 s in.
- No meters: they come from the interface's meter bank, which only cuemix-web relays.
- `mpd.conf`'s `mixer_type` is chosen by `host::mixer` whenever the output is written (the
  installer, or Settings > Playback): `none` with cuemix-web; else `hardware` on the card's
  playback control (named by the mixer service for the helper, by `amixer` for the installer;
  MPD finds a control by name, so one whose name is shared by a second control is skipped),
  else `software`.
  Adding or removing cuemix-web later takes effect at the next such write.

### A second sound card

Settings > Playback can add a **Headphones card** (without cuemix-web, a card with a playback
control): `Output::headphones`, a second `audio_output` named `Tonearm headphones` with
`mixer_type "none"`, because MPD's `setvol` reaches every output that has a mixer. The
`headphones` module turns that card's own control, and sends `ServerMsg::Headphones`
(`available`, `volume`, `muted`) after the welcome and on every change.

The server cannot open a sound card (`PrivateDevices=yes`). A separate unit does:
`tonearm-mixer.socket` (`/run/tonearm-mixer.sock`, group `tonearm`, mode 0660) starts
`tonearm-mixer@.service` for each connection, a dynamic user in `audio` with `DeviceAllow=char-alsa`,
no network and no capabilities, running `tonearm mixer` (`mixer.rs`). The server keeps one
connection and speaks one line a request on the process's standard input and output:

```text
get CARD            ->  ok LEVEL on|off|none     (the mute switch, when the card has one)
probe CARD          ->  ok switch|none CONTROL   (the control that is turned)
set CARD PERCENT    ->  ok
switch CARD on|off  ->  ok
```

`CARD` is an ALSA card number or id, never a path. Anything else, a card that is not in
`/proc/asound` or a level above 100 is answered `err …`. The root helper uses `probe` instead
of opening the card; the name goes into `mpd.conf`, so it must be 1 to 64 characters without
quotes, backslashes or control characters. The process finds the control as the installer
does (`host::playback_control`, `amixer`) and remembers it for the connection, until a write
is refused, so a step of the fader is one `amixer` run. The root helper was not used:
it answers in seconds and holds far more privilege than a fader needs.

Commands go through the `Coalescer` the room uses (`coalesce.rs`): a drag becomes a write every
50 ms at most, the last value winning, and everyone who asked is answered by that write; the
queue is bounded (a full one answers "busy"). A mute never overtakes a level write. They need
a paired device when the admin token is on. A card with a mute switch is muted with it; one
without is set to 0 and the level is kept in memory (found at 0 after a restart, unmuting goes
to 25 %). The card is read at start and when the one chosen in Settings changes, not followed
afterwards: a card that is unplugged shows as available until the next command, which then
fails with an error. The Volume box then gets a second dial, hidden by `room.headphones`.

## Room audio

The room card (Monitors and Headphones) drives your **cuemix-web** server; Tonearm does not talk
to the sound card itself. The `room` module keeps **one long-lived WebSocket** to cuemix-web
(`/ws`) and mirrors the two things it needs from its JSON events: the level of each output
(`snapshot`, `changed`) and its on/off and fade state (`power`: on, fading in or out, the
level a next *On* returns to). Output meters are read separately (below); everything else is ignored without being parsed.
The mirror is sent to every Tonearm client as `ServerMsg::Room` (right after `Welcome` and on
every change), together with whether the link is up, the cuemix-web version and, when it is
down, why.

- **Commands:** `RoomSet` (level), `RoomPower` (on/off, a fade run by cuemix-web, with the
  speaker-plug sequence for the monitors) and `RoomReturnLevel` (a drag on a channel that is
  off). Level and power go out as short `POST /api/v1/command` requests, so the `Ack` carries
  cuemix-web's **real outcome**, in its own words when it refuses; the return level only
  exists on the WebSocket. A knob drag is **coalesced**: the last value wins, at most about 20
  writes a second per knob, and every command of the burst is acknowledged by that write.
  The interface sends the last value of a turn when the finger lifts, when the page is hidden and
  when the dial leaves the page, and keeps the dial where the finger put it while it is touched,
  while a command is unanswered and for a moment after. A command with no answer after 10 s is
  given up: the dial shows the server's value again, with an error.
- **Speaker switch:** a relay changed at the wall reaches Tonearm only when cuemix-web reads
  it. The interface sends `RoomRefresh` when a meter comes on screen, when the window gets
  focus and every 30 seconds while a meter is shown; the server answers it at once and asks
  `GET /api/v1/summary?fresh=true`, one request at a time and at least 2 s apart. The result
  comes back as the usual `power` event. cuemix-web 0.10.0 ignores the query and never reads
  the relay.
- **Meters:** the card draws a thin stereo bar right of each dial, like CueMix 5. cuemix-web
  relays the interface's meter bank as `meter_raw` frames (about 30 a second: one byte per
  point of the patch bus, level = −byte / 2 dBFS, 255 silence) and its patch table as `patch`.
  `room_meters` reads them without a JSON parse or an allocation: a frame is scanned once for
  the four bytes that matter, and only **while some client asked** (`RoomMeters { on }`, sent by
  the interface while a meter is on screen and the page is visible; the request is dropped
  with the connection). An output is metered at the source **patched to its destination**
  (Main 38/39, Phones 42/43, so Phones follow Main by default), falling back to the output's
  own point (46/47, 64/65) when the patch is unknown, as in cuemix-web's `meterMap.ts`. Those
  numbers are the UltraLite-mk5's (model names starting `UL5`): when cuemix-web reports another
  model, the meters stay empty. A patch table that is unusable or over 256 entries counts as
  unknown. The
  server sends `ServerMsg::RoomMeters` (four bytes) **at most every 60 ms and only when they
  changed**, each reading holding the loudest value since the last so a short peak survives
  the rate limit; clients that did not ask receive nothing, and the readings reset to silence
  when the link drops or the last watcher leaves. The browser keeps the decay: a
  `requestAnimationFrame` loop, 30 redraws a second at most and stopped while the card is
  scrolled out of view (which also stops the stream), moves two CSS-scaled bars (instant attack, 1.2 scale units a
  second fall, a 1.5 s peak mark, marks at −40/−18/−6 dBFS on a −60..0 scale), writes the DOM
  only when a bar moved, and with `prefers-reduced-motion` follows the level in coarse steps
  without peak marks.
- **Fades and off state:** during a fade the dial and the number show the live level and keep
  their colours, and a turn sets the level, which ends the fade (cuemix-web's rule). The
  button already shows where the channel is heading. Once a channel is off and nothing fades,
  the box is drawn grey, its number reads "Off", a line under the name says "returns to X dB"
  and the dial stands at that level, as in CueDesk. The level comes from
  cuemix-web's `return_db`; when a cuemix-web does not send it, the mirror keeps the last
  steady level before the fade-out. A drag on a grey knob sets that return level.
- **Link:** reconnects with backoff (0.5 s doubling to 15 s, plus jitter), drops a silent link
  after 45 s, and after a reconnect takes the fresh snapshot. While it is down the card shows
  a status line with disabled controls and commands are refused with a readable reason.
- **No token:** cuemix-web 0.10.0 accepts requests that carry no `Origin` header (server-side
  clients) from an allowed `Host` (an IP address always is), so no service token is needed.
  Room commands are open to every Tonearm client, like cuemix-web's own; changing the
  address is a setting and needs a paired device when the admin token is on.
- **Outbound traffic** goes to the configured address only, through `net::http` and one
  WebSocket: no redirects are followed, every
  step has a time-out, responses are size-capped, and the address is validated before it is
  saved (`http://host[:port]`, no path, query or credentials; plain http only). An address saved from the interface may not name this machine
  (loopback, `localhost`), the unspecified address, link-local (169.254/16, fe80::/10) or
  multicast space, checked on the literal and again on what a name resolves to, and the
  server connects to the address it checked; private LAN ranges are allowed. Only the
  operator's own address (`config.toml`, `TONEARM_CUEMIX_URL`) may be local. Clients are
  only told "Can't reach it"; the detail goes to the journal, so a saved address cannot be
  used to probe the network. Level and power writes are coalesced per channel (at most four
  writes in flight), and a power change always follows the level writes of its channel.

### Room link

`room.rs` keeps the WebSocket and sends the commands. Knob drags are coalesced by `coalesce.rs`: writes are at least `MIN_WRITE_INTERVAL` apart and every caller gets the real outcome. When the link drops, every write in flight is forgotten with its task, and a write task that dies releases its key, so the knob is not stuck busy. A return-level write counts as accepted unless an `error` event, sent only to the requester, arrives shortly after it. An HTTP answer is read up to 256 KiB, a WebSocket message up to 4 MiB (a full mixer snapshot is a few hundred KiB).

### Room knob curve

The volume curve of cuemix-web's Monitor and Phones knobs, ported from its `frontend/src/lib/fader.ts` (`volKnobToNorm` / `volKnobFromNorm`): the trim taper, stretched so that the -100 dB floor sits at the start of the arc. Most of the travel goes to the top 40 dB, where listening levels are. The unit tests hold values taken from cuemix-web.

A dial (`ui.rs`, `Knob`) is dragged along whichever axis the pointer first moves 3 px on, over
280 px for the whole range (cuemix-web: 2.5 times the dial); less than that is a tap. It reports
only what the hand changed, so a level pushed by the server is not sent back.

The meters (`ui.rs`, `Meter`) redraw at most 30 times a second, which is all a bar that small
shows and what a phone's battery allows, and about 4 times a second with reduced motion. The
server streams the levels only while a meter is on screen. The bars are moved through the CSSOM
because the CSP refuses a `style` attribute.

## Automations

The `automation` module runs "when this, do that" rules (`tonearm-proto::automation`): one
trigger, optional conditions, ordered actions. Devices, rules and the last run of each rule
live in `automations.json` in the state directory; device passwords go to the secrets file
(`shelly_<id>`) and never back to a client (`Device.has_password` only).

- **Devices:** Shelly Gen2+ plugs and meters, read every 2 s with `Switch.GetStatus` (or
  `PM1.GetStatus` on a meter without a relay) and `Shelly.GetDeviceInfo` over HTTP RPC, with
  Shelly's SHA-256 Digest login (RFC 7616, user `admin`, adapted from cuemix-web's plug client)
  when a password is saved. The live readings and 5 minutes of history go to clients
  as `ServerMsg::Readings`; three failed reads in a row mark a device offline and log it once. Saving a
  device with no password keeps the stored one, an empty one removes it.
- **Triggers:** power above or below a threshold for a hold time (re-armed only after the
  reading stays clearly on the other side, half or one and a half times the threshold, for
  30 s, so a heater cycling on and off doesn't fire again; a device already past the
  threshold at start doesn't fire), relay on or off (on a change only), a time of day on
  chosen days, playback starting or stopping (changes the runner causes itself are ignored, as is any change within
  3 s after a run).
- **Conditions:** a time window (wrapping past midnight), weekdays or weekends, nothing
  playing, monitors off, at most once a day (a skip or a failed run doesn't count).
- **Actions:** monitors and headphones on or off and the monitor level go through the room
  link (cuemix-web fades back to the level the output had); play a stored playlist (through the
  playlists module's play, as the Music tab does: a missing or empty playlist is refused
  before the queue is touched), a radio favourite, pause, stop, wait.
- **Runs** are queued and run one at a time. Every run and every skip goes to the Activity
  log (`automation.ran`, `automation.skipped` with the reason, `automation.failed`), with
  the trigger and its reading in the detail. A **dry run** (`RuleDryRun`) checks an edited,
  unsaved rule against the state now, and flags steps that would fail (no such playlist,
  room unreachable), without acting.
- **Time** is the server's local time (`/etc/localtime`, or `TZ`); the interface shows the zone.
- **Outbound rules:** a device address is a host on the local network only (private IPv4,
  IPv6 unique-local; loopback, link-local (the cloud metadata address among them) and public addresses are
  refused), every address a name resolves to must pass, and the connection goes to exactly
  the checked one. Only fixed GET paths are sent, redirects are not followed, each exchange
  has a 2.5 s limit and a 16 KB cap. Digest is answered only for a SHA-256 `qop=auth`
  challenge (no downgrade). Clients see a generic error; the detail goes to the log. Every
  automation command is an admin action when the admin token is on.
- **Store:** an unreadable `automations.json` is never overwritten: the store comes up empty
  and refuses changes. A change that cannot be saved is taken back and answered as a failure.
  A run that cannot be saved stays in memory and the page says so (`runs_unsaved`).
  Editing a rule leaves the other rules' triggers, and a hold in
  progress, as they are.

## Library

The `library` module reads MPD's database into an index held in server memory; nothing in
the interface waits for MPD to answer a browsing question.

- **Reading:** on its own connection, in windows of 1,000 songs
  (`find "(modified-since '0')" window A:B`, MPD 0.21 or later), because one `listallinfo`
  of a large library overflows MPD's output buffer. `stats` is read before and after; if
  MPD's database changed in between, the read starts again. The build runs off the player's
  connections, so playback and the queue never wait for it.
- **Grouping:** an album is the MusicBrainz album id when there is one, else the album tag in
  one folder; disc folders (`CD1`, `Disc 2`) count as their parent, and a track of a CUE
  sheet (MPD lists it under the sheet, `Album.cue/track0001`, or under a FLAC file with an
  embedded sheet) belongs to the sheet's folder. The album artist is the
  most common `AlbumArtist`, else the `Artist` when every track agrees, else
  "Various Artists" (a compilation; an album artist tagged "Various" or "Various Artists" marks
  one too). A file without an `Album` tag is grouped by its folder. Artist spellings that differ only in case or accents
  are one artist. Sort names drop a leading "The" and honour `ArtistSort`/`AlbumArtistSort`.
- **Ids** are 32-bit hashes of the MusicBrainz id or of the folded artist and title, so they
  stay the same across rebuilds and restarts (deep links keep working). A second album with the
  same artist and title adds its folder to the hash. What the cover pass found is kept in
  `<state>/thumbs/covers.json`, so a restart does not read every picture again.
- **Music files by extension:** one list, `library::files::is_audio`, says which files
  are music for the cover finder, tidying, the trash and the setup's folder probe. Three
  lists differ on purpose: a Lidarr download (`lidarr/unzip.rs`) keeps only the common types
  plus its extras (cue, log, pictures); the waveform (`waveform::EXTENSIONS`) only what its decoder
  reads; Duplicates' ranking (`duplicates/rank.rs`) only the lossless types. The library itself
  takes whatever MPD lists, CUE sheets and images included (`library/model.rs`). Folder
  pictures are `cover`, `folder` or `front` in JPEG, PNG or WebP (`library::art::NAMES`,
  `EXTS`), for the library and the cover finder alike.
- **Rebuilds:** on MPD's `database` idle event and on **Rescan** (`LibraryRescan`, which
  sends `update` to MPD; it needs a paired device when the admin token is on). A gzip JSON
  snapshot in the state directory (`library.json.gz`) is used at start when MPD's
  `db_update` still matches, so a restart does not read the whole database again.
- **Browser copy:** the artists and albums (no tracks), as gzip JSON, named by a hash of its
  content. `ServerMsg::Library` announces the hash, the counts, whether a scan is running
  and the cover counts; the interface fetches `GET /api/library/index/{hash}` once (served
  immutable, so the HTTP cache keeps it across visits) and does A-Z and artist and album
  search in memory. An album's tracks (`/api/library/album/{id}`) and track search
  (`/api/library/search?q=`) come from the server.
- **Search:** both sides use `tonearm_proto::library::search_key` (`fold`, then accents typed
  as separate marks and apostrophes dropped, punctuation as spaces, `&` as "and", `þ` as
  "th") and `Query::rank`: every word must be in the name, a track's guest artist or the
  artist and album around it, at least one of them in the name or guest; exact, prefix, all
  words in the name, the rest. `search_key` is for searching only: ids and grouping use
  `fold`, so changing how search reads a name renumbers nothing.
- **Playing:** `LibraryPlay` (an artist, album or track, in order or shuffled, optionally from
  one track) and `LibraryQueue` (append, or play next) turn into one MPD command list of
  `clear`/`add`/`play`. Only paths that are in the index are ever sent, at most 5,000.
  Shuffled play follows the [ratings](#ratings). Paths starting with `.tonearm-` (the trash
  and set-aside folders) are never indexed. Each album carries its most common genre.
- **Covers:** after each build a background pass looks for every album's picture: a
  `cover`/`folder`/`front` image in the album folder (when the music root is readable;
  `cover.jpg` in lowercase, the name the finder writes, before any other spelling), then
  MPD `albumart`, then the embedded picture (`readpicture`). The server decodes it with size
  limits and writes square JPEG thumbnails (96 and 360 px) to `<state>/thumbs/`, named by a
  hash of the source picture; they are served from `/api/cover/{album}/{size}/{v}` (same
  origin, immutable, `nosniff`), so the page's `img-src 'self' data:` is unchanged. Each
  album carries a flag: unchecked, ok, low-res (short side under 500 px) or missing; an
  album with no picture shows its initials. An MPD before 0.22 has no `readpicture`. The
  thumbnails read lately are kept in 16 MB of memory (about 4,000 list thumbnails). Each file
  write has its own temporary file, since a restarted pass can still be writing the same one.
- **When music was added:** `library/added.rs` keeps a date per file in `library-added.json`, since
  neither date of MPD is enough: `Last-Modified` moves when a tag is written, and `Added` (MPD 0.24
  or later) starts again when a file is renamed. The first read gives every song of an album the
  oldest date its files show. After that a new path takes MPD's `Added`, or the time of the read.
  A path that is new while another one left in the same read keeps the date of the one that left,
  when the artist, album, title and number match (a rename, a better format) or when the length and
  type do (a rename with new tags). `IndexAlbum.added` is the date of the album's newest song. Files
  that left are forgotten, unless under 80 % of the songs are still there: a music folder that is
  not mounted comes back with its dates.
- **Limits and tags:** at most 500,000 songs, and a snapshot of at most 512 MB uncompressed.
  `model::FORMAT` is bumped when the snapshot's shape or the grouping rules change, so an older
  one is rebuilt. Tag values are read leniently (a track number `A1` is 0), so one odd file
  cannot stop the library loading; an album is filed by its original release year. Of the
  spellings of one artist the most used is shown, then the one with accents, then the first in
  byte order. Names that do not start with a letter sort last, under `#`.
  **Play next** needs MPD 0.23.3 (`add` at `+0`, last track first).

The interface remembers the last index hash in `localStorage`, so on a repeat visit it loads
that copy from the HTTP cache before the WebSocket has answered.

**What is playing** is one memo, `Lib::playing`: the (album, artist) of the current library
track. The browser asks the server which album holds the file
(`GET /api/library/track?uri=`, answered from the index by path), so untagged files and two
albums with the same title are told apart; it asks again after a rescan. The memo marks the
album and artist links in lists and grids, and gives the full player its links: the cover,
the album name and **Show album** open the album page, the artist name the artist page.

### Library list

`library/list.rs` keeps a list of the library for recovery: one entry per album of the
published index (so albums in the trash are left out) with artist, artist MusicBrainz id,
album, year, release MusicBrainz id, track count, format and folder, sorted by artist, album
and folder, under a header with the format number (1), the time, the version and the counts.

- **Where.** Always `<state>/library-list.json`. With `[library] list_dir` set, also
  `tonearm-library-list-YYYY-MM-DD.json` in that folder (the local date). The folder is meant to
  be a backup share off the music disk.
- **When.** The keeper task follows the library status: once an index is published and no scan
  runs, it waits a minute and saves; a failed save is tried again every hour. **Save now**
  (`POST /api/library-list/save`, admin-gated) saves at once.
- **Only on a change.** A place gets a new file only when the albums differ from its latest
  list; the time and version in the header are not compared. A second change on one day
  replaces that day's latest file, unless the new list is under 80 % of it (or that file cannot
  be read): then it is saved beside it as `...-YYYY-MM-DD-2.json`, `-3` and so on, so a shrink
  never replaces a list. Files of earlier days are never touched. The state copy has no
  history: it is the list of the library as it is now, the one the next save is compared with.
- **Guards.** Nothing is written when the music folder is missing or empty, or when the index
  has no album. The folder in `list_dir` is never created: when it is not there (a share that
  is not mounted) the save fails, the state copy is still written, and Activity says so once
  per distinct problem. Every file is written beside its place and renamed over it.
- **A shrinking library.** A list with under 80 % of the albums of the one before it is saved
  like any other, with a warning in Activity that names both counts.
- **How many are kept.** After a save into `list_dir`, files past the 90 newest are removed,
  oldest first, except any that is bigger than the newest: a bigger list may name albums lost
  since. Only files named exactly `tonearm-library-list-YYYY-MM-DD.json` are read or removed.
- **Off the request paths.** All file work runs on blocking threads under the file deadline, so
  a share that stops answering delays nothing but the list; the status is served from memory.
- **The unit.** `deploy/tonearm.service` allows `/mnt/backup/tonearm` (`ReadWritePaths=-…`,
  ignored when absent). Another folder needs its own `ReadWritePaths=` drop-in.
- **Status.** `GET /api/library-list` returns `ListStatus`: the folder, the latest file, when
  the list was last saved, the album count, the last problem and the count a shrink came from.
  **Settings > Library** shows it (`views/library_list.rs`).

### Library HTTP caching

The browser copy of the index is served only under its current hash, so that response is immutable; any other hash is a 404 and the interface retries with the hash from the latest `Library` message. Album track lists are immutable when requested with the current hash in `v`. Covers are versioned the same way. Search covers track titles only (artists and albums are searched in the browser). A query of one letter matches nearly every title, so it returns no tracks. Artist photos are served only under the current photo's version or one offered to choose from.

## Playlists

MPD's **stored playlists** are the only playlists; Tonearm keeps no copy.

- **List:** the `playlists` module reads `listplaylists` and one `listplaylistinfo` per
  playlist (in command lists of 50) on connect and on every `stored_playlist` idle event, and
  publishes the result on a watch channel. Each WebSocket sends it as `ServerMsg::Playlists`
  (name, id, track count, total length of the known durations, last change). `rev` moves on
  every event, even when the summary is unchanged (a track moved inside a playlist), so an
  open page reads its tracks again. An edit made through Tonearm re-reads the list before its
  `Ack` is sent, so a client that navigates on success finds the new state; an edit made by
  another MPD client arrives through idle.
- **Tracks:** `GET /api/playlists/tracks?name=` returns the entries of one playlist, matched
  with the library index: title, artist, album, length and the album id (for the cover)
  come from the index when it knows the file. A file that is neither in the index nor known
  to MPD (no tags, no length) is flagged `missing`; it is shown dimmed, never dropped, and
  left out when playing. A stream address (a radio `.m3u`) is listed as it is.
- **Ids:** a playlist's id is a hash of its name (bumped on a clash), so the route
  `#/music/playlist/{id}` is a plain number like the other routes; renaming changes it.
- **Commands** (`PlaylistCreate`, `PlaylistAdd`, `PlaylistRename`, `PlaylistDelete`,
  `PlaylistRemove`, `PlaylistRestore`, `PlaylistMove`, `PlaylistPlay`, `PlaylistQueue`)
  become MPD command lines in `playlists::plan` and run in order on the session, like library
  commands. A name is trimmed and checked (1 to 100 characters, no slash, backslash or
  control character, no leading dot) before it can reach MPD. A client never sends a path:
  `PlaylistAdd` names a library item (artist, album or track, checked against the index) or
  queue entries (the whole queue, or one by its MPD song id, read with `playlistinfo` /
  `playlistid`), so a playlist cannot be made to point at an arbitrary file. Entries already
  in the playlist (or twice in the batch) are skipped; the `Ack` carries a `note` for the
  toast ("Added 9 tracks, 3 were already there"). A playlist holds at most 5,000 entries.
  Removing and moving name the entry by position **and** path, checked against
  `listplaylist` first, so a client looking at an old copy cannot delete the wrong track.
  The last removed entry is remembered for a minute: `PlaylistRestore` (the toast's Undo)
  puts it back at its place with `playlistadd name uri pos`. MPD has no "empty playlist"
  command (`playlistclear` on a missing name fails): **create** adds one library track and
  removes it again. Playing is `clear`, one `add` per playable entry, `play n` in one command
  list (MPD's `load` stops at the first missing file).
- **For automations:** `playlists::Handle::play(name, shuffle, from)` plays a playlist by
  name with the same checks (missing or empty playlists are refused before the queue is
  touched); the handle holds the engine and the library, so a caller needs nothing else.
- **Limits:** at most 1,000 playlists are listed (each costs one MPD command), and only one
  read of the list runs at a time, so an older one cannot overwrite a newer one.
- **Interface:** one "Add to playlist" sheet for the whole app (`Store::add_to_playlist`),
  opened by the icon next to "add to queue" on track rows, the album, artist and queue buttons and the full
  player's button (the current track, by queue id). Deleting a playlist takes a second tap.

## Cover finder

`covers/` finds and writes album covers; `web/covers_api.rs` is its HTTP face
(`/api/covers…`; fetching, writing and changing are admin-gated, reads are open) and the WebSocket pushes `cover_status` (counts, the bulk job,
a revision the page refetches on) and `cover_search` (candidates as they arrive).

- **Library interface.** The finder does not read the library itself: it asks an
  `AlbumSource` (`covers/album.rs`) for an album (`album(id)` with its folder relative to the
  music root, its tags, MusicBrainz ids and current cover size), for the albums that need a
  cover (`albums_missing_covers()`), and tells it when a cover changed (`cover_changed(id)`,
  so the library can refresh its thumbnail). `LibrarySource` implements it over the library index:
  album ids, folders, MusicBrainz release ids and the cover flags of `library/art.rs`; a write
  calls `recheck_cover` for every album that reads that folder (the discs of one release),
  and the finder recounts as soon as the library's status changes.
  Without a library (tests, no MPD) a small folder scan stands in (`FolderScan`: audio files
  and `cover|folder|front.jpg/png`, every 10 minutes; 4 levels and 50,000 folders at most,
  linked folders not followed, embedded art not read).
- **Names.** Without typed words the finder searches the library's names cleaned by
  `sources::search_names`: disc, format, year, edition and catalog markers are cut from the
  title ("Live (Special Edition) CD1" → "Live"); an album without an artist tag is split as
  "Artist - Album" (its folder's name); an album whose artist is "Soundtrack" is searched by
  its title alone; "Unknown Album" is not searched for. A name read as byte-swapped UTF-16
  (every character a Latin-1 byte shifted by eight bits) is read back as Latin-1. A character
  the tags could not decode (U+FFFD) is left out of the search words and matches any one
  character when results are compared.
- **Search.** Step 1, by MusicBrainz release id: the Cover Art Archive's release, then its
  release group. Step 2, by name: a MusicBrainz release-group search (Lucene-escaped, results
  filtered by name). Deezer and iTunes are not asked: their terms do not allow keeping copies
  of their pictures. Step 3, only with a key: fanart.tv (needs the release
  group), Discogs, Last.fm. Step 4, only when the admin added one: the custom sources (below).
  A step runs only when the previous ones found nothing of at least
  500 px that beats the current cover. Results are ranked: by id, exact title, size, source.
  A release id typed in wins, and edited words drop the ids from the tags. MusicBrainz matches
  need a score of 90 and matching names, because its scores are generous ("Re-Discovery"
  scores 100 for "Discovery"). A `.gif` answer is a placeholder, not a cover. At most four
  searches run at once, one picture is decoded at a time, and a pasted address has a shorter
  time limit so the answer fits in the request's.
- **Fetching.** `net::Fetcher` is the client for every third-party fetch (the updater has
  its own, see Updater): every hop is checked by the SSRF guard
  (`net/ssrf.rs`), the connection goes to the checked address, redirects are re-checked
  (and https never drops to http), bodies are capped, images are judged by their first bytes.
  Requests carry a generic `User-Agent` (product, version, project address; nothing about the
  user) and are paced per host: one a second; a 503 or 429 is
  retried once after two seconds.
- **Images.** Every candidate is decoded and re-encoded by the server (`covers/image.rs`,
  the `image` crate with JPEG, PNG and WebP only): input at most 15 MB, 50 megapixels and
  20 000 px a side; EXIF orientation applied; output at most 1500 px and 4 MB of JPEG, and a
  300 px thumbnail served from `/api/covers/candidate/{id}`. The page only ever shows images
  of its own origin, so the CSP stays `img-src 'self' data:`. A crop is a square: `zoom` 1
  keeps the whole short side, and `x`, `y` (0 to 1) place it like CSS `object-position`.
- **Writing.** See the security model below and `covers/write.rs`. The previous `cover.jpg` is
  copied to `<state>/cover-backups/` first, for Undo, which is refused once `cover.jpg` is no
  longer what Tonearm wrote and puts the old file back byte for byte if it still looks like an
  image. The mode is set on the open file, past the service's `UMask=0077`, because MPD and
  file shares must read the cover. Marks (Wanted, No cover; 100,000 at most) live in
  `<state>/covers.json`, and one that cannot be saved is refused; Wanted albums are searched again weekly (50 a run, the longest
  waiting first; an album that got a cover some other way, or left the library, leaves the
  list) and what is found becomes a suggestion, never a write.
- **Bulk job and review.** The bulk job runs only when the user asks: **Search all**
  (`{"action":"start","states":[...]}`, the states of the filter shown), **Search selected**
  (`"albums":[ids]`, in the table's order) or **Find covers** (missing and wanted, `low_res`
  adds low-res). One job at a time (`409 Busy` otherwise); `cover_status.bulk` carries
  `done`/`total`, `found`, `current_id` (the row says "Searching…") and `nothing` (the albums
  of this job no source knows, until the next job). The queue and those counts are saved to
  `<state>/cover-search-job.json` after every album; at start a queue that is not empty is
  resumed once the library is read, so a restart costs at most the album being searched.
  Stop empties the queue and gives up the album being searched: `Stop` (`stop.rs`, a watch
  channel) is asked, `BulkJob.stopping` is published at once, and `Stop::unless` drops the
  search in progress, so no request is waited for. The album given up is not counted and its
  candidates are forgotten. A host's next slot is reserved before each request, so a search
  started right after still keeps the pace. The tag lookup (`Tidy::start_all`, `cancel_all`,
  `Job.stopping`) stops the same way and drops the album's "searching" entry. Jobs that write
  files (`jobs.rs`) finish the file or album they are on and publish `stopping` when asked.
  The bulk job and the weekly
  re-check suggest, for each album, the best suitable candidate (larger than the album's
  current picture and at least 500 px) and up to three others that *look different*: each
  picture gets a difference hash (dHash, 64 bits of a 9 x 8 greyscale copy) and two pictures
  whose hashes differ in at most 10 bits are the same artwork, of which only the better is
  kept. When the best is an exact MusicBrainz match, only exact matches are offered beside it.
  The page lists one row per album in one table (`.ctbl`, below), suggestions first
  (`Suggestion.others` empty: **Fix**; several: **Choose**, which unfolds the finder in the row
  with the suggestion's candidates first). The best is
  kept in full, the others as thumbnails with their source address; a chosen other is
  downloaded and re-encoded again (paced like every image fetch) when it is written.
  Choosing a new cover for a low-res album is the confirmation to replace its `cover.jpg`
  (the page's **Replace** sends `replace: true`; a `409` for a `cover.jpg` the list did not
  know about turns the button into an explicit **Replace**). A
  write refused by the file system (read-only, or permission denied) is `WriteError::ReadOnly`
  (HTTP 403, "the music folder is read-only on this server"); an approval stops at the first
  one instead of trying every album. The reason a write failed is kept per album in
  `bulk.errors` and shown on its row. A
  suggestion whose kept picture is gone at start is dropped, as are choices whose thumbnail
  is gone and choices from a source Tonearm no longer asks (Deezer, iTunes) unless the admin
  added a source of that name. Once the library is read, and whenever it changes, suggestions
  for an album that left the library or has a good cover by now (checked, not a guess) are
  dropped: without that, a suggestion saved by an older run would offer a cover for an album
  that has one, and **Fix** would fail on the existing `cover.jpg`. The suggestions are saved to
  `<state>/cover-suggestions.json` (with those addresses) two seconds after they last changed
  and read back at start with their pictures (other files of `<state>/cover-candidates/` are
  removed then). Approving runs in a background task, one
  cover after the other: `cover_status.bulk.writing` counts down and `bulk.failed` keeps the
  last five reasons; the HTTP call returns at once (hundreds of writes on a network share
  outlast the 15-second request limit).
- **Keys** (fanart.tv, Discogs, Last.fm) are secrets: `secrets.json` (0600) or systemd
  credentials, write-only toward clients (`GET /api/covers/keys` says only whether each is
  set), sent in headers where the service allows it and redacted from every error text.

### Custom cover sources

The admin of one server can add image sources without a release: one JSON file per source in
`cover-sources/` next to `config.toml` (`/etc/tonearm/cover-sources/` by default), read at
start (`covers/custom.rs`). No file, no source: the hook is off unless the admin turns it on,
and Tonearm ships no definition. A definition is data, never code (unknown fields are
refused), at most 16 KiB, eight files at most, each name once:

```json
{
  "name": "Example Images",
  "search": "https://images.example.com/search?artist={artist}&album={album}",
  "results": "/data",
  "image": "/cover/url",
  "artist": "/artist",
  "album": "/title",
  "size": "/cover/px",
  "rewrite": { "from": "/200x200/", "to": "/1200x1200/" }
}
```

- `search`: an `http(s)` address with `{artist}` and/or `{album}`, replaced by the search names,
  URL-encoded.
- `results`: a JSON pointer to the list of results (empty: the answer is the list); `image`:
  the pointer, in one result, to the image address.
- `artist`, `album` (optional): pointers to the result's names; when set, only results whose
  names match the album (the same loose comparison as the other sources) are kept, and they
  label the candidate.
- `size` (optional): pointer to the picture's smaller side in pixels; smaller than 500 px is
  not downloaded.
- `rewrite` (optional): text replaced in each image address (a thumbnail size by a larger one).

The sources are step 4 of the search, asked only when the built-in ones found nothing suitable.
The search and every image go through `net::Fetcher` like the built-in sources (SSRF guard,
size caps, one request a second per host) and every picture is re-encoded, so the CSP does not
change; an image address in an answer that points inside the network is refused like a pasted
one. A search address on the server's own network (loopback, private, link-local) is refused
when the file is read. A file that cannot be used (not JSON, an unknown key, a bad pointer, a
refused address) is skipped with a warning in the log naming the file and the reason; a source
that fails during a search shows its error as a note in the finder.

To add one on an installed server: create the folder `root:tonearm` mode `0750` and each file
`root:tonearm` mode `0640` (like `config.toml`: the service reads them, never writes them), then
restart Tonearm. The log then has `custom cover source added name=…` for each source. Updates
replace only `/usr/local/bin/tonearm` (`tonearm-update.service` may write nothing else but its
state directories), and the installer keeps what it finds in `/etc/tonearm`, so the folder stays.

### The compact table (`.ctbl`)

`crates/tonearm-ui/style/app.css` has one shared style for dense lists that unfold in place:
`ul.ctbl > li` rows (`.open` when unfolded), each a `.ctr` grid of cells `.c-sel` (checkbox),
`.c-art` (thumbnail; on Covers the current cover, `.c-now`, then the one found), `.c-main`
(a button with the name in a `span` and a `small` second line; it unfolds the row), `.c-meta` (status), `.c-act` (the one action) and `.c-tog` (chevron), then
`.c-err` (an error on that row) and `.c-more` (the unfolded part). `.ctbl-head` is the header
line (select all), `.ctbl-bar` the sticky bar for the selection, and `.sumbar` the one-line
bar of counts above. At 520 px of width or less the meta column is hidden; Covers rows then wrap, with
`.c-main` under the pictures and the meta text repeated in it (`.c-found`). The Covers page uses
it, and the Activity log a tighter variant (`.ctbl.logs` rows under `.ctbl-head.day` headings);
other lists should too rather than adding another table style. Tags & names adds the variants
`.ctbl.cols` (albums in aligned columns), `.ctbl.paths` (file names) and `.ctbl.hist` (changes).
Duplicates adds `.ctbl.dup` (To review: two `.c-meta.two` cells of two lines, **Kept** and
**Goes**, under a `.ctbl-head.dup`; unfolded, `.c-more.copies` lists every copy with a `.c-tag`
of keep, goes, compare or flagged) and `.ctbl.lst` (Flagged and the trash: tick box, song and
path, size and when, one button; the date is `auto::when_text`, as in Automations: with
a browser date call of its own the build crossed a threshold in wasm-split's grouping of
shared code, and 25 KB of it moved into every tab's first load).
At 520 px or less the two cells are hidden and `.c-found`
says the same under the title; paths wrap.

**Reviewing duplicates** (`views/duplicates.rs`) is all in the page; the server has no new
route. The list is `ordered` by the page (artist, album of the kept copy, or the server's
order, most certain first). There is no sheet: a song whose copies differ unfolds into
`Compare`, inside its row. A flag, a dismissal or Skip calls `advance`, which unfolds the next
such song in that order (showing more rows if it is past the page) and scrolls to it. Each
copy's `Wave` (`views/seek.rs`) asks `/api/waveform` when the row unfolds, never for a folded
row; for the copy MPD is playing it is the slider (`WaveSeek`: `Scrub`, the played part
clipped by `--p`). Play on another copy of the same song sends `LibraryPlay` and, once that
is acknowledged, `Seek` to where the first one was. The copy to keep that was changed in a
row lives in `Keeps` (song id to copy index, pruned with each overview); `kept` falls back to
the suggested one. The box at the top of the table ticks `listed`, the songs on screen, never
one behind **Show more**; a change of order unticks the songs it takes off screen
(`Picked::only`); `Picked::click` is the Shift range from the last row clicked. The selection
(count, Fix, Clear) is in the header row `.ctbl-head.pin`, sticky under the top bar, not in a
`.ctbl-bar` over the rows. The rows are a keyed list (`row_key`: the song's id and what
its copies are), apart from what stands above them (`Top`), so an overview read again leaves an unfolded row, its waves, the focus and a scrub under way as
they are; a row is built again only when its song changed. **Fix
N** is one write (`plan`), built from the ticked groups with the copies as the overview gave
them: `POST /api/duplicates/fix` with `flag`, the open copies that are neither kept nor spare,
and `aside`, the spare ones (a song whose kept copy was changed to a spare one has its other
copies flagged and none set aside: the kept copy never moves). The server runs it as the
trash's job: each copy succeeds or fails alone, the job goes on past a failure and ends with
"N of M fixed, K failed" and one reason per failure; **Retry failed**
(`POST /api/trash/retry`) runs it again on what failed. The job card (`bin_table::Job`, a
`job_card::JobCard`) shows the trash's job as the server pushes it, and the page reads the
overview again when the job ends; while the first check runs it reads the overview every
1.5 s. The last push comes after MPD's rescan.

## Tags and names

`tidy/` finds what the library's tags are missing, suggests values, works out the renames one
naming convention would make, and carries out the ones asked for; `web/tidy_api.rs` is its HTTP
face (`/api/tidy…`). Nothing is written without a confirmed request, and no file is deleted.

- **Scan.** On request it reads MPD's database (`library::scan::read_all`, the same windows the
  index uses) and keeps the result until MPD's `db_update` changes. No audio is read. `read_all`
  drops the songs in Tonearm's own folders (`library::model::is_own`: the trash, `.tonearm-…`),
  whether or not MPD honours the trash's `.mpdignore`.
- **Albums** are one folder (disc folders joined) and one album tag, not the index's grouping:
  problems such as a mixed album artist only show inside a folder.
- **Problems:** no title, artist, album artist, album, track or disc number, year, genre or
  MusicBrainz id; mixed album artist or year; placeholder names ("Unknown Album", "Track 01");
  an artist spelled several ways (same name without case, accents, punctuation, "The" and
  "&"/"and"; the most used spelling counts as right).
  A MusicBrainz id counts as missing too when the library would not see the artist's: with an
  album artist tag only `MUSICBRAINZ_ALBUMARTISTID` counts, else either artist id does.
- **Suggestions,** only on request: by the tagged MusicBrainz release id; else a release search
  by name and track count, reading the best three. An album whose highest number is above its
  count of files is incomplete and is searched without the count; when no release read that way
  holds every file, the search without the count follows too. The release that matches the most
  files is offered first. An artist made of marks only (`!!!`, `+/-`)
  is part of the search; question marks and dashes stand for nobody. A release that would change
  nothing is not offered. Without that, values are read from the file
  and folder names. A candidate fills what is missing or inconsistent and leaves good values
  alone. The names are read for the whole folder at once (`parse::names_of`): `Artist - Album Tr
  11` on every file gives the track number and no title, because words that all files share are
  no title. When one file alone has no number and one number is missing, it gets that number; a
  number is never guessed when two could fit. The numbers read this way also match files
  without a track tag to a release. A suggestion is **confident** only when every file matches a track whose length is within 3 s
  (a search match also needs the same track count), and no other confident release would give
  different values. Requests go through the cover finder's `net::Fetcher`, so MusicBrainz is
  paced once for both; `cover_sources = false` switches them off. Results are kept in
  `<state>/tidy-lookups.json` and dropped when the album's tags change. In memory an album's
  candidates are held as gzip of their JSON (`Found::packed`, about a tenth of the text) next
  to the summary the album list shows (`Sure`), and are unpacked for the one album that is
  opened or fixed. The file is written by streaming on a blocking thread and read by
  streaming, so neither holds its text.
  A lookup saved under older rules (`RULES` in `tidy/mod.rs`) is forgotten when the server
  starts unless it was certain; raise it when a change finds more than before.
- **The artist alone** (`suggest::from_same_album`) is certain when a release found has the
  album's artist and title but not its lengths or tracks (another edition): only a missing album
  artist and the MusicBrainz artist id are written. It asks once more for every release of these
  names, up to 100: when two artists share the name, or there are more, nothing is certain. Nor is
  it for an album named after its artist, a release credited to several artists, or files that
  already carry another id for the artist.
- **A missing album artist** (`suggest::from_track_artist`) is certain without a lookup when all
  tracks have one artist and the folder above, or `Artist - ` in the album's folder, names it. The
  tracks' MusicBrainz artist id is written with it, because the library reads the album artist's
  id once there is an album artist. A certain MusicBrainz match comes first.
- **Title and album swapped** (`analyze::mark_swapped`): folders of one track beside each other
  with the same title, another album and another track number are taken for one album whose two
  tags were exchanged. So is a folder of one track whose title is the album of another folder
  beside it, or of the same year elsewhere: the rest of such an album when a part was put right.
  The recording is searched by the album tag on a release named as the title tag. It is certain
  when the release has that title at that number and the length is within 3 s; a track named after
  its album proves too little, so the release's artist must then be the one in the tags. An answer
  that is not certain is listed after those of the usual search. Title, artist, album artist,
  album and ids are then replaced. The album artist is never taken from such a folder, nor from
  one whose stored lookup came from this search.
- **Titles that repeat the number and artist** (`parse::embedded`) are an issue of their own.
  When every track of an album has one, the artist is one its tags or folders know and the
  numbers neither repeat nor contradict the tags, taking them apart is certain without a lookup
  (`suggest::from_titles`) and comes before any MusicBrainz match.
- **Garbled tag text** (`parse::unscrambled`) is UTF-16 read in the wrong byte order, which MPD
  hands over as characters whose low byte is zero (`匀琀攀瘀攀渀猀` for `Stevens`). Swapping
  the bytes of each character gives the text back when the result is plain letters, at least
  three characters and not one letter repeated. Text is taken for garbled only when more than
  half of its characters have a zero low byte, so ordinary Chinese rarely trips it; the few that
  do (`一一一`) are only listed: they are never rewritten and never keep an album from being
  renamed. Only text that reads back blocks the rename of its album ("garbled tag text"). Names
  with Ø to Þ or ß do not swap into characters, so they are listed and never rewritten either. The issue is raised for the title, artist, album
  artist, album and genre. `suggest::from_garbled` is certain only when every garbled value of
  the album reads back, and comes after the title pattern and before any MusicBrainz match;
  otherwise what reads back is a candidate on the album's page. Albums whose garbled text reads
  back are not renamed until it is fixed.
- **Contact info or promo text** (`library::names::without_contact`) in a title, artist, album artist or
  album: an email or web address, a telephone number (international, North American or French in
  shape, or any long number next to a word such as "booking"), "booking:", "download from",
  "promo only". `suggest::from_contact` writes what is left of the tag, else the folder or file
  name; it is never certain, so such an album is Ready to fix only when MusicBrainz agrees
  (which is asked for the folder's name). The album is not renamed meanwhile, and Covers neither
  searches for it (bulk, weekly or on opening its row) nor counts it in "Search all".
- **A busy source** (503 or 429) is asked again after 2, 5 and 15 seconds
  (`Fetcher::get_patiently`), so waiting adds at most 22 seconds to a call; a call that gets no
  answer in time (15 to 20 seconds) is not repeated. Both are shown as "busy". A bulk cover
  search puts an album that got nothing for this reason
  at the end of its queue once, and never marks it "wanted" for it.
- **The album page's editor** (`views/tag_editor.rs`, in the `tidy` chunk) reads the files' tags
  with `POST /api/tidy/tags` and writes with `POST /api/tidy/edit`. Each change names the value
  it replaces. A file that MPD's database (the scan the page was built from, not the file) no
  longer lists, or whose value there is no longer the one replaced, is left out with all its
  changes and reported as failed with its reason; the other files are written, and the edit
  is refused only when no file is left. The request may hold `MAX_EDITS` (5,000) changes in up
  to 4 MiB. `tidy/edit.rs` refuses the whole edit for other fields than the eight of
  `TagRow::value`, titles emptied, numbers that are not above zero, control characters, line and
  paragraph separators, and more than 300 characters. `edit::value` holds the rules of one
  value: it first takes out the characters nobody can see (`text::visible`: zero-width space,
  soft hyphen, word joiner, byte order mark, the bidirectional marks, embeddings, overrides and
  isolates, and tag characters outside a flag) and trims. A zero-width joiner stays after a
  letter of a joining script (Arabic to Sinhala, Myanmar, Khmer, Mongolian) or between two
  emoji, a zero-width non-joiner between two such letters. Every value a suggestion offers
  passes the same `edit::value` in `Changes::set`, MusicBrainz ids included: one that is refused
  is not offered, and its candidate is not certain (`from_titles` then offers nothing). A lookup
  saved in `tidy-lookups.json` with a value that does not pass (`edit::fits`) is forgotten when
  the server starts, so the album is looked up again. It then runs as any tag write: journal, Undo in Changes, an Activity entry
  ("Wrote tags in N files"; every tag write logs one, the bulk fix and the artist spelling too).
  An empty new value removes the tag (`per_file`); only this path can carry one, because the
  others take their changes from `Changes::set`, which skips empty values, or from an artist
  name that exists. Undo writes back the values the journal read before, empty meaning absent.
  The editor lives in the album page, not under the `Tidy` component; it follows the same pushed
  job state and shows the same end report (`views/job_card.rs`) when a write fails in part;
  the track list is replaced rather than hidden, and the
  editor is mounted outside the page's `match` so that what was typed survives a change of the
  library. After a write the album can change id (a new title or album artist makes it another
  album to the library): once the catalog has changed the editor leaves for the album with the
  typed title and artist, or for Artists, and after eight seconds it closes anyway.
- **Files that cannot be written** (`tidy/refused.rs`): a write that fails for a reason trying
  again does not change (`FileError::for_good`) is kept with its sentence in
  `<state>/tidy-refused.json`, until the file is written or another version of Tonearm starts.
  The album then leaves the certain ones and is listed under Needs you with that reason
  (`TidyAlbum::refused`).
- **Artists without a MusicBrainz id** (`tidy/link.rs`, `GET /api/tidy/artists`): one entry per
  artist none of whose albums carries an artist id, compilations and placeholder names left
  out. `POST /api/tidy/artists/lookup` asks MusicBrainz for releases by that name with one of
  the artist's album titles, then for the artists of that name. It is **certain** when one
  artist alone has two of the albums, or one of them when nobody else has the name; an album
  named after the artist does not count, and an answer MusicBrainz cut short is never certain.
  The namesakes are otherwise offered with the albums each one has. Answers are kept in
  `<state>/tidy-artists.json` until the artist's album titles change. `POST
  /api/tidy/artists/link` writes the id into every album of the artist, and a missing album
  artist with it, because the library reads the album artist's id once there is one.
- **One value on several albums** (`POST /api/tidy/set`): one of `edit::SETTABLE` (album artist,
  artist, album, year, genre) on every track of the albums named that does not hold it. More
  than ten albums make several batches of one run, undone together.
- **The bulk fix** writes only what the page listed. A confident match that would change
  something is sent with a summary (tags it adds, tags it replaces) and a version of the tags
  and changes; `POST /api/tidy/apply-confident` takes those albums and versions, writes the
  ones that still match and leaves out the others, each named in the end report ("its tags or
  its match changed since the list was shown, so it was left alone").
- **The page** keeps albums (certain ones apart from the rest), artists and file names
  on separate tabs, in the compact table (`.ctbl`; `.ctbl.cols` lines the rows up in columns from
  700 px). A certain album's row unfolds into its sources (one radio each) and, for the chosen
  one, Before | After (`views/tidy_diff.rs`): the values every changed file shares in one table,
  then a line per file in track order. The current values come from `/api/tidy/tags`, asked once
  for the files of all sources, so the rows stay the same when the source changes. A tap on an
  album under Needs you starts the walk there (`FixEach`), over the albums the filter and the
  search leave. **Select** ticks albums and `views/tidy_pick.rs` sets one value on them. A button
  that would be refused at that moment (a job runs, the folder is read-only) is not shown. There
  is no separate dialog besides the confirmation of a write. The overview is read again in place
  after a write, so the list keeps its place.
- **The dry run** (`GET /api/tidy/names`) answers one summary per album to rename plus the
  folders left alone; an album's old and new file names (`/api/tidy/names/{id}`) are read when
  its row is unfolded.
- **The walks** (Fix all tags, Fix all spellings) share `views/walk.rs`: `Steps` is the cursor
  (what became of each step, the step shown, writing, the problem to show; `mark` takes the
  rule for the step's new state), `walk_keys` filters the key presses once and maps them to
  leave, write, skip, back or another key, and `end` is the last screen. A focused radio button
  or checkbox keeps its arrow keys and does not count as typing, so the letter keys and Escape
  work there.
- **Fix all spellings** (`views/tidy_spell.rs`) is a walk through the spelling groups the
  Artists tab held when it started. Merge posts `/api/tidy/spelling` and moves on as soon as
  the server accepts it; a refusal keeps the artist. **Merge all** posts
  `/api/tidy/spellings` with the spelling to keep for each artist: the one chosen in the list,
  else the most used, and nothing for an artist whose two top spellings tie.
- **The merge queue** (`jobs::Queue` with the record in `tidy/work.rs`, one mutex) lets spelling merges follow
  one another without waiting for MPD. A merge asked while a merge job runs joins that job:
  `place` appends its batch, its file stamps and the restart record (`tidy-retry.json`, written
  by `keep_for_retry` as for any tag job), and the job's loop takes waiting batches with `next`
  until there are none. The job's first step writes the queue's record under the queue's lock,
  so a merge that joined before it is kept. `next` finding none ends the job's part in the queue under the same
  lock as `place`, so a batch either joins the running job or starts a new one. `place` decides
  under that lock: join the job that writes, start one, or wait. Between `next` finding none
  and the job's end a new merge waits on the queue's `ending` watch channel, which the job's
  end clears, then asks `place` again, so jobs ending one after the other each make it wait; it
  is not refused for timing (after `ENDING_PATIENCE`, 10 minutes, it is
  refused with a reason). A merge job ends
  when its files are written, without `follow`: its batches stay unsynced in the journal.
  The queue then waits its settle delay (2 s; 1 s in the crate's unit tests, so the HTTP tests in
  `tests/tag_paths.rs` run with 2 s and the job tests with 1 s); every merge asked meanwhile takes a new turn, and only
  the latest turn, with no job running, runs `catch_up`: one `follow` (the MPD rescan) over
  the batches unsynced when it starts. A merge written during that rescan is not in that list
  and gets its own turn. Spellings asked since the last rescan are hidden from the overview
  and refused if asked again; any other job's `follow` clears them too. There is one job
  state: the queue adds none.
- **The album walk** (`views/tidy_fix.rs`) shows one album at a time: under Needs you
  (`FixEach`), and over the folders the renames leave alone (`FixAll`, **Fix all tags** on the
  File names tab, which first writes the certain fixes and reads the plan again). A case is
  `GET /api/tidy/album/{id}`, whose `files` names every file of the folder, with current values
  from `/api/tidy/tags`. `views/tidy_case.rs` holds what is not on the screen: the suggestion to
  start with (a release before the names), the values each field starts from, and what to send.
  Write posts `/api/tidy/album/{id}/apply` with the suggestion chosen, if any, and the typed
  values as `edits`, which win over the suggestion (`edit::over`). A **mixed folder** (album
  missing or a placeholder, three or more proposed artists, one track number on several files)
  never gets a suggested album name and its suggestion is never applied whole.
- **Writing in the background** (`views/tidy_queue.rs`): a write joins a queue in the page and
  the next album is shown at once. The queue posts one write, waits on `GET /api/tidy/work`
  until the job ends, then posts the next. A write that fails marks its step and is named, with
  its reason and a way back to it, on the step shown and on the last screen. Leaving the walk
  does not empty the queue; closing the page does, so the browser asks first while a write is
  waiting (Safari on a phone may not ask).

### The naming convention

`Album Artist/Year - Album/NN - Title.ext`

| Case | Rule |
|---|---|
| No year known | `Album Artist/Album/…` |
| Several discs | one folder, `1-01 - Title` |
| Compilation (album artist "Various Artists") | `Various Artists/Year - Album/NN - Artist - Title` |
| Featured artists | not in folder names; whatever the title tag says stays in the file name |
| "The" | kept as written (sorting already ignores it) |
| Case | as tagged, never re-capitalised; the extension is lowercased |
| `:` | `": "` becomes `" - "`, a bare `:` becomes `-` |
| `\ /` · `?` · `*` · `< > \| "` | `+` · `!` · `-` · removed |
| Repeated spaces, dots, dashes, underscores | collapsed to one |
| Leading dots and spaces; trailing dots, spaces, dashes | removed |
| Characters nobody can see (`text::visible`) | removed; joiners a script or an emoji needs stay |
| `CON`, `NUL`, `COM1`… | an `_` is added |
| Length | each name at most 120 characters and 220 bytes (SMB and ext4 stop at 255) |

The character rules follow Lidarr's, so the two agree. An album is **left alone** (and listed
with the reason) when a title, track number, disc number or album tag is missing, names are
placeholders, the album artist is mixed or unknown, the artist spelling differs from the usual
one, it comes from a CUE sheet, or two files would get the same name (compared without case,
as an SMB share does).

### Writing

One change runs at a time (`tidy/work.rs`), in batches (10 albums of tag fixes, or about 50
files of renames). It is refused when the music root cannot be written ("read-only on this
server"), which leaves every preview working.

- **The job** answers the request at once and runs on the server; every blocking file call
  runs off the async runtime, so the server keeps answering. Its state (`jobs::Job`, a watch
  channel of `tidy::WorkStatus`: phase, counts, the current file with its new path and album
  (`current`, `current_to`, `current_album`), for a bulk fix the albums done and in all
  (`albums_done`, `albums_total`, an album counting once its last file is done), then the
  summary and up to 500
  failures) is pushed to every client as `ServerMsg::Job { of: JobOf::Tidy, status }`, after
  `Welcome` and on every change (at most every 250 ms, the last state always), so a page
  opened or reloaded in the middle of a job shows it
  at once; no page polls. `views/job_card.rs` draws it for any `JobOf` (a page can give its
  own heading and add to the card): progress and current
  file, **Stop**, then the summary, the failures and **Retry failed (N)** when
  `WorkStatus::retry` is above zero. `GET /api/tidy/work` carries the same status with the
  Changes list. `POST /api/tidy/stop` halts any job: a tag
  write between files, a rename between albums, an undo between batches. A rename logs its
  start, its end and up to 20 failures in the Activity log; a tag write logs how many files it
  wrote.
- **The run log** (`tidy/log.rs`) holds one line per file of the current job, in memory, the
  newest 5,000: time, album, file, new path, result (`moved`, `written`, `left`, `failed`) and
  why. It is not part of the pushed status. `GET /api/tidy/log?after=N` returns the lines after
  line N and the run they belong to; the card (`views/tidy_run.rs`) asks while its log is open,
  when `done` changes, at most once a second. `GET /api/tidy/batches?before=ID` returns the
  changes older than those `GET /api/tidy/work` lists. The card counts the time left from the
  rate since the page first saw the rename, after five seconds and ten files.
- **A tag job goes on past a file that fails.** It ends "N of M tracks fixed, K failed" (and
  ", stopped before the other X" after Stop), the failures grouped by reason. The files worth
  another try (read-only file or folder, no permission, no room, an I/O error, and those a
  Stop left) are kept with their changes in `<state>/tidy-retry.json`; `WorkStatus::retry`
  counts them and `POST /api/tidy/retry` writes them again as a new job. The file also keeps
  each planned file's size, modification time and inode (`tags::stamp`, taken when the job starts):
  a retry, which can come hours later or after a restart, leaves alone a file that no longer
  matches (`Replanned`, "it was changed since this was planned"), so it never writes over what
  another tool set in between. A file that no longer matches but already holds the planned
  values (written before a restart cut the job) is passed over as done. A file whose tags cannot be read or rewritten, or that changed
  during the write, is not offered again. The file also holds what a running job has
  not reached, so after a restart mid-job the status says how many files may not be done and
  offers the same retry. The next job replaces the list.
- **Runs**: the batches of a rename of several albums share a `run` id. Changes shows them as
  one row, and `POST /api/tidy/run/{id}/undo` undoes those still standing, newest first.
- **The Changes list**: each batch in `GET /api/tidy/work` carries `summary`, one entry per
  field with the number of files and the old and new value (empty when the files differ; a
  rename has one `Folder` entry). `GET /api/tidy/batch/{id}` answers `changes` (file, field,
  old, new) and `moves` (from, to) for an unfolded row, 404 for an unknown id. A tag batch is
  labelled with the artist and album as they will read after its changes. The row's date is
  the batch id, in milliseconds.
- **Undo log** (`tidy/journal.rs`): `<state>/tidy-journal/<id>.json`, written before the first
  file of a batch is touched, with the old tag values or old paths and MPD's stickers. A batch
  can be undone unless a later one still standing touched the same files. An undo that fails
  partly stays open to be tried again. Ids rise with time; one that comes from a request is
  looked up and never builds a path.
- **Tags** (`tidy/tags.rs`, with `lofty`): the file is copied in a stream to a hidden copy
  beside itself (`.tonearm-copy-<pid>-<n>.tmp`), `lofty` edits the copy in place, the copy is
  read back from the disk and checked, synced, then renamed over the original and the folder
  synced, so a failure at any step leaves the original and no copy. One code path serves every
  type (`Kind`: MP3, FLAC, MP4, Ogg Vorbis, Opus, WAV, AIFF, APE, WavPack) and
  every tag format (`Format`: ID3v2, Vorbis comments, MP4 atoms, APE). Vorbis comments are
  edited by their own key names, so a comment `lofty`'s generic tag would convert badly (a
  bare `RATING`) is written back as it was, and every key `lofty` reads as the edited field
  (`ALBUM ARTIST` beside `ALBUMARTIST`) is replaced with it. An ID3v2 tag is split
  (`Format::edited`): only the frames that hold an edited field go through the generic tag, so
  the others keep their spelling (a track `01/04`, or `A1` for a side of a record), and a new
  number keeps the total of the old one. MP4 and APE tags go through the generic tag whole. For
  FLAC, Ogg Vorbis and Opus `lofty` reads the numbers as they are spelled for a write
  (`implicit_conversions` off), so `03` does not become `3`. After `lofty` has written an ID3v2 tag (MP3, WAV, AIFF), `id3::put_back` walks
  the tag before and after and puts back, byte for byte and in their order, every frame
  the edit does not name that `lofty` left out or wrote in other bytes: the sort names `TSOP`,
  `TSOA` and `TSOT` in ID3v2.3, a second `TXXX` with the same name, a `TXXX` whose name it
  wrote in upper case, a genre of two values it wrote as `(A)B`, and every `TXXX` frame beside
  the MusicBrainz ones when an id is written. It does so when the tag after
  holds no more frames of that id than the tag before and the result fits the padding;
  otherwise the check below decides.
  An item with an empty value is not counted as lost. The check refuses a copy
  that does not hold the new values (`NotBack`), that lost any other tag item, picture
  included (`OthersLost`, which names the item, as in "rewriting it would lose a tag it holds
  (TSOP)": the items before must all be among the items after), or whose sound
  differs (`SoundChanged`): `tidy/sound.rs` compares, per container, the bytes that are not
  tags (MPEG, APE and WavPack streams without ID3 and APE tags; FLAC blocks other than
  comments and padding plus the frames; the MP4 `mdat`; the RIFF `data` or AIFF `SSND` chunk;
  Ogg packets other than the comment header). Some things `lofty` cannot carry through a
  write are carried around it. The `PICTURE` blocks of a FLAC, whose label, sizes or length
  `lofty` would write anew, get an unused block type for the write and their own back after it
  (`sound::hide_covers`, `show_covers`); a copy where one differs is refused as `Changes`, which
  names what changed. A Lyrics3v2 block at the end of an MP3 (`lofty` strips it) is
  cut from the copy before `lofty` writes and pasted back before the ID3v1 tag after
  (`sound::cut_lyrics3`, `paste_lyrics3`); the check requires the same block in both files
  and does not count it as sound. A FLAC that starts with ID3v2 tags (`lofty` will not save
  it) is read and written through `Behind`, a view of the file that starts at `fLaC`; `open`
  takes such a file for a FLAC whatever the probe says, and the check requires the bytes in
  front unchanged. A picture inside the comments of a FLAC (`METADATA_BLOCK_PICTURE`; `lofty`
  moves it to a `PICTURE` block) is counted with the pictures in blocks, before and after
  (`Kind::loose`): every picture before must be there after and their number must be the
  same, and `sound.rs` requires every `PICTURE` block of the original, byte for byte, among
  those of the copy. What `lofty` would drop without a word is
  refused instead: for a write every type but MP3 is parsed strictly (a comment that is not
  UTF-8, a field name outside the specification, a damaged atom or chunk make the file
  `Unreadable`); an MP3, WAV or AIFF whose ID3 frames cannot be walked to the end of the tag
  (`Damaged`) or are fewer after the write (`id3::lost_frame`), and an MP4 whose
  list of atoms (walked by `sound::keeps_atoms`, not by `lofty`) is not all there after the
  write, or that holds a `meta` directly under `moov` beside a `udta` (`lofty` would add a
  second tag list there), are `OthersLost`. An atom that holds a whole number must come back
  in the same bytes (`lofty` writes a name it does not know in another width and any flag as
  0 or 1); the tempo alone is held to its value. An APE or WavPack file must hold every item
  the edit does not name with the same key, flags and value (`sound::keeps_ape`; `lofty`
  drops flag bits that mean nothing). Tags in a `meta` under `moov` beside a `udta` are shown
  all the same: `sound::mp4_tags_beside` hands `lofty` the type atom and that `meta` under a
  `udta` of its own, for reading only. In ID3 and APE tags a number and its total are one
  value (`3/12`), so clearing the number clears the total with it; two genres written to an
  ID3v2.3 tag are one frame, `A/B`. A read-only file and a symbolic link (`Link`) are refused before
  anything is copied, a file in a folder the server may not enter is `NoAccess`, and a file whose size, time or inode changed while the copy was made is
  left alone (`Changed`, which wins over any other failure of that write). A real I/O error
  while `lofty` saves is passed on as such, so the file is offered for retry. MP3 and FLAC are spliced in 64 KiB pieces and allowed up to 4 GiB; the other
  types are held once in memory by `lofty` and allowed up to 64 MiB (`TooLarge`). Every
  write to the copy (`fsutil::copy_paced`, `tags::Behind`) is sent to the disk each 8 MiB
  (`fsutil::Pace`: `sync_data`, then `posix_fadvise(DONTNEED)`), and what the copy and the
  check read is released the same way (`fsutil::forget`), so the page cache a write holds
  stays near 8 MiB whatever the file's size and however slow the share: on a network
  filesystem the kernel does not slow a writer down for the service's memory limit, and
  unwritten pages count against it. Before
  anything is read, a file whose content `lofty` takes for MPEG only by finding a frame after
  other bytes, under a name of another type (a damaged AIFF or WAV), is `Unreadable`, and
  a file whose type only its name tells is `Unsupported`, unless that name says MP3 and it
  starts as one. A file named MP3 is one when the sound that follows its ID3 tags starts with an
  MPEG frame, whatever `lofty` finds inside a second tag. A tag
  `lofty` refuses to read is read a second time in its relaxed
  mode, so the file is listed with its other tags; a write still parses as before. Before
  `lofty` reads an MP3, a WAV or an AIFF, `tidy/id3.rs` mends the ID3 tag (at the head of the
  MP3, or in the chunk of the WAV or AIFF, whose size and the size of the whole form
  `id3::rechunked` writes anew in the copy; never the sound) of what it
  would refuse: UTF-16 text without a byte order mark (the order is judged by where the zero
  bytes fall; with nothing to judge by, the file is skipped), a comment language that is not
  three letters (written as `XXX`), a date frame (`TYER`, `TDRC`, `TORY`, `TDOR`, `TDAT`,
  `TIME`) that holds the same value more than once (made one), an extended header (left out,
  as `lofty` misplaces the sound behind one), and ID3v2 tags stacked one after the other (made one, the
  first winning where they disagree, as it does for MPD). A date frame `lofty` cannot read (a
  year `2007/2008`, `unknown`, two different years) is set aside for the write under a name
  that starts with `X`, which `lofty` carries as bytes; `id3::put_back` gives it its name
  back, so it stays byte for byte, or leaves it out when the edit names the year. A frame that
  iTunes left in a later tag under its three-letter name and a zero byte makes MPD refuse the
  whole tag: such a file would be written and still show its old names. `renamed` gives the known
  ones (`TCP` and the sort names) their four-letter name and keeps any other, name and body, in a
  `PRIV` frame. `lofty` drops a track or disc that is no number (`A1`); `odd_number` reads it from
  the frame, so the undo log holds it and an undo writes it back. The check
  reads the written file through the same mending. A tag is mended only when its frames can
  be walked to padding that is all zeros. A long gap between tag and sound is
  allowed for up to 1 MiB. The new file has a new inode: the mode and, where the system allows
  it, owner and group are copied, but **hard links keep the old content and extended
  attributes and ACLs are lost**. At startup the server deletes the copies an interrupted write
  left; other `.tonearm-*.tmp` files (a case-only rename in progress among them) are only
  reported in the log, as they may hold someone's music. Tags the edit
  does not name are kept. ID3v2.3 files stay 2.3; an ID3v2.2 tag is saved as 2.4 (2.3 when spliced). The modification time always moves on by
  at least a second, or MPD would not read the file again. In ID3v2 the release id is written
  as its own user text frame, which `lofty` reads but does not write back by itself.
- **A tag `lofty` would not carry whole** (`tags::spliced`): when the write above is refused for
  an MP3, WAV, AIFF or MP4 because of what its tag holds (`may_splice`), the file is written a
  second way before the refusal counts. `lofty` gets a small file in memory with only the items
  of the edited fields (`id3::split`, `atoms::Tags::edited`), and what it writes takes their place
  in the original tag; every other item is copied byte for byte (`joined`). So a cover stored
  twice, an MP4 number of one byte, or an item no library parses does not stop a write. The check
  (`check_spliced`) requires the new values, the same other items in the same order, and the rest
  of the file unchanged.
  - *ID3* (`id3::whole`): an ID3v2.2 tag becomes 2.3, frame by frame (`raise`). Where the tag
    breaks, `salvage` looks for the next frame it knows that ends where another begins and goes on
    from there; a known frame whose size runs past the end keeps the bytes up to that point, and
    any other bytes are kept in a `PRIV` frame named `tonearm.unread`. Leftovers in the padding and
    frames without a body are dropped.
  - *MP4* (`tidy/atoms.rs`): the new `ilst` uses the `free` atom after it or leaves one. When the
    size of `moov` changes, the sizes above it and the `stco` and `co64` offsets behind it follow; a
    file in fragments (`moof`) is not moved, and one without an `mdat` is left alone.
  - *What makes MPD refuse a whole ID3 tag*: one frame whose text code is none (over 3), or a
    `COMM`, `APIC`, `POPM` or similar frame too short for its fixed part. `name_encodings` gives
    the first a code that fits its text; `stops_a_reader` finds the others, which are kept in a
    `PRIV` frame like the old iTunes names.
  - *Reading* (`tags::read`) goes the same way first: `lofty` gives no error when an entry makes it
    miss the ones after it (a `WFED` link of iTunes, an MP4 item that holds no box). A field found
    empty that way is asked of the whole tag.
  - *An MP3 cut in the middle of a frame*: with an ID3 tag in front and three frames in a row
    within 4 KB (`id3::sound_follows`), it is an MP3 whatever its first bytes look like.
- **What MPD reads before the tag** (checked with MPD on every kind of file): a FLAC, Ogg or Opus file
  that says `TRACK` or `DISC` beside `TRACKNUMBER` or `DISCNUMBER` loses the first when that field is
  edited (`stands_in`); alone, it is read as that field, so an undo brings it back. An APE tag behind an
  MP3 hides the ID3 tag as soon as it holds one entry MPD knows; the edits are then written to both, and
  an APE tag without such an entry is left as it is (`behind::follow`). An MP3 with only an ID3v1 tag
  gets its values in the new ID3v2 tag too, because MPD stops reading the first
  (`behind::first_version`). A genre number in brackets, as ID3v2.2 has it, loses the brackets in 2.4.
  MPD reads the `INFO` list of a WAV before its ID3 tag: that list is not written, so an album artist or
  a MusicBrainz id does not show for such a file. A genre an ID3 tag says by number and by name is read
  once, and only the first year is read, so what is put back is one value each. ID3v2.3 has no list:
  several genres are put back as one text with `/`.
- **Renames** (`tidy/files.rs`): paths must stay inside the music root; nothing is overwritten;
  an album whose target name is taken is left whole. Covers, booklets and scan folders move
  with an album when all the music of their folder goes to one place. Only empty folders are
  removed. A change of case only goes through a temporary name, for shares that ignore case.
- **What MPD keeps by path** (`tidy/sync.rs`): after one `update`, stored playlists are
  rewritten in place, stickers (ratings, play counts) are set on the new paths, and moved songs
  return to their place in the queue at the same position and play state. A batch interrupted
  before this is finished with the next change. The queue is read before any file moves, because
  a player that watches the folder drops moved songs at once; an undo carries the ratings and
  counts as they are at that moment, not as they were at the rename.
- **Limits.** A cover "wanted" mark follows the album's identity, so retagging an album can
  drop it.

### Lidarr

Tags & names shows Lidarr's naming settings next to the ones that match the convention and
applies them on request, changing nothing else:

| Lidarr setting | Value |
|---|---|
| Rename tracks | on |
| Replace illegal characters | on, colon: smart replace |
| Artist folder format | `{Artist Name}` |
| Standard track format | `{Release Year} - {Album Title}/{track:00} - {Track Title}` |
| Multi-disc track format | `{Release Year} - {Album Title}/{medium:0}-{track:00} - {Track Title}` |

**Write audio tags is left as it is** (re-linking after quality upgrades needs it), so Lidarr
may rewrite tags on files it manages. Lidarr has one format for all artists: it cannot add the
track artist for compilations, and writes "Unknown" for a missing year.

With Lidarr set up, renaming is refused until its naming matches. An artist folder Lidarr
manages whose name changes is renamed in one piece: while part of it is blocked, one album is
refused and a rename of all leaves the folder alone (`WorkStatus.held`, logged) and renames the
rest. A folder that keeps its name, such as one a stray compilation leaves, is not held. Tonearm
then gives Lidarr the artist's new path (without moving files) and asks it to rescan.

## Duplicates

`duplicates/` finds copies of the same song, compares them and keeps the user's choice;
`web/duplicates_api.rs` is its HTTP face (`/api/duplicates…`, changes gated like the cover
finder's). Every change is refused when the music root cannot be written, which leaves the list
and the comparison working.

- **Groups** (`detect.rs`, `norm.rs`), over the library index whenever it is rebuilt: the same
  MusicBrainz recording id; the same last three path parts (artist, album, file) under another
  folder; or the same normalised artist and title (case, accents, punctuation, "feat.",
  "Remastered" and the like set aside) with lengths within 2 s. High confidence when the album
  matches too, medium when it does not, low when version marks differ (live against studio)
  but the lengths agree. Clusters that share a track are one group; its confidence is that
  of the weakest cluster not wholly inside a stronger one. Taken out as noise: "feat. X",
  remaster marks ("Remastered 2011", "2011 Remaster"), edition and content marks ("Deluxe",
  "Explicit", "Bonus Track"), mono/stereo, "Album Version", a lone year. Kept apart as a
  version mark, so it never merges by name alone: live, remix (with the remixer), acoustic,
  demo, instrumental, edit, extended, unplugged, session, karaoke, cover. Anything else in
  brackets stays part of the title ("(Part 2)"). A spaced dash starts a qualifier, an unclosed
  bracket is read as text, and "don't" and "dont" are one word. Titles such as "Track 01" or
  "Untitled" match nothing. A track without an artist takes the album's, unless that is a
  compilation or unknown.
- **Exact copies** (`audio.rs`): copies that hold the same audio, tags aside. For FLAC the MD5
  of the decoded audio in STREAMINFO (or, when it is zero, a hash of the frames after the
  metadata blocks); for MP3 a hash without the ID3v2, APEv2 and ID3v1 tags; for anything else a
  hash of the whole file. The key starts with the extension, so a FLAC and an MP3 of one master
  never match. Members are read one at a time after each rebuild, and the keys are kept in
  `<state>/duplicates-audio.json` by path, size and modification time.
- **Keeper** (`rank.rs`): lossless, then sample rate and bit depth, then bit rate (in steps of
  32 kbit/s), then the most complete album, then outside a downloads or incoming folder, then
  the shorter path. In a set of exact copies the group's keeper stays, or the best of the set;
  the others are **spare**. An `m4a` counts as lossless when MPD reports a whole-number bit
  depth: ALAC decodes to integers, AAC to floating point.
- **Flagged** copies are hidden from the library: the library keeps the full index for the
  finder and serves one without those paths (`library::Handle::set_hidden`), so ids stay the
  same. A group always keeps one copy. **Not duplicates** takes a group off the list until its
  copies change (its id is a hash of their paths). Flags and dismissed groups are kept by path,
  so a rename or its undo in Tags & names carries them to the new paths
  (`Duplicates::follow`, called by `Tidy::follow` before MPD rescans). Batches are followed one
  by one in the order of the rename log, each once: `followed` in `duplicates.json` is the last
  one, saved together with the flags. An older version drops it when it saves that file, so it
  is also kept in `duplicates-followed.json`, read when `duplicates.json` has none. A save that fails moves no flag, and that batch is settled
  like the ones from before (below) at the next try. A flag set after a
  batch stays, and a flag whose name another file takes over is dropped. A rename made outside
  Tonearm is not followed.
- **Renames from before** are settled once per start, before the first Tags & names job moves a
  file (`settle_earlier`): `orphans::search` walks each flag through the batches later than the
  flag and than `followed`. A file still under its name keeps its flag, unless the log shows
  another file renamed to that name. The flag takes the new name only when that file has the flagged size
  (or the log shows a tag edit), no other file was renamed to that name, and the file was last
  changed (`ctime`) between the start and the end of the last logged batch that touched it, give
  or take 10 minutes, which an import, a restore or a copy made by hand later is not. A batch
  records its end (`ended_ms`). One without it (older versions) ended when its file was written,
  unless a later job wrote that file again: after the next batch began, later than 1 s for each
  rename and 3 s for each tag edit allow, or within a minute of a batch of another run. Then only
  its start counts, which those versions took just before the batch's own files moved.
  Anything else is unsure and gets no flag. What moved and what was unsure goes to Activity.
  An empty music folder (not mounted) settles nothing.
- **Set aside** moves spare copies, and only those, to the [trash](#trash), one entry per
  song, keeping their paths; after one `update` they leave the library. A copy moves only
  while it is still the file whose audio was compared (same size and time, `move_spare`) and
  the copy that is kept is still there. They are restored and deleted on the Trash page.
- **Fix** (`POST /api/duplicates/fix`, `{flag, aside}`) decides the ticked songs in one job:
  the copies to flag, then the exact copies to move. Each copy gets its own verdict
  (`flag_verdicts`: a song never loses its last copy, and a refusal for one song does not
  touch another), and the request is as large as the page's selection (8 MiB of JSON, no
  count limit below the list's own). `POST /api/duplicates/flag` uses the same verdicts
  without a job: it flags what it can and answers with the others and their reasons
  (`DupDone.failed`).
- **The job.** `fix` and `set-aside` check that the folder can be written, start the trash's
  one job (`trash::Bin`) and answer 202 with its status (`tidy::WorkStatus`); the pages follow
  it as the [trash](#trash) describes, with its summary ("1,198 of 1,200 fixed, 2 failed"),
  the failures and **Retry failed**. A second start, from here or the Trash page, is refused
  (409) while one runs. The task holds Duplicates' `writing` lock, then the trash's. Every
  set-aside goes through `move_one`. When the moving ends the two lists are saved, the task
  asks MPD to rescan and waits for it there, not in a request (requests end after 15 s), then
  writes the summary and the Activity entry. The page's card is the one Tags & names uses
  (`views/job_card.rs`).
- **Activity.** Each action that changed something writes one entry when it ends.
- **State:** `<state>/duplicates.json` (flagged and dismissed; private, replaced atomically,
  100,000 entries a list). A flag, unflag or dismissal that cannot be saved is taken back and
  answered as a failure with its reason, so the page never shows a choice a restart would lose.
- **Blocked** (`DupOverview`): `why` when the folder cannot be written; `aside_blocked` when the
  disk is full, which stops only the move of exact copies, with `trash_bytes`, what emptying the
  trash frees. The page shows the reason beside the buttons it disables; flagging and choosing a
  copy need no space in the music folder and stay available.
  What was set aside before the shared trash moves into it once (`trash/migrate.rs`).
- **Compare** shows each copy's waveform (`/api/waveform`) and plays it on the room player
  (`LibraryPlay`), which replaces the queue.

## Ratings

`ratings/` keeps likes and dislikes of tracks and albums in `<state>/ratings.json` (private,
replaced atomically). A file that cannot be read is renamed to `ratings.json.damaged` (see
[Configuration and state](#configuration-and-state)).

- **Protocol:** the command `Rate { item, rating }` (a `rating` of `null` clears it) and the
  message `Ratings`, sent after `Welcome` when there are any and on every change: one string
  with a line per rating, which the interface's first load decodes at almost no cost. A new
  connection starts with none; the list screens read `/api/ratings/list` again after every
  change, so an unrated row leaves.
  `GET /api/ratings/list` names what is rated and in the library;
  `GET /api/ratings/export` downloads the whole file.
- **Identity:** a track is saved with its path, MusicBrainz recording id and tags; an album
  with its MusicBrainz release id, folder, artist and title. After every library build each
  entry is looked up again (`resolve.rs`): a track by the same path with matching tags or id,
  else the same recording id, else the same tags, else the path alone; an album by release id,
  else artist and title, else the only album of its folder. What was found is saved back, so a
  rating follows a rename or a tag fix. An entry that matches nothing is kept.
- **Effective rating:** a track's own rating, else its album's.
- **Shuffle** (`taste.rs`): used by `LibraryPlay` with shuffle and by shuffled playlists,
  automations included. Disliked tracks are left out, unless nothing else would be left. The
  rest is drawn without replacement with these weights: liked track 3, unrated track by a
  liked artist 1.5, of a liked genre 1.2, any other 1 (weighted sampling without replacement,
  Efraimidis and Spirakis: each track gets the key `ln(u) / weight` for a random `u`, and the
  list is sorted by it, highest first). An artist or genre is liked when one
  of its tracks or albums is. With no ratings the shuffle is a plain one. Playing in order is
  never changed.
- **Random mode** (`skip.rs`): MPD picks the next track itself, so the server skips a
  disliked one as it starts. A track you start yourself plays, and nothing is skipped when
  the whole queue is disliked. MPD's own order is not weighted.
- **Discover** ([Requests](#discover-requests)): new releases hide disliked albums and
  disliked artists and list liked artists first; suggestions start from the most liked
  artists first, and one that is linked to a liked artist scores 1.5 times as high. An artist
  is disliked when an album of theirs is, nothing of theirs is liked and the library holds no
  other album (a removed album counts).

## Keep playing

When the queue is about to end, `autofill/` appends songs from the library. One task per server
owns every edit; it follows the player, the library, the ratings, the settings and the room, and
the commands reach it over one channel. It never sends `play`.

**When.** Only while MPD plays, and only on an ordinary queue. It adds when one song of the
listener or none is left after the current one, and then keeps up to 10 suggestions ahead,
adding again when fewer than 3 are left. With random on it adds only when MPD names no
`nextsong`, since anything added earlier would be mixed in. It stays quiet, and says why
(`Quiet`), when:

| `Quiet` | Until |
|---|---|
| `ThisQueue` (Not this time), `Automation` (a rule started the queue) | the listener plays an album, a playlist or a station, or empties the queue |
| `Repeat` (repeat or single), `Stream` (a station is playing or ahead) | that ends |
| `Away` | someone uses Tonearm after 3 hours without a command, or adds a song from another app |
| `RoomOff` | the monitors, the headphones or the second sound card can be heard, or MPD has a network output (`httpd`, `shout`, `recorder`, `snapcast`) |
| `FewSongs` (fewer than 10 usable songs, or none fits) | the library changes or a new queue starts |
| `Unplayable` (3 refused songs, or 3 that ended within 2 s, in a row) | the next command; also in Activity |

**The listener's songs come first.** The task knows every queue id. A new id it did not add is
the listener's: when it lands after suggestions that were not played, the suggestions move behind
it, whichever app added it. When that song is one of the suggestions ahead, the suggestion is
taken out, so the song plays once, as the listener's. Songs before the current one do not count:
a small library suggests them again. A suggestion moved in front of the listener's song becomes the
listener's. With random on there is no "behind", so the suggestions leave instead; turning
random or repeat on removes them too. Play commands run inside `playing()`, which keeps the task
from reading a half-made queue.

**Adding** uses one connection: `status`, one `addid` per song, `status` again. The songs are
taken out when the player stopped or the queue changed in between; that the last song ended and
one of them plays already is no such change. A refused song is
skipped, one at a time because a failing command list hides the ids that were added before it.

**Commands before the player's answer.** The mirror lags behind an edit, so nothing is judged
until its queue version reaches the edit's. Every edit asks for `status` first: when MPD plays
another song or holds another queue than the mirror, nothing is changed and the edit is made again
once the mirror has caught up, so a song that has just started is never removed. *Undo* keeps the songs it owes until then and adds
only those that are not in the queue any more. A short song counts as one that did not play only
when no command of the listener accounts for the change: each command heard accounts for one,
and the count starts anew once a song has played. However many *Next* commands arrive before
the song changes, that song counts as skipped once. A skip belongs to the song the engine shows
as current when the command arrives, so it counts however far behind the task is.

**The mode** is the setting `playback.keep_playing_mode`: `radio` (default) or `albums`. A change
takes out the suggestions that were not played and fills again.

**The choice** (`pick.rs`) is a pure function of the prepared index, the queue, the ratings and a
seed. Seeds are the last 20 songs the listener chose, liked suggestions and the listener's songs
ahead. Against its best seed a song gets up to 3 points for genres in common, 1.5 for a shared word, up
to 1.5 for a close mood or 2 for the same artist, whichever is most, and up to 1 for the year (all
of it within 5 years, none from 20). A link between the two artists adds up to 1.5 and a similar
sound up to 2 ([What brings songs together](#what-brings-songs-together)); what is not known adds
nothing. Songs with 0.75 points or more for one of these, the year aside, are close; then come any
points, then liked songs, then the rest. An album without a genre takes the artist's most
common one, and a track on a compilation counts for its own artist.

**Genres.** The index keeps every `Genre` MPD reports for a song, each once, joined with `; `
(`Album::genres_of`); a tag that lists several with `;`, `,`, `/` or `|` counts the same. The first
one alone stays in `Album::genre`, which Tags & names and the ratings read. A genre in common gives
the full 3 points when it is all that one of the two songs has, and less when both have others: two
songs that share one genre of two get 2.25. The reason names the shared genre only.

**Plays and skips** (`plays.rs`). Each song that played becomes a line of `plays.jsonl` when it
ends: when, the song, the time it really played (pauses left out), its length, how it ended
(`finished` from 90 %, `skipped` by Next, `left` for anything else), whether it was a suggestion
and its reason, and the song before it. Stations and podcasts are not written down. The file is
appended to, never synced, and cut back to 20,000 lines when it reaches 22,000; a line cut short by
a power loss costs only itself. It never leaves the server.

From the lines each song gets a sum that halves every 60 days. A suggestion skipped in its first
quarter counts -1, other skips -0.4, a suggestion heard to the end 0.2 and the listener's own song
0.4. A skip in the second half counts nothing, and neither does one within 5 seconds when the song
before was skipped as well: the listener is passing through. The sum stays between -2 and 0.6 and
multiplies the song's weight by 2 to its power, so by a quarter to one and a half. A song is found by
artist and title, so a rename or a second copy keeps its sum. This only changes how often a song is
drawn; ratings decide what is never played.

**Mood** (`mood.rs`) comes from tags alone: a table gives each known genre an energy, a brightness
and a family, and a few title words calm or lift a song. Two moods are close by their distance in
energy and brightness; another family counts for less than half. Where the
[sound](#what-brings-songs-together) of a song is known, its measured energy replaces the guess.

**Radio mix.** The draw is random with weight points² × the [rating's weight](#ratings) × the
weight from plays and skips, divided
by the square root of the artist's number of songs, halved for each of the artist's songs among the
last 60, and multiplied by how well the song fits the moment. The moment is an arc of 12 songs
around the mean energy of the seeds: it climbs for five, peaks, falls and rests; a sudden change of
brightness also counts against a song. The place in the arc is saved and starts again with a new
queue. Loosened in this order when too little fits: 11 songs between two of an artist, then 7, then
songs that are less close, then one song per album in a batch, then 3 songs between two of an
artist, 1, none, and last no song offered or played lately (the latest half of the library stays
out). Widening the genre before repeating an artist is what keeps a small genre from going round.

**Albums.** One whole album is added at a time, in track order, without its disliked songs. An
album needs 4 songs or 20 minutes, at most 3 hours, and no more than half of it disliked. Its first
song is scored as above; the weight is divided by the artist's number of albums. Three other artists come between
two albums of one, and an album added before, or half of it played or offered lately, waits. Close
albums come first, then less close ones, then nearer repeats of an artist, then albums heard before
(never the latest half).

Never picked: disliked songs, albums and artists, what is ahead in the queue, a suggestion the
listener removed, an artist whose suggestions were skipped twice, and in the radio mix songs shorter
than 1 or longer than 15 minutes.

The reason sent with a song names a signal of its best seed: a link between the artists of 0.75
points or more first ("Shares a member with Neu!"), then the strongest one: "Sounds like Hallogallo",
"Krautrock, 1975", "Deep House, close to House", "Funk, a mood like Disco", "More by Neu!", "From
1975". Without a seed it is "You like this" or "Random pick".

### What brings songs together

`map/` gathers two kinds of evidence for the radio mix and for albums. Each is optional: a song or
an artist nothing is known about is scored as if the evidence did not exist.

**Artist links** (`ties.rs`). They come from MusicBrainz relations and ListenBrainz similar artists,
read by the fetchers of [Requests](#requests-lidarr) at their pace. What Requests has cached counts
even with the crawl off. A relation weighs 1 (member of a band, alias, offshoot, collaboration) or
0.5 (a band's member, a supporting musician), two bands that name the same person share a member and
weigh 1, and a similar artist weighs 0.4 to 1 by its score against the most similar one. The heaviest
link of two artists counts. Artists with more than 25 members, such as orchestras, tie nobody
together.

The crawl (`playback.artist_links`, off by default) reads one artist of the library every 5 seconds,
two requests each: first those never read, and among them the artists that play, then the liked ones,
then those with the most albums. An artist is read again after 90 days, or after one day when a
request failed; failures in a row double the wait, up to an hour. Only MusicBrainz ids are sent, so
artists without one in their tags are left out, and Settings says how many. `artist-links.json` is
saved every 20 artists.

**Sound** (`sound.rs`, `listen.rs`, `autofill/hearing.rs`).
[blissify](https://github.com/Polochon-street/blissify-rs) measures 23 numbers per song: tempo,
timbre, loudness and chroma. It is under the GPL-3.0, so it stays a separate program that the admin
installs: Tonearm starts it, reads the text it prints, and neither links nor ships it. It is looked
for in `/usr/local/bin` and `/usr/bin` only.

The server never starts it itself, since decoding music needs more memory and other permissions than
the server has:

- After 60 seconds without music, with `playback.sound` on (the default) and a library that changed
  since the last complete run, the server writes `listen-request`, which holds the time of MPD's last
  update.
- `tonearm-listen.path` starts `tonearm-listen.service`, which runs `tonearm listen` as the user
  `tonearm`. It renames the request to `listen-running` and runs blissify (`init` the first time,
  `update` after that) with `--number-cores 1` at the lowest priority, with a memory limit of its
  own. It can still take more than one core for a while.
- blissify never logs in to an MPD behind a Unix socket, and the installer's MPD asks for a password. So
  the helper opens a socket of its own, `blissify/mpd` (`door.rs`), logs in for each connection and
  passes the rest through. blissify is given that socket and never sees the password.
- blissify's database holds whole paths, so after a change of the music folder the helper deletes it
  and starts over.
- When music plays, the server deletes `listen-running` and blissify is stopped. The songs already
  done are kept, and the next quiet time goes on from there.
- Every 10 minutes and at the end the numbers are copied to `song-sounds.json`, which the server
  reads. `listen-status.json` says how it ended. After a failure the server waits a day;
  switching the setting off forgets the failure, so on again asks at once.
- The helper touches `listen-running` while it works; one that is 3 minutes old is dropped.

Distances are judged against the library itself: 4,000 random pairs are measured, a song as close as
the closest 1 % of them gets the 2 points, one further than the closest 10 % gets none. Chroma counts
for less than half, as it says more about the key than about the character. Energy is the song's rank
in the library by loudness, tempo, zero crossings and brightness. Below 50 measured songs the sound
stays silent.

`GET /api/music-map` returns `MapStatus`: how many artists and songs are done, and the state of the
helper. The page asks for it while Settings > Playback is open.

**After a restart** the saved suggestions are matched with the queue by id and path, or by the
longest run of the same paths at its end when MPD numbered it anew; what does not match is the
listener's. The latest 50 played suggestions stay in the queue.

## Trash

Removed albums and the songs Duplicates sets aside go to one trash: the visible folder
`<music root>/_Tonearm_Trash/`. Each entry has its own folder, `<id>/`, holding the files at
the paths they had, so a move is a rename on the same filesystem, and a file
`<id>/.tonearm-info.json` that describes the entry. The trash folder holds a `.mpdignore` of
`*` (MPD) and an empty `.ignore` (Jellyfin), both readable by every user (mode 0644) whatever
the service's umask, since MPD runs as another user; `Bin::startup` repairs their mode, writes an
empty `.mpdignore` again (a full disk can cut it short) and a
rescan follows a repair; one that is a link is left as it is. Nothing is deleted until the trash is emptied,
and it is never emptied by itself. No scan of Tonearm lists what is in it or in a top-level
folder that starts with `.tonearm-` (`library::model::is_own`: the library index, the cover
finder's walk, the music-folder probe).

- **The disk is the truth.** An entry's description is written into its folder before
  anything moves, and `<state>/trash.json` is a copy of what the folders say, for a fast
  start. At each start (`Bin::startup`, run by `trash/migrate.rs` as the trash's job) the list
  follows the disk: an entry folder that describes itself and holds files is listed, a listed
  entry whose folder is gone or holds no file is dropped, and a folder that holds only its
  description (a move cut short before the rename, a restore cut short after it) is removed.
  Nothing is dropped while the trash folder itself is not there (a share not mounted). The id
  of an entry is its folder's name, never what the description says, and every path of a
  description goes through the same checks as any other move.
- **The folder of an older version**, `.tonearm-trash/`, becomes `_Tonearm_Trash/` at the
  first start, in one rename. When both exist, each item of the old one moves over and one
  whose name is taken stays, with a warning in the Activity log. When the rename fails (a
  read-only share) the old folder stays the trash until a later start (`Bin::dir`).
- **One mover** (`trash/mover.rs`, `move_path`): every move into and out of the trash. It
  checks that the real folders of both paths are inside the music folder (a link that points
  out is refused), refuses a source that is a link, a destination that exists and, when the
  caller gives the file's size and time, a file that changed since; then renames, and looks
  at the disk to confirm it. A rename the share reports as failed after doing it counts as
  done; a stale handle or an interrupted call is tried twice more; across filesystems the
  file is copied, synced, compared byte by byte and only then removed at the source. It
  answers with a typed reason (`FileError`), whose text is what the page shows: no system
  wording.
- **Off the request threads.** Everything that touches the music folder runs on a blocking
  thread with a time limit (`fsutil::off`, 60 s; `fsutil::off_within` with 10 minutes where
  a whole file is read or rewritten), so a share that hangs costs one job item, not the
  server; the job stops at the first item that gets no answer. Work that got no answer may
  still finish, and its reason says so; until it ends the trash and Duplicates start nothing
  else (`Bin::settled`), and a tag write that may still land stays in the journal, so Undo
  covers it. Tidy counts its own given-up writes and moves
  (`fsutil::Late`): a tag or rename job asked while one is under way is accepted, shows
  **Finishing earlier writes**, and begins its file work when the last of them ends. A write
  that never returns keeps that job waiting for as long as it runs. A restart meanwhile drops
  what had not begun. A folder copied across filesystems that fails halfway is put back whole
  (`mover::carry`). In debug builds `fsutil::must_be_off` panics when file work runs on a
  thread that serves requests, which the tests rely on. A panic inside file work fails that
  one piece of work as interrupted; a panic anywhere else ends the process, as the service
  restarts it (`fsutil::contain_panics`, the hook `main` installs: the release build unwinds).
  `<state>/running` exists while the server runs (`fsutil::Running`); finding it at start
  means the last run ended without shutting down, and Activity gets the warning
  `server.cut_short`.
- **Job status on the socket.** The server sends `Job { of: Trash }` (`ServerMsg`) when a
  client connects and as the job changes, as it does for Tags & names (at most one message
  every 250 ms while only the counts move).
- **Free space** (`space.rs`). Whether the folder can be written is a permission question
  (`files::writable`, `access(2)`): no file is created, so a full disk never stops the trash
  from being emptied. Read-only, no permission and full have their own reasons. Work that adds
  to the disk (a cover, a move across filesystems, a download) is refused with
  `FileError::LowSpace` when it would leave less than the reserve: 2 GiB, or a twentieth of a
  disk smaller than 40 GiB. The size of the file is counted on top; the reserve covers the
  state files, the small folders and descriptions of the trash, and other programs writing
  meanwhile. A tag rewrite's copy replaces its file, so it gives back what it took: it may use
  the reserve (`space::room_for_copy`) and is refused with `FileError::NoRoom` only when the
  copy would leave less than 64 MiB (a twentieth of a disk smaller than 1.28 GiB). A cover
  keeps the whole reserve: it is a new file more often than a replacement. Thumbnails and waveforms, which can be made
  again, stop at 64 MiB on the state disk. Renames inside the disk are never refused.
- **After Empty trash** on a disk still under the reserve, `Bin::space_not_freed` measures the
  free space for up to 10 s and says in the job's result when less than half of the deleted size
  came back: a snapshot (ZFS) or another hard link holds the blocks. A file still in the trash
  folder after a failed move stays listed, so it can be restored.
- **Leftovers.** A write, copy or move that fails removes its temporary file and the folders it
  made. At start `files::sweep` removes what a crash left in the music folder, by the exact names
  Tonearm gives (`.tonearm-copy-N-N.tmp`, `.cover.jpg.tonearm-N-X`, an empty
  `.tonearm-write-test-N`), and `files::sweep_state` the unfinished writes of the state folder
  older than an hour. Names carrying the running server's process id are skipped: a copy in
  progress can look old, because a move keeps the file's time and a NAS sets its own clock. A
  `.tonearm-N-N.tmp` can be the only copy of a file whose change of case
  was cut short: it is logged and never deleted.
- **One owner** (`trash/bin.rs`, `Bin`): the folder, the list and the one job. Album removals
  and restores (`trash/mod.rs`, `Trash`) and Duplicates both use it.
- **Two kinds of entry.** An album moves all or nothing: what moved goes back when a file
  fails. A song moves alone, one entry per song, with `from` saying which page sent it
  (`duplicates`, or `requests` for "Find the rest"). Either way the entry folder is created
  first (creating it is what claims the id), then its description, then the files; the entry
  is listed when everything moved, and a failure removes the folder again.
- **The list** (`trash.json`, version 2): `next` and the entries (`id`, `kind`, `from`,
  `since_ms`, `title`, `artist`, `album`, `files`, `bytes`, `units`, `lidarr`, `rating`). A
  version 1 list loads with every entry as an album. It holds `MAX_ENTRIES` (100,000) at
  most: a move that would pass it is refused before anything moves, and nothing listed is
  ever dropped to make room. A job saves it when it ends; a crash before that loses nothing,
  since the next start reads the folders. A list that cannot be read is kept as
  `trash.json.damaged`.
- **Not in the list** ("ghosts"): anything in the trash folder that is neither a listed entry
  nor one of the two ignore files: put there by hand, or a numbered folder of an older
  version that has no description. Each can be deleted; a link is left alone. To get one
  back, the user moves it out of the folder.
- **Removing an album** (`trash/plan.rs` says what moves): the album's folder, with its covers
  and booklets, when no other music is in it; else only its own files. A CUE sheet that shares
  its folder is refused. The album is marked disliked, the files move, empty folders are pruned
  and MPD rescans. Lidarr is told after the move ([below](#what-lidarr-stops-monitoring)) and
  never holds it up.
- **Restoring** (`Bin::restore`) puts an entry back: an album with its earlier rating, and
  Lidarr monitoring if Tonearm had turned it off. It is refused, and the entry stays, when something is at an old path
  again. An entry whose files are gone leaves the list. A song comes back in Duplicates' To
  review.
- **Emptying** deletes every entry and every numbered folder not in the list; other unlisted
  items stay until their own Delete.
- **The job.** Restoring several, emptying, Duplicates' Fix and set-aside, and the start-up
  check are one job at a time (a `jobs::Job` that `Bin::begin` starts; a second is refused
  with 409). The task answers
  202 with its status (`tidy::WorkStatus`). Each item succeeds or fails on its own
  (`Bin::stepped`) and the job goes on; it ends with "N of M restored, K failed" and one line
  per failure with its reason, kept until the next job. Every job but the check is started
  by `Bin::run_job` from a `Task` (restore, empty, or Duplicates' moves), whose `prepare` makes
  the checks and says what to work through; the job keeps its task, and `POST /api/trash/retry`
  (`Bin::retry`) hands it the keys that failed. Emptying ignores them and lists the trash
  again. A stop
  ends it after the item it is on. A single removal or restore is refused (409, "wait for
  it, or stop it") while a job runs rather than waiting behind it (`Bin::single`). A task
  that ends any other way still clears `running` (`Running`).
- **Lidarr** hears of a removal only after the files have moved; see
  [What Lidarr stops monitoring](#what-lidarr-stops-monitoring).
- **Locks.** `Bin.writing` is held by every change. Duplicates takes its own `writing` lock
  first, then the Bin's, never the other way round; album paths take only the Bin's. No lock
  is held across a call into the music folder on a request thread.
- **The move from `.tonearm-removed/`** (`trash/migrate.rs`): before the shared trash,
  Duplicates set copies aside there. At each start while that folder or its list exists, every
  file moves into the trash with what the old list knew of it, and leaves the old list. A file
  that cannot move stays, is logged, counted on the Trash page (`left_behind`) and tried again
  at the next start. An old entry whose file is gone is dropped and logged, but only when the
  music folder is there. Nothing is deleted, and a second run changes nothing.
- **HTTP** (`web/trash_api.rs`): `GET /api/trash` (the list newest first, `folder`,
  `ghosts`, `left_behind`, `job`, `writable`, `why`),
  `GET /api/trash/preview/{album}`; `POST /api/trash/remove`, `restore` (one entry, answered
  when done, for Undo), `restore-many` (`{ids}`, a job), `empty` (a job), `retry` (a job),
  `stop`, and `ghost/delete` (`{name}`, one plain name). Changes are gated like the cover
  routes; reading is not. Removals, restores, emptying and what the start-up check did are
  written to the Activity log. A removal runs detached from the request, so a closed page
  cannot leave a half-done move.
- **Page** (`views/trash.rs`, `#/music/trash`, in the `duplicates` chunk with the pages that
  link to it): the job card, where the folder is, Empty trash, the list as `bin_table::Table`
  (the table of Duplicates' Flagged, with Restore; one row calls `restore`, several
  `restore-many`) and the unlisted items. The job card (`bin_table::Job`) is the same on this
  page and on Duplicates and shows the trash's job whichever page started it, also on a page
  opened while it runs: it follows the job the socket pushes and has the page read its list
  again when the job ends. It shows the summary, the failures and **Retry failed (N)** while
  `WorkStatus::retry` is above zero.
  Links to the page: Liked & disliked, the end of a job in Duplicates (`Job` with
  `trash_link`), and Settings › Library (in the `sections` chunk). Nothing of it is in a tab's
  first load: the first module only gains the route.

## Fix counts

The Music page's chips and the fixing pages (Covers, Tags & names, Duplicates) show the same
numbers because one task counts them (`fixes.rs`) and sends them to every browser as
`ServerMsg::Fixes` (`FixCounts`):

| Count | What it is | Where it comes from |
|---|---|---|
| `covers` | Albums whose cover is missing or low-res and that are not marked "wanted" or "no cover" | `CoverCounts::to_fix` of the cover finder's status |
| `tags` | Albums under "Ready to fix" and "Needs you" | `Tidy::to_fix` (`TidyAlbum::to_fix`, the rule the page lists by) |
| `names` | Files that Rename all would rename | `Tidy::to_fix` (the length of `naming::plan`) |
| `duplicates` | Songs with copies to review | `Duplicates::to_review` (no file is read) |

Counting Tags & names reads MPD's database (kept until MPD's `db_update` changes) and works
out the rename plan, so the task counts only while a socket is open: the first one to connect
starts the count, and with none open a change waits for the next. The task counts again when
the library index was rebuilt (`LibraryStatus.built_ms` changed)
and when a fixing module rings its `Bell`: Tags & names after a write, an undo or a lookup,
Duplicates after it looked through the library and after every flag, unflag, dismissal or
move. Each of those counts gives a new `rev`; a fixing page that is open reads its lists again
when `rev` changes (`Conn::on_fixes_changed`), so a rescan or a change made in another window
shows without a reload. The cover count follows the cover finder's status on its own and does
not change `rev` (the Covers page already follows that status). The first count after a start
keeps `rev`. A count that cannot be made (MPD unreachable) keeps the last numbers. Changes that arrive within 300 ms are counted once.

On the album page (`views/album_check.rs`, a screen of the `tidy` chunk, fetched when the menu
entry is first used) each problem is a line with a button: a cover opens the page's own
Find cover sheet, tags and names are links to `Route::TidyAlbum` and `Route::TidyNames`
(`#/music/tags/album/{id}`, `#/music/tags/names/{id}`, the id checked as sixteen hex digits),
which open Tags & names on the Albums or File names tab aimed at that album through
`Writes::fix` and `Writes::names`. An id that a tag fix or a rename has since changed is no
longer there: the page then shows its whole list and says the album has nothing left.
Duplicates is a link to `Route::DuplicatesOf` (`#/music/duplicates/album/{library id}`): the
page keeps, of each overview, the songs with a copy in that album (`only_album`, on
`DupCopy::album_id`, which the server takes from the full index so that a flagged copy
counts as it does in the check); the button that sets aside every exact copy of the library
is not shown there. A line of `unchecked` links to the page that scans its `kind`.

**Check this album** (`GET /api/library/album/{id}/check`, `fixes::Sources::album_check`)
asks the same functions for one album, matched by its files in the full index (flagged copies
included): the cover finder's state (`CoverState::to_fix`), the Tags & names albums holding
its files that `Tidy::to_fix` would count (`to_fix_view`), the files `naming::plan` would
rename in those, and the Duplicates groups `to_review` would count that hold one of its files
(`to_review_among`). The answer (`AlbumCheck`) has one problem per line the page shows, with
the target its button opens: the Tags & names album id for tags and names, the album id for
duplicates, nothing for a cover. It reads each page's last scan and never starts one, so it
stays cheap: it waits for no scan that runs (Tags & names keeps its last finished scan
apart, `Tidy::last`), and its one real cost is one `naming::plan` of the whole library per
check, the work a File names visit does. A source not scanned yet (Tags & names before the first count, the copies not
looked for yet) is listed under `unchecked`, never as a problem. It runs only when asked and
is not gated, like the fixing pages' own lists. A song whose copies sit in two albums counts
in both, so the albums' sum can pass the Duplicates count; covers, tags and names add up
exactly. The lines use the pages' own words (`CoverState::words`, `Issue::words`, `tidy::files_to_rename`,
`duplicates::songs_with_copies`).

The library's own `LibraryStatus.covers` counts flags before the user's marks; the interface
does not show it.

## Station directory

Radios > Discover searches [radio-browser.info](https://www.radio-browser.info). The browser
only talks to Tonearm; the server does the rest (`radio/directory.rs`, `radio/resolve.rs`,
`web/radio_api.rs`).

- **Search.** `GET /api/radio/search?q=&tag=&country=&language=&limit=` calls radio-browser's
  `/json/stations/search` with `hidebroken=true`, `order=clickcount`, `reverse=true` and a
  `limit` of at most 50 (30 by default). Tag, country (ISO code, or name) and language are
  exact matches; with nothing typed it lists the most listened stations. Each station becomes
  a compact `RadioHit` (`tonearm-proto`): name, stream address (`url_resolved`), homepage,
  logo address (`favicon`), codec, bitrate, country, language, tags and the station id. A
  station without a name or without a stream address that passes the outbound guard is left
  out, as are homepage and logo addresses that fail it. The logo is not fetched for a result:
  it only becomes a `logo` of the favourite when the station is added, and from then on the
  logo proxy serves it.
- **Filters.** `GET /api/radio/filters` lists the top 150 genres, 250 countries and 150
  languages by station count (`/json/tags`, `/json/countries`, `/json/languages`). The chips
  of the interface use them; a long list gets a search field. The three lists are asked for
  together when Discover opens. A sheet shows *Loading…* until they arrive, then the list; a
  failed or empty answer, or none within 35 s, shows what went wrong with **Try again**.
- **Servers and failover.** radio-browser runs on several servers. The list comes from
  `https://all.api.radio-browser.info/json/servers` (the HTTPS twin of the
  `all.api.radio-browser.info` DNS records the project documents; Tonearm has no DNS client
  for SRV records), is kept for a day, and only names under `radio-browser.info` are accepted.
  If it cannot be fetched, three well-known mirrors stand in for ten minutes. Each request
  starts at a random server and moves on to the next (at most three attempts, 8 s each) when
  one fails, answers with an error or sends something that is not the expected JSON. When
  none answers, the API says so with a plain 502 and the page offers "Try again".
  `[radio] directory_url` (or `TONEARM_RADIO_DIRECTORY_URL`) points Tonearm at a mirror of
  your own instead; that one address may be on the local network.
- **Cache.** Search answers are kept in memory for 10 minutes (256 queries, keyed by the
  lowercased query, filters and limit), the filter lists and the server list for a day.
  Failures are never cached, nor are filter lists of which one is empty. An answer is read up to
  2 MiB, and repeats of one stream address are dropped.
- **Privacy.** What goes out is the search text and the chosen filters, in one HTTPS request
  per search, with the client name `Tonearm/<version> ( project address )` and nothing about
  the user. Nothing about what is played is ever sent: Tonearm does not report plays to
  radio-browser.
- **Pasted addresses.** When `q` looks like an address (`tonearm_proto::looks_like_url`), the
  server resolves it and answers with at most one station. It needs a paired device when the
  admin token is on, because it makes the server contact a host the user named. The whole lookup
  takes at most 30 s. Order: the
  address passes the SSRF guard (http/https only, no local network, user names refused);
  radio-browser's `/json/stations/byurl` is asked about it; otherwise the address is opened
  once through the guarded client (redirects re-checked at every hop, 10 s, only the first
  16 KB read). A stream (`audio/*`, Ogg, an HLS playlist, or any answer with `icy-*` headers)
  is described by what it announces (`icy-name`, `icy-genre`, `icy-br`, `icy-url`) and its
  content type. A playlist (`.m3u`, `.m3u8`, `.pls`, `.xspf`, recognised by type or content)
  gives its first streams, up to three, each opened the same way; a playlist inside a
  playlist, a web page or anything else is refused with a sentence the page shows. The
  directory is asked about the playlist's stream too. Two such lookups run at a time.
- **Adding.** The + on a result opens the confirmation sheet with everything that will be
  stored (name, stream, logo address, homepage, tags, country, language, codec, bitrate,
  description), editable; saving sends the usual `radio_add`, which the server validates
  again.

## Podcasts

The Podcasts tab searches your subscriptions first, then the [Podcast Index](https://podcastindex.org)
directory (`podcasts/`, `web/podcast_api.rs`, `tonearm-proto/src/podcasts.rs`; the page is its own
lazy chunk, `views/podcasts.rs`).

- **Key.** Podcast Index needs a free key and secret. They are stored as the secrets
  `podcast_index_key` and `podcast_index_secret` (`secrets.json`, 0600), can be provided as systemd
  credentials, are never logged and never sent to the browser: `GET /api/podcasts/keys` says only
  whether each is set. `POST /api/podcasts/keys` (paired devices) sets or clears them. Without a
  key the search still answers from your subscriptions and the page says where to add one.
- **Search.** `GET /api/podcasts/search?q=` returns `{key_set, subscriptions, web}`. Subscriptions
  match the title or author. The web part calls `search/byterm` with `max=30`, through the shared
  guarded fetcher (`net::Fetcher`: public addresses only, https only, a 2 MiB cap, one request a
  second to the host). Each request carries `X-Auth-Key`, `X-Auth-Date` and
  `Authorization: sha1(key + secret + date)`. The directory sees the search words, the key, your
  public address and the client name, nothing else. A feed is kept only with an https address, an
  id and a title, and not when the directory marks it dead or not a podcast; an image address that is
  not https is dropped. `&category=` and `&language=` narrow the web part. The directory's search takes
  neither, so the server asks for 200 results and keeps the first 30 that match; a language matches on
  the part before `-`, and one outside `DISCOVER_LANGUAGES` is a 422.
- **Subscriptions.** `POST /api/podcasts/subscribe` and `/unsubscribe` (paired devices) take
  `{feed_id}`. Subscribing asks the directory for that feed (`podcasts/byfeedid`) and keeps the
  answer in `podcasts.json` (at most 500 shows, written atomically). A file that cannot be read is
  never overwritten: the list stays read-only and says which file to fix.
- **Episodes.** `GET /api/podcasts/episodes?feed=` reads the show's feed (`podcasts/feed.rs`, through
  the shared fetcher, https only, 6 MiB cap, refreshed at most every 10 minutes unless
  `&refresh=1`, which is rate-limited to once in 20 seconds) and merges it into
  `podcast-episodes.json` (`episodes.rs`: at most 200 episodes per show, plus any downloaded or
  started; written atomically; a damaged file is never overwritten). The feed is read by a small strict
  XML reader: DOCTYPE and entity declarations are refused, nesting is capped at 32, 300 items, text
  clipped; only `title`, `guid`, `pubDate`, `itunes:duration` and the `enclosure` address and length
  are taken. Enclosure addresses stay on the server; the page sees an episode id (the first 8 bytes of
  the SHA-1 of the guid, hex).
- **Visiting a show.** The episodes, play and streaming routes also take a show without a subscription.
  The server finds its feed among the shows it listed since it started (at most 1000 in memory), else
  asks the directory (`podcasts/byfeedid`); the page never supplies an address. The episodes of a
  visited show stay in memory, for the 50 shows visited last, and only the ones listened to or
  downloaded are written to `podcast-episodes.json`, so exploring does not grow the file. Subscribing
  saves them all. A visited show has no download button: downloads need the subscription.
- **Downloads.** `POST /api/podcasts/download` (paired devices, 202) streams the enclosure through
  `Fetcher::download` (public addresses, https, up to 5 redirects, 1 GiB cap) into a hidden
  `.tonearm-<pid>-<id>.part` file next to its final place, one download at a time. The first bytes must
  look like audio (ID3, MPEG, MP4, Ogg, FLAC, WAV) or the file is refused. The file is set to mode 0640
  (the service umask is 0077, the player reads through the group), renamed to
  `Podcasts/<show>/<title>-<id8>.<ext>` (names are lowercase letters, digits and hyphens only), and
  `update` is sent to the player for that folder; the episode is marked downloaded when the update
  finishes. `POST /api/podcasts/remove-download` deletes the file. Progress is polled by the page
  (`GET .../episodes`); a failure shows as a note on the episode.
- **Apart from music.** `library::model::is_own` treats the top-level `Podcasts` folder like Tonearm's
  other own folders: it is left out of the library index (artists, albums, search, shuffle, Keep
  playing's picks), the cover and host probes. Keep playing adds nothing while a podcast is the
  current or a later queue entry (`Quiet::Podcast`).
- **Playing and resuming.** `POST /api/podcasts/play` clears the queue, adds the episode and the newer
  unplayed episodes of the show (oldest first; see Streaming), turns random, repeat and single off so the
  series plays in order and ends, plays, and seeks to the saved position
  minus 3 seconds when it is more than 5 seconds in and the episode is not played. A watcher reads the
  player's `status` and `currentsong` every 5 seconds; for a `Podcasts/` file it saves the position
  (when it moved by 10 seconds) and marks the episode played when it ends within 15 seconds of its
  length or the player moves on after that point. Position is stored by Tonearm, not in the player's
  stickers. The −30/−15/+15/+30 buttons in the player seek relative to the current time and show only
  for `Podcasts/` and streamed entries. Each save also stamps the episode's `listened_ms`, as does starting it.
- **Discover.** `GET /api/podcasts/discover?kind=&category=&language=` lists what the directory
  offers: `kind` is `trending` (`/podcasts/trending`) or `recent` (`/recent/feeds`, shown as New
  shows), `category` is one name from `GET /api/podcasts/discover/categories`
  (`/categories/list`, kept a day; commas are dropped before it is sent) and `language` is one of the
  twelve codes of `DISCOVER_LANGUAGES` (any other value is a 422). Answers are `{key_set, shows}`
  (30 at most, the same compact show as a search result, `subscribed` set from the subscriptions)
  and are kept in memory for 10 minutes per kind, category and language (64 lists). Without a
  key the answer is `key_set: false` and nothing goes out. What goes out is the kind and the two
  filters, signed like a search. The page's third switch, **Discover**, draws a search bar, the lists, a chip for
  each kind and a category and a language menu; subscribing from it opens the show. Each menu opens a
  sheet with the list Radios uses (`views/choice_list.rs`) and carries the chosen name. The words, the
  choices, the list and the scroll position live in `Kept`, above the views, so they are still there
  after a show or another view. Without a key it
  shows the steps to get one (the directory's sign-up address and the Settings page), as does the
  Shows view; with a key and no subscription the Shows view offers **Discover shows**.
- **Streaming.** An episode that is not downloaded plays from the feed's address without being
  saved. The player never receives that address: the queue entry is
  `http://127.0.0.1:<port>/podcast-audio/<feed>/<id>?k=<key>` (the listening port, loopback form,
  from `podcasts::stream::base_for`; a server bound to another specific address has no streaming). The key comes from the system's randomness; without it no key exists and nothing is streamed. An MPD reached over `TONEARM_MPD_TCP` on another machine cannot use a loopback address, so streaming does not work there.
  `GET /podcast-audio/{feed}/{id}` answers only a caller whose peer address is loopback, that carries
  no `X-Forwarded-For`, `Forwarded` or `X-Real-IP` header and whose `k` equals the random key made at
  start (compared in constant time); anything else is a 403 with no body. It opens the stored
  enclosure through `Fetcher::open`, which resolves every name, refuses non-public addresses at every
  hop (at most 5 redirects, https only) and passes at most one plain `bytes=N-M` range, and relays the
  body with `200` or `206`, `Accept-Ranges`, `Content-Length` and `Content-Range`, so the player can
  seek when the host honours ranges (otherwise a resume starts from the beginning and a failed seek
  is ignored). The page sees the episode's title and show (set as tags on the queue entry with
  `addtagid`) and the stream address of this machine, never the enclosure address. Position, played
  mark, `listened_ms`, the skip buttons and Keep playing's silence (`Quiet::Podcast`) work as for a
  downloaded file: `podcasts::stream_ref` tells the watcher which episode a queue entry is, and an
  unknown length comes from the feed's duration. The queue gets the episode and up to 5 newer
  unplayed ones (downloaded ones as files, the rest as streams).
- **Browsing.** `GET /api/podcasts/browse` takes `group` (`continue`, `new`, `topic`, `length`, `host`,
  `because`) and the filters `category`, `language`, `length` (`any`, `short`, `medium`, `long`),
  `recent` (`any`, `week`, `month`, `year`), `hide_explicit`, `downloaded` and `unplayed` (`1` to turn on).
  It works on the saved episodes of every subscription, newest first (at most 3000), each with its show's
  name, author, language, categories and explicit flag and the same episode view as the show page, and
  answers `{groups, categories, languages, total}`; it makes no outside request. The rules are pure
  functions in `tonearm-proto/src/podcast_browse.rs`, run by the server so the page carries none of them;
  the **Episodes** switch of the tab only asks and draws. Filters: category, language (the part before `-`), length (under 15
  minutes, 15 to 45, over 45; an unknown length matches none of them), last published (week, month,
  year), hide explicit, downloaded, unplayed. Groupings: Continue listening (started, not played,
  latest listened first), New since you last listened (unplayed, published after that show's latest
  `listened_ms`), By topic (first category), By length, By network or host (author, else show name),
  Because you listen to … (unplayed episodes of other shows sharing a category with the show listened
  to last).
- **Test seam.** `[podcasts] directory_url` (`TONEARM_PODCASTS_DIRECTORY_URL`) points the client at
  a mirror or a fake directory the administrator chose; it skips the public-address rule and follows
  no redirects, like the radio directory mirror.

### Radio HTTP routes

Search and filters query the radio-browser directory; a pasted address in the search is resolved to a station through the SSRF guard. Import is two steps: upload returns a preview and saves nothing, commit saves the ticked stations. Both import routes are admin actions when the token is on, since they accept an upload and write state. The upload is the raw file as the body, with its name in `?name=`.

Import reads myMPD's `webradio_favorites.mpack` and `.m3u`, `.m3u8` and `.pls` playlists (`radio/import.rs`), up to 2 MiB and 1,000 entries; the format comes from the extension, else the content. The parsers never fetch, and every entry passes the same check as a hand-added station. They run off the async workers, since the upload is untrusted.

- myMPD 26 writes one MessagePack array of maps: `Name`, `Image`, `Homepage`, `Country`, `Region`, `Description`, `Genres[]`, `Languages[]` and `Streams[]` of `{Uri, Codec, Bitrate}`. A singular `Genre` or `Language`, a bare string as a stream and a single map are accepted too. The first stream describes the station, and `Region` is appended to the country. Nesting is limited to 8 levels (a favourites file has 4), checked before decoding because the decoder recurses per level.
- In a playlist, `#EXTINF` gives the title (after the first comma outside quotes) and the `tvg-logo`, `#PLAYLIST:` the playlist's name; `.pls` keys are case-insensitive. Entries with one title are the mirrors of one station (SomaFM lists five), different titles are different stations, and untitled entries are one station named after the file.

### Radio favourites file

`radios.json` in the state directory. Ids are never reused (`next_id` is saved). The list holds at most 500 stations, which keeps the snapshot sent to every client small. Writes go to a temp file, are synced and renamed. The file has a schema `version`; an unreadable or newer file is never overwritten: the store comes up empty and blocked and every change fails with the reason. The file is re-read when it changed on disk (`tonearm import-mympd` writes it while the service runs), and always before a change, under the lock described in [Configuration and state](#configuration-and-state).

## Requests (Lidarr)

`lidarr/` asks [Lidarr](https://lidarr.audio/) (API v1, Lidarr 3.x) for music
that is not in the library and follows each request to the import. `web/lidarr_api.rs` is its
HTTP face (`/api/lidarr…`; admin-gated except the `GET /api/lidarr` state); the
WebSocket pushes `ServerMsg::Lidarr` (`LidarrState`: configured, key set, the last problem, the
followed requests) on every change. Auto-importing is Lidarr's job (Completed Download
Handling on): Tonearm builds no manual-import gate and no upgrades yet, only what a later
version can extend.

- **Settings.** `lidarr.url`, `lidarr.root_folder`, `lidarr.quality_profile` and
  `lidarr.metadata_profile` are ordinary settings (one `SetSetting`, validated by
  `tonearm-proto`, applied at once). The API key is a write-only secret (`lidarr_api_key` in
  `secrets.json`, or a systemd credential): `POST /api/lidarr/key` stores it, nothing ever
  returns it, only `key_set` is public. An empty root folder or profile means the first one
  Lidarr lists (`GET /api/lidarr/options`); a chosen one that Lidarr no longer has also falls
  back to the first.
- **Outbound client** (`lidarr/client.rs`; `lidarr/api.rs` is the keyed request it shares with
  the slskd client, on `net::http`). Only the saved address is
  contacted: `http` or `https`, an optional URL base, no credentials, query or fragment. The
  host may be on the local network or this machine (Lidarr usually is), but a link-local,
  multicast or unspecified address is refused, and a name is refused when any of its
  addresses is. Redirects are never followed (so the key cannot leave for another host), the
  key travels only in the `X-Api-Key` header, connecting has a 5 s limit, each call a 15 s limit
  once connected (45 s for `/search`, `/album/lookup` and `/artist/lookup`, where Lidarr asks
  MusicBrainz; a new term measured 30 s on a real Lidarr), and an answer is capped at 16 MB.
  The web server's 15 s request limit would cut those short, so `/api/lidarr/*` reads its body
  within the 15 s and then has 100 s to answer (`LIDARR_REQUEST_TIMEOUT`, two long calls and
  a margin). The search box says *Still searching: Lidarr is asking MusicBrainz...* after 4 s,
  and a 408 is worded as **slow**, never shown raw. Failures are classified in `client.rs` and travel as a typed
  `Problem` (`tonearm-proto`): **unreachable** (connection refused or timed out, no route, the
  name does not resolve; carries the saved address), **slow** (connected, but no answer
  within the call's limit), **unauthorized** (`401`/`403`), **not
  Lidarr** (the answer is not Lidarr's JSON) or another worded message. `Test connection`,
  the state's `problem` and the `502` bodies of `/api/lidarr/…` carry it, and the UI words it
  (`Problem::words`): "Tonearm can't reach Lidarr at <address>", with the firewall and port
  hint. The key is not logged and no error text contains it.
- **Reading Lidarr** (`lidarr/model.rs`). serde structs for the few documents used (system
  status, root folders, profiles, search, artists, albums with their statistics, the queue,
  track files, error bodies): unknown fields are ignored, `null` counts as absent, a document
  of the wrong shape is an error. The fuzz target `lidarr_json` runs them all on arbitrary
  bytes. Paths from Lidarr may use `\` (Lidarr on Windows).
- **Search.** `GET /api/lidarr/search?q=` is Lidarr's `/api/v1/search`: artists and albums
  with the MusicBrainz ids. Each album says whether it is new, known to Lidarr, requested
  through Tonearm, or in the library (`trackFileCount` equals `totalTrackCount`).
- **Projects and labels** (`lidarr/explore.rs`, read through `lidarr/mb.rs`). `GET
  /api/lidarr/projects/{artist mbid}`: the artist's MusicBrainz links that are other names or
  groups (*is person* both ways, *member of band* and *collaboration* forward), 12 at most;
  the UI asks for the first three artist hits, after the hits show. `GET
  /api/lidarr/labels?q=`: one MusicBrainz label search whose Lucene query ORs `label:` and
  `alias:` for the words typed and, for a single word of 4 to 24 characters, every split of it
  in two (so *otherpeople* also asks for *other people*); hits are kept when their name or an
  alias equals the search once case, spaces and punctuation are dropped, contains it, or
  scores 90 or more, 5 at most. A search is answered from memory for an hour (by its words
  with case, spaces and punctuation dropped, 200 searches kept); when MusicBrainz does not
  answer, the last answer for the same words is used however old, and with none the route
  answers 502 and the page says *Labels unavailable right now, try again*. `GET /api/lidarr/label/{label mbid}`: the label's releases
  (`release?label=…&inc=artist-credits+labels+release-groups`, up to three browses of 100)
  counted per credited artist, Various Artists and bracketed placeholders left out, 60
  listed, with the artist and release counts. `GET /api/lidarr/label/{label mbid}/releases?page=`:
  from the same browses, the release groups whose primary type is Album or EP, by their
  first credited ordinary artist, newest first (by first release date), 300 at most, 25 a
  page; each says *in library* (Lidarr holds every track, or the library has that artist and
  title), *requested* (monitored in Lidarr or asked through Tonearm), *in Lidarr* or *new*,
  and has a cover when Lidarr gives one. **Request** is the ordinary `POST
  /api/lidarr/request` with the release group and artist ids. A label hit carries its
  artist and release counts when the label is in the cache; the interface reads the first
  two hits that lack them. The related walk reads one browse per label, a label page three;
  a label cached with fewer browses than asked for is read again. Each artist says whether
  it is in the library (by folded name) or in Lidarr (by MusicBrainz id). A bad id is 422;
  MusicBrainz not answering is 502 with its own words. `[library] musicbrainz_url` (or
  `TONEARM_MUSICBRAINZ_URL`) points all of Requests' MusicBrainz reads at a mirror, which
  may be on the local network; the end-to-end tests point it at their fake Lidarr.
- **Requesting an album.** The artist is added when Lidarr lacks it, with
  `addOptions.monitor = none`, no search, and the chosen root folder and profiles: nothing is
  downloaded for it. The album is then monitored (`PUT /album/monitor`), the artist is made
  monitored if it is not (an unmonitored artist is skipped by Lidarr's own searches for
  later releases; its other albums stay unmonitored) and an `AlbumSearch` command is sent.
  Lidarr fills in a new artist's albums a little later, so the request is recorded first and
  one task finishes it as soon as the album is listed.
- **Releases the metadata profile skips.** A metadata profile (such as Standard, which has no
  Single type) makes Lidarr leave some release types unlisted, so the album never appears.
  When it is still unlisted after two poll intervals (10 s), Tonearm looks it up
  (`GET /album/lookup?term=lidarr:<mbid>`) and posts that resource to `POST /album` with
  `monitored: true`, `addOptions.searchForNewAlbum: true` and an `artist` carrying the chosen
  root folder and quality and metadata profiles (Lidarr's validators require
  `foreignAlbumId`, the artist's `foreignArtistId`, both profile ids and a root folder or
  path). Lidarr marks such an album as manually added (`AddType.Manual`), and its album
  refresh only removes unlisted albums that were not added manually and have no files, so
  the album is not removed by a later refresh of the artist. If Lidarr refuses the add, or
  still lists nothing after ten minutes, the request ends as failed with a note naming the
  metadata profile. Read from Lidarr's `develop` sources, not yet confirmed on a live
  instance for the refresh behaviour.
- **Requesting some albums of an artist.** Lidarr lists an artist's releases only when it
  holds the artist, so choosing albums for an unknown artist first asks the user to
  **Load releases**, which adds the artist as above. The chosen albums are then requested
  like single albums; **Also get future releases** sets the artist monitored with
  `monitorNewItems = all`.
- **Following.** `lidarr-requests.json` in the state directory (0600) remembers which albums
  were requested and what was done. One task reads, for the followed albums, their
  statistics (`/album?albumIds=…`) and the download queue (`/queue`), and derives the stage:
  requested, downloading (with progress from `size` and `sizeleft`), importing (download
  finished, import pending) or imported (every track has a file); a failed download or an
  import Lidarr blocked is **failed** with Lidarr's words, and **Search again** repeats the
  `AlbumSearch`. It polls every 5 s only while something is downloading or being set up, every
  30 s while a request just waits for Lidarr to find a release (for three days, then every
  6 h), and not at all when nothing is in flight. A queue warning on a download still running
  (stalled) keeps it downloading. A request, a settings change or a library change wakes it.
  An album found unmonitored counts as the user's doing only 30 s after its setup. The list
  holds 200 requests (the oldest finished go first); finished and removed ones are remembered
  for 30 days.
- **Import and rescan.** The first time an album is seen imported, Tonearm asks Lidarr for
  its track files, cuts the chosen **Lidarr root folder** (else the first) off the front of the
  first path and so gets the album's folder under Tonearm's music root (`lidarr_root →
  music_root`: `/music/A/B/01.flac` is `A/B` under `/srv/music`; `map_to_library`), then
  triggers one library rescan (`Handle::rescan`). The root folder, not its path, is what ties
  the two sides, so Lidarr and Tonearm may name the share differently; `GET
  /api/lidarr/options` returns `music_root` so Settings can say "Lidarr's /music is Tonearm's
  /srv/music.". The request shows "In your library" once the index lists an album in that
  folder. A path outside the chosen root folder skips the folder match (the rescan still
  happens).

### Find the rest of an album

`lidarr/complete.rs`, `GET /api/lidarr/complete/{album}` (a library album id), and the page
`views/complete.rs` (route `#/music/requests/complete/{album}`, Requests chunk). The album page
only links to it: it shows **Find the rest** when Lidarr is configured and the loaded track list
has a gap in a disc's track numbers, or one track numbered above 1 or titled other than the
album (`views/music.rs`, `partial`). Nothing runs
until the page is opened, and then one lookup, at most two MusicBrainz calls (`Budget`):

1. The album has a valid `MUSICBRAINZ_ALBUMID`: `release/{id}?inc=recordings+release-groups`
   gives the release group and the track list; `GET /album/lookup?term=lidarr:{group}` must
   know the group. Matched by the release id.
2. Otherwise one Lidarr `/search` for "artist album". Exactly one release group whose artist
   and title equal the library's (`mb::compact`: letters and digits, case and accents folded)
   is required, then `release?release-group={id}&inc=recordings` (25 releases at most) and
   `pick_release`: the editions holding every library track title; official first, then the
   track count most of them share, then the shortest. Any other outcome is `Unsure`, with the
   reason and the search text for Requests.

A release track is had when its recording id equals a file's `MUSICBRAINZ_TRACKID` or its
title equals a file's title. All had: `Whole`; otherwise `Found`, with the `AlbumHit` that the
page requests through the usual `POST /api/lidarr/request`, with `completes: <album id>`.

The request then remembers the album's files (`Entry.completes`, at most 200 paths). After the
import and the rescan the follower keeps polling fast until the new album's folder
(`library_dir`) is in the index (10 minutes at most), then `earlier_copies` (on `spawn_blocking`: it reads file sizes) picks the files
outside that folder whose title is a track of the new album and compares each with the arrived
copy through `duplicates::rank::choose` (lossless, sample rate, bit depth, bit rate from the
file size; the arrived copy wins a tie). `Duplicates::set_aside_replaced` moves each losing
copy, old or new, into the [trash](#trash) and lists it under Set
aside (put back as any other; unlike `set_aside` the audio need not be the same). The move
checks the real folders of both paths (`files::rename`), so a folder link that leads out of
the music folder is refused. Tests: `tests/lidarr.rs` runs the whole path against the mock
Lidarr (old copy set aside, new lossy copy set aside and the album unmonitored, no folder from Lidarr, album never shows, music folder
read-only); The ten-minute wait is shortened there through `WebConfig::lidarr_arrival_wait`. Files Lidarr
took into the album's own folder are left alone. If an earlier Tonearm request's album lived in
that folder, Lidarr stops monitoring it (`PUT /album/monitor`), so it is not downloaded again.
When an earlier copy is kept and the new one set aside, Lidarr stops monitoring the requested
album too (`Inner::monitor`, shared with `lidarr/monitoring.rs`), so it does not fetch the
missing track again.
What was done becomes the request's note once imported. The Lidarr follower holds the
`Duplicates` handle, so `web/server.rs` starts Duplicates first.

#### What Lidarr stops monitoring

`lidarr/monitoring.rs` turns monitoring off for an album whose files left the library, so
Lidarr does not download it again, and on again when they are restored.

- **When.** Remove album (unless the box is unticked), and Duplicates once every file Lidarr
  lists for the album is in the trash. Nothing changes while one of Lidarr's files is still on
  the disk, and for Remove while another copy or edition stays in the library (same artist and
  title, or a release id of the same Lidarr album). An album that was not monitored is never
  recorded, so Restore leaves it off.
- **Which album.** The Lidarr id of the request that brought the folder; else the album whose
  files Lidarr lists at those paths (`GET /trackfile?artistId=`); else, for Remove, the album
  with a `releases[].foreignReleaseId` equal to the MusicBrainz release id in the tags. Never
  the name. With none or several, nothing is changed; the sheet says so when Lidarr monitors an
  album of that name.
- **State.** `lidarr-monitoring.json` holds `gone` (paths that left and still have to be
  matched) and `stops` (album, paths, `stopping`, `stopped` or `starting`). It is written before
  the files move and before Lidarr is told. One lock serialises everything sent. Remove and
  Restore wait 5 s at most; a loop keeps trying, every one to five minutes, also after a
  restart or an emptied trash. A waiting entry shows "Lidarr not told yet, trying again".
- **What cancels a stop.** Restoring all of its files, files back at those paths, or a newer
  request for the album: monitoring is then turned on, since an earlier try may have reached
  Lidarr without its answer coming back. A 404 for the album drops the record.
- **Requests.** The album's requests older than the removal move to Removed. A download already
  running in Lidarr is not cancelled.
- **An unmounted music folder** looks like removed files, so nothing is decided when no file is
  found and the trash folder is missing too.
- If Lidarr rescans its folders before it could be told, it no longer lists the files; a set of
  duplicates then matches nothing and stays monitored.

- **Free space** (`lidarr/room.rs`). Before a request is set up, and before a search again, a
  grab or a link, the music folder's disk (`space::disk`) must hold the reserve of `space.rs`.
  Under it, requests are accepted and kept but not sent to Lidarr, the other actions are
  refused with the reason, and `LidarrState.paused` carries the words the page shows. The disk is
  looked at again every 30 s. A pause ends only once the reserve and half as much again are free
  (`Disk::is_roomy`: 3 GB, or 7.5 % of a small disk), so requests do not start and stop around the
  limit. The time they waited, and the time before a restart, do not count towards giving up on
  an album Lidarr has not listed yet. A direct link also needs the reserve on the import folder's
  disk. Lidarr's own searches for albums it already monitors are not stopped.
- **One after another after a full disk** (`lidarr/turn.rs`). A request that waited for space gets
  `turn_ms` in `lidarr-requests.json`, so the line survives a restart. While one of them has not
  started, only the first (`turn_ms`, then the time asked) is set up; new requests and retries
  join the end with the note `WAITS_FOR_TURN`. The turn passes when the first is imported, failed
  or removed, after 10 min without a source, or after 30 min without download progress
  (`TurnLimits`; only a step further than before counts, and a pause does not). One that Lidarr
  answers with an error for 10 min goes to the end. The disk is looked at before each start. No
  automatic search again is sent while the line lasts, and rows promise none. When nobody waits
  the line is over, and requests start at once again. Lidarr picks the release, so its size is
  not known beforehand: one large album can still go under the reserve.
- **The list is saved first.** A request, a retry or a removal that cannot be written to
  `lidarr-requests.json` is answered as a failure and changes nothing (`Store::edit`). What
  Lidarr has already done is kept in memory and only logged.

### Stuck requests

`lidarr/unstick.rs`. The types are `tonearm_proto::unstick`, read over HTTP by the Requests
screen only, so they stay out of the first load; the WebSocket state only carries `rev`, which
moves when `GET /api/lidarr/why` would answer differently.

- **Why.** Per request: the releases of Lidarr's interactive search (`GET
  /release?albumId=`, rejections counted by kind), the queue record's reason (`errorMessage`,
  `statusMessages`, `status`), and slskd's transfers and searches when set up. The interactive search is
  slow and asks every indexer, so it runs one at a time, after a search command ends, and again
  only after six hours or on demand. It is kept in memory.
- **Searching again by itself** (`lidarr/again.rs`): a request that is set up, still
  `Requested`, without a Soulseek fetch or an error, gets an `AlbumSearch` a day after its last
  one during the week after its setup and a week after it from then on (the later of Tonearm's own and
  Lidarr's `lastSearchTime`), plus up to a twelfth of that, fixed per album, so requests made
  together spread out. At most one goes every five minutes, and none while the disk is nearly
  full. `searched_ms` in the request store keeps the time across restarts, and the five minutes
  count from the newest one, so a restart does not shorten them.
- **Search again** (`POST /api/lidarr/retry`) repeats the `AlbumSearch` and follows the command
  (`GET /command/{id}`).
- **Releases and grab.** `GET /api/lidarr/releases/{id}`; `POST /api/lidarr/grab` accepts only
  a release listed there (`POST /release`), asking again when Lidarr's 30-minute cache is
  gone. **Blocklist** is `DELETE /queue/{id}?removeFromClient=true&blocklist=true`.
- **Links** (`POST /api/lidarr/link`):
  - magnet or `.torrent`: `POST /release/push` with a title built from the request, so Lidarr
    matches and judges it; Lidarr does the downloading;
  - Soulseek folder: slskd lists and downloads it; the follower then sends
    `DownloadedAlbumsScan` for `slskd.downloads_folder/<folder name>`;
  - file or zip address: `Fetcher::download` (public `https` addresses only, on every redirect,
    3 GB) into `[lidarr] import_dir`, unpacked by `lidarr/unzip.rs` (audio and pictures only,
    flat, no paths from the archive, size limits; Zip64 and encrypted archives are refused, and
    two discs with the same track names are told apart by their folder), then the same command.
    The folder is a config option, not a setting, so the interface cannot choose where the
    server writes. What is written there is opened to the group, so Lidarr can move it. An
    album still missing 10 minutes after its folder was handed over was not imported.
    The download is `.tonearm-<pid>-<album id>.part` and is unpacked in
    `.tonearm-<pid>-<album id>.unpacked`, synced, then renamed, so Lidarr only sees whole
    folders. Both are removed after a failure, and at start when an earlier run left them.
- **slskd** (`lidarr/slskd.rs`): only the saved address, the key only as `X-API-Key`, no
  redirects. The key is the secret `slskd_api_key`; asking whether a user is offline needs a
  read-write one. Older slskd answers a folder request with one directory instead of a list.
  Transfers are read at most every 10 s, the list of searches every 30 s: it holds every
  search slskd keeps, without the responses.
  - A search belongs to a request when it asks for every word of the title and for no word outside
    the title and the artist. Soularr sends either the title alone or artist and title, and slskd
    moves words that start with `-` to the end, so order does not count.
  - Only a request still `Requested` tells its search. A transfer comes first, unless it has ended
    and the newest search started after it was asked for: slskd keeps ended transfers, and an old
    failure would hide what was found since. Of several transfers a running one comes first, then a
    queued one, then the newest that ended.
  - The two reads fail apart: when only the searches cannot be read, a transfer is still told.
  - Soularr deletes its searches by default (`delete_searches`), and slskd drops old ones
    (`retention.search`). No search is therefore worded as none seen, never as not found.

### Discover (Requests)

`lidarr/discover.rs`, above "In progress" on the Requests page while nothing is searched.
`GET /api/lidarr/discover[?refresh=1]` answers with the three parts.

- **New from your artists.** Lidarr's `GET /artist` and `GET /calendar?start=&end=&unmonitored=true&includeArtist=true` (a year back to a year ahead, all artists; Lidarr's `/album` would list every album and is too big)
  are kept in memory for 6 hours (or until `?refresh=1`, or until the add job ends); these two
  answers may be up to 48 MiB. On every
  call the list is worked out from them, the library index and the followed requests: albums
  by a Lidarr artist whose folded name is a library album artist, released in the last 365
  days or still ahead, of type Album, EP or Single, with files for fewer than all tracks,
  not monitored in Lidarr, not followed by Tonearm and not in the library (folded artist and
  title; the library index carries no MusicBrainz release group). At most 60, newest first.
  Requesting one is the ordinary `POST /api/lidarr/request`.
- **Adding library artists.** `POST /api/lidarr/discover/add-artists` starts one background
  job (a second start is refused while it runs) over the library's album artists that Lidarr
  lacks ("Various Artists" and artists with only compilations are skipped). For each, one at
  a time with a 300 ms pause, `GET /artist/lookup?term=<name>`; only a result whose
  `artistName` equals the name case-insensitively is taken (else the name is reported as not
  matched), and it is posted to `POST /artist` with the settings' root folder and profiles,
  `monitored: false`, `monitorNewItems: "none"` and `addOptions {monitor: "none",
  searchForMissingAlbums: false}`: Lidarr downloads nothing. The progress (done, added,
  already there, not matched names) is in the `job` of the Discover answer, which the page
  polls every 2 s while it runs. A Lidarr that stops answering ends the job with its words.
- **You might like.** Two sources, each with its setting (Settings > Requests), both `on` by
  default; the page shows one list of the top 12 that are in neither the library nor Lidarr,
  each with its reasons. Seeds are up to 20 library artists that Lidarr also holds (largest
  first), by Lidarr's `foreignArtistId`; nothing but MusicBrainz artist ids leaves the
  machine. Each source runs in the background and its result is kept 24 hours, so the first
  answer after a start is empty or partial.
- **Related artists** (`discover.related`, `lidarr/related.rs`): an artist web walked on
  MusicBrainz, `GET https://musicbrainz.org/ws/2/artist/<mbid>?inc=artist-rels&fmt=json` per
  artist, through the fetcher the cover finder and the artist photos use (`WebConfig::fetcher`,
  one shared instance), so MusicBrainz's one request a second holds across all of them; a 503 or 429 is tried
  once more after 3 s, three failures in a row end the walk, and a walk makes at most 260
  requests (about four and a half minutes the first time; what is cached costs nothing).
  From each seed: its members (*Member of X*), then up to 8 members' other bands (*Shares a
  member with X (member)*); for a person, their bands (*X is a member*) and aliases (*Alias of
  X*); sub-groups (*Offshoot of X*, *X came out of it*), collaborations and supporting
  musicians. Other relationship types (rename, marriage, teacher...) are ignored.
  Label-mates: the labels of the seed's releases (`release?artist=…&inc=labels`, one page of
  100), the two it has the most releases on (two at least), each read as for the label page but from one browse
  unless MusicBrainz lists more than 1000 releases for it (a major says little), and up to 12
  of their artists, most releases first (*On L with X*). A candidate scores, per seed linked
  to it, its strongest path's weight (1; 0.5 for a member, a supporting musician or a
  label-mate, so one band's line-up or one label's roster does not fill the list), plus a
  twentieth of every path's weight, plus 0.5 for each further kind of path (a link and a
  label); the reasons kept show each kind first. Then the links of the first 40 candidates
  are read (cached) and a group with more than 25 members and collaborators is left out
  (a charity single, "1,000 UK Artists"). What is read from MusicBrainz (an artist's
  links and labels, a label's artists and releases) is kept 30 days in `musicbrainz-cache.json` (3000
  entries of each kind at most, oldest dropped), the ranked top 200 for a day in
  `musicbrainz-related.json`, which records the walk's version: a ranking made by an older
  version is redone at the next visit instead of being served for the rest of its day.
  Producers and engineers in common are not walked: they are linked to recordings and
  releases, not artists, which would take many more requests.
- **Similar artists** (`discover.similar`): for each seed, one `GET
  https://labs.api.listenbrainz.org/similar-artists/json?artist_mbids=<mbid>&algorithm=…`
  (the 1825-day session-based algorithm), at most one request per second, through the
  guarded fetcher restricted to that host over https (a size cap of 512 KB, 20 s). Scores are
  added up per artist; the top 60 are kept 24 hours in `listenbrainz-similar.json` in the
  state directory. Two failures in a row stop the run (logged, nothing is shown, no error
  banner). In the merged list a similar artist scores up to one point (its score against the
  best one's) and says *Similar to X, Y*; an artist found by both sources adds both scores,
  0.5 more, and both reasons.
- **Album covers.** `GET /api/lidarr/cover/{release-group id}` looks up the address Lidarr
  gives the album (`images`, `coverType: cover`, `remoteUrl`; an `http` address is upgraded to
  `https`) and fetches it through a fetcher restricted to `coverartarchive.org`,
  `archive.org` (and its sub-domains, where the Cover Art Archive redirects), `assets.fanart.tv`,
  `imagecache.lidarr.audio` and `images.lidarr.audio`, checked on every redirect, https only, at most 2 MB, PNG,
  JPEG or WebP by content. It is kept in `lidarr-covers/` in the state directory (the folder
  is trimmed to 40 MB, oldest first; each write has its own temporary file, so covers fetched at
  the same time never swap) and served, to a paired device only (the admin cookie goes with an
  `<img>` request), with a long private cache header; a failure is remembered for 15 minutes. The interface shows a 40 px picture only for rows whose album
  has one, and only once it has loaded.

## Artist images

**What Apple Music does.** An artist's picture there is supplied by the artist's side, not
derived from the listener's files: the artist or label uploads a square image of at least
2400 x 2400 px through Apple Music for Artists (or the label delivers it), and Apple reviews it
before it shows ([upload](https://artists.apple.com/support/75-add-an-artist-image),
[guidelines](https://artists.apple.com/support/88-artist-image-guidelines)). One picture serves
every country. Where no such image exists, as for artists that are only in your own library,
the app shows album artwork instead (observed behaviour, not documented by Apple).

**What Tonearm does.** Every artist gets a picture: a real photo when a confident one is
found, otherwise one of the artist's own album covers.

- **Fallback (no network):** computed when the browser copy of the index is built: the artist's
  newest album (by year; no year counts as oldest) that has a picture, ties by most tracks, then
  by lower id. `IndexArtist.fallback` names the album and the interface uses that album's cover
  URL.
- **Photo (`library/photos.rs`):** a low-priority pass after the index is built, and for new
  artists after a rescan. One artist at a time, at most one request a second per host. When
  Lidarr is set up and holds the artist (by MusicBrainz id, else by normalised name: folded,
  `&` as "and", punctuation and a leading "The" dropped), its poster
  (`/api/v1/mediacover/artist/{id}/poster.jpg`; the artist list is cached ten minutes) comes
  first; Lidarr being down is no decision. When Lidarr holds several artists of that name and
  no MusicBrainz id settles it, up to four namesakes are kept as *choices* (thumbnails labelled
  with Lidarr's disambiguation) for the user. Then, with a fanart.tv key set for covers and a
  MusicBrainz artist id in the tags (`MUSICBRAINZ_ALBUMARTISTID`, else `MUSICBRAINZ_ARTISTID`
  of a single-artist album): fanart.tv's artist thumbnails. Deezer is not asked (its terms do
  not allow keeping copies); photos and choices kept from it by an earlier build are dropped at
  start, their thumbnails deleted, and those artists looked up again. "Various Artists" and
  unknown artists are not looked up.
- **Pacing:** covers and photos share one `net::Fetcher`, whose per-host pacing (one request
  a second) therefore holds across a covers search and the photo pass. An error counts as "not
  found" only when the source answered 404 (`net::status_in`); a 503 or 429 is retried once
  after a pause.
- **Storage:** the picture is fetched through `net::Fetcher` (size cap, timeout, no redirects to
  private space, content sniffing), dropped when under 200 px (too blurry for the large
  circle), decoded with the cover pipeline's limits (50 megapixels,
  EXIF orientation), centre-cropped square and written as 96 and 360 px JPEGs next to the album
  thumbnails (`<state>/thumbs`), named by a hash of the source. Decisions, hits and misses, are in
  `<state>/thumbs/artist-photos.json`. When the decisions change (new photos, a namesake
  picked, the album cover chosen), the thumbnails of versions that no artist photo, namesake
  choice or album cover still uses are deleted. A miss is retried after 30 days, a hit never unless its
  files vanish or the name changes. Nothing is written to the music share. A network failure is
  not a decision: it is retried by the next pass, and a pass stops after five failures in a row.
- **Serving:** `IndexArtist.photo` is the version, served from
  `/api/artist/{id}/{size}/{v}` (same origin, immutable, 404 unless `v` is current). New photos
  reach the browser copy in batches (every minute, or at once for a user's request), so devices
  do not refetch the index for every photo.
- **Choices:** on the artist page, "Use album cover instead" (stored, never overwritten) and
  "Find photo again" (a lookup that ignores the miss cache) send `LibraryArtistImage`; picking a
  namesake sends `ArtistImage::Pick` with its version. `GET /api/artists/pictures` lists the
  artists without a photo for Covers › Artists (namesakes to choose first, then not found and
  album chosen), with how many have a photo and how many are still to look up.
- **Privacy:** the server asks the user's own Lidarr (when set up) and, with a key, fanart.tv
  (by MusicBrainz artist id); browsers never contact them.
  The Settings switch "Artist photos from the internet" (`library.artist_photos`, default on)
  says what is sent, and so does Covers › Artists, which can switch it back on; covers are
  looked up only when the user asks. The switch off, or
  `[library] cover_sources = false`, turns the online part off: no request is made, no photo is shown or served (cached files are
  kept), and artists show their album covers.

## Activity log

`engine/activity.rs`, shown in Settings > Activity log. The player actor owns it: a feature
sends a `NewEntry` through `engine::Handle::log` (severity, source, a stable code, one line of
text, an optional detail and two optional lists, what it is about and what failed) and the
entry reaches every client in the next patch. Each list (the files of a job) keeps 100 lines
and counts the rest in a number beside it; the page shows them folded under the entry.

- **Written by** the player (MPD connection, playback and queue errors), automations (each run
  and skip), the cover finder (bulk searches and writes), Requests (searches, grabs,
  blocklists, links), a rename in Tags & names (start, end, up to 20 failures) and Duplicates
  (one entry per flag, unflag, Fix or set-aside, with its files and,
  apart, its failures).
- The last 1,000 entries are kept in `<state>/activity.json` (0600). The same entry again
  raises a count instead of adding a row, and long texts are cut: they can carry file names
  and words from other programs. The limit is 400 characters; an unreadable log starts empty.

## Back arrow

The arrow on a page names its parent (an album's is its artist, an artist's is the artists). It
goes through browser history only when the entry before the current one is that parent, so
Back never lands on a page that merely sits earlier in the history (the player, an album seen
through a link). Otherwise it opens the parent as a new entry. The page cannot tell a forward link
from a Back from `hashchange` alone, so each history entry carries its index in `history.state`
(`trail.rs`): an entry without one is new, one with an index is a traversal. After a reload the
indexes survive but the trail does not, and the arrow then opens the parent directly, as on a
deep link. An entry left by an earlier load in the same tab can carry the same index as a
current one; it matters only when a jump through the browser's history menu lands on it with
the same page, and the arrow can then step back to the wrong page.

## Scroll place

`.shell` scrolls every page, so the browser restores nothing. On each `hashchange`, before the
page is replaced, `app.rs` stores the place of the page being left with its history entry
(`trail.rs`): the scroll offset, and the first link on screen under `.msticky` with its distance
from the top. Arriving on an entry that has a place restores it (`place.rs`); a new entry has none,
so a tab or a link opens at the top.

Lists fill after the page is drawn, so for 5 s a restore is applied again each time `#main`
changes height (a `ResizeObserver`); nothing runs while the page sits still. The link wins over the offset, so rows added or removed above it
(a catalog that changed meanwhile) do not move what is on screen; without the link the offset is
used. The artists list draws its chunks up to the link's artist at once. A touch, click, wheel or
key press ends the restore. A state that decides which rows exist (the search text, an opened
section) lives outside the page's component, or there is nothing to return to.

## Focus rings

Rings are styled on `:focus-visible` only, but a browser also matches it for focus moved by
script and for a mouse-focused button once any key is pressed. So `keys.rs` takes the focus
off a button or link after a pointer click (inside a dialog, onto the dialog, so Escape still
reaches it; a click made with the keyboard has no `detail` and keeps the focus), and remembers
whether a key or a pointer was used last: the player focuses its close button, and gives the
focus back to the bar, only for the keyboard.

## Seek bar and waveform

The progress bar of the full player and the line on top of the now-playing bar are one slider
component (`views/seek.rs`): tap or drag to a moment, arrow
keys for 5 s, Home and End. It is a `role="slider"` with pointer capture, like the volume
knob. While the thumb is down a bubble above it and the player show the target time; one `Seek` command goes out on
release (`seekcur` in MPD, a path that already existed end to end: protocol, engine, MPD
client, fake MPD, tests), the position moves at once and the next server event corrects it. A
radio stream or a track without a duration is not seekable: no bar is shown.
A seek never lands closer than 1 s to the end, which would start the next track. A pointer
press on the slider takes no focus, so Space keeps meaning play/pause. The slider of the full
player has a fixed box at least 44 px tall, so a waveform arriving later moves nothing.

`Scrub` (same file) is the pointer gesture, used by the slider and by the whole now-playing
bar. On the slider a press is a scrub at once. On the bar it becomes one only after 8 px of
mostly sideways travel, so taps, and the click on whatever is under the pointer, are
untouched; the click that ends a scrub is stopped in the capture phase. The bar is
`touch-action: pan-y`, which leaves vertical swipes to the browser. Moves are applied once per
animation frame. Esc, or 64 px above or below the starting point, drops the preview, and
nothing is sought if released there. A track change during a scrub drops it too.

At rest the slider is a thin line. While it is dragged the page draws the track's loudness as
one bar per 3 px of the slider, at most one per peak (one SVG path, the played part clipped in the accent colour,
the rest in `--line2`), growing in and out over 180 ms (not under `prefers-reduced-motion`):
in place in the full player, and across the whole now-playing bar for the mini slider, whose
touch target is 24 px high. There the SVG sits at `z-index: -1`, so it is painted above the
bar's background and below its content. Nothing in the layout moves. The envelope is fetched
once per track by the shell and shared by both.

The envelope is computed by the server (`waveform/`), never in the browser, so the WASM size
stays small.

- **Envelope.** 600 bytes: the loudest absolute sample of each 1/600 of the track across all
  channels, scaled so the loudest slice is 255. The length of the track need not be known:
  peaks are collected in 50 ms slots that are merged pairwise when there are 1200 of them, and
  resampled to 600 at the end.
- **Decoding.** [symphonia](https://crates.io/crates/symphonia) (pure Rust) with only the
  needed features: FLAC, MP3, AAC and ALAC in MP4/M4A, Vorbis in Ogg, WAV/PCM, and ID3v2 so
  that a tag with a large cover in front of the audio is skipped rather than searched. Opus (and
  anything else without a decoder) gets no waveform and the page keeps the plain bar. The
  file is opened read-only. A decode stops at 2 hours of audio at 48 kHz (decode bombs) or 60 s
  of wall time, and gives up after 200 undecodable packets in a row. A file cut short gets the
  envelope of what is there.
- **Scheduling.** One worker thread decodes one file at a time at the lowest CPU priority
  (`setpriority` 19 on Linux); at most 16 files wait, then the endpoint answers 503. The
  engine's state is followed (`spawn_prefetch`) to compute the current and the next queue
  entry before they are asked for; anything else is computed on first request.
- **Cache.** In memory (512 entries) and in `<state>/waveform/<key>.wf`, where the key is a
  hash of the format version (`waveform::VERSION`, bumped when the envelope changes), the
  canonical path, the file size and its modification time, so a
  retagged or replaced file is decoded again and nothing else is. A file with no decoder is
  remembered as an empty `.wf`; a limit hit or a damaged file is remembered until restart only.
  At most 20 000 files are kept (about 12 MB of data); past that, the least recently used (by
  modification time, touched on every read) go until 90 % remain, checked every 32 writes. The folder is rebuildable: delete it at will.
- **Endpoint.** `GET /api/waveform?uri=<path relative to the music root>` (`web/waveform_api.rs`):
  200 with the 600 bytes, `ETag` and `Cache-Control: private, max-age=86400` (a repeat with
  `If-None-Match` gets 304); 202 with `Retry-After: 2` while computing (the page asks again every
  2 s, 12 times); 404 for a path that is not an audio file under the root or has no decoder;
  503 with `Retry-After` when the queue is full. It is behind the same host check as the
  other reads.
- **Paths.** The path is checked by `waveform::resolve` before anything is opened: no `..`,
  root, prefix or `://` (the existing `library::art::under_root`), a known audio extension, the
  canonical path must stay under the canonical music root (so a link out of it is refused), and
  it must be a regular file of 1 byte to 4 GiB.

Decoding runs far faster than real time, so the waveform of the track now playing is normally
ready within a few seconds and the next one before it starts; the 60 s cap bounds any one
file.

Measure on your own files with
`TONEARM_WF_BENCH=a.flac:b.mp3 cargo test --release -p tonearm --lib bench_real_files -- --ignored --nocapture`.

## Deployment

One binary, one hardened systemd unit, two root helpers, a config file and a state directory.
Guides: [INSTALL.md](INSTALL.md) for any Linux with systemd, [DEPLOYMENT.md](DEPLOYMENT.md)
for Proxmox VE. Day-to-day testing uses local instances ([DEVELOPMENT.md](DEVELOPMENT.md)).

### Installer

`deploy/linux-setup.sh`, published with each release as `install.sh`.
`deploy/proxmox-setup.sh` creates a container and runs the same script inside it.

- **Alone on a machine** it installs `curl` and `minisign` if missing, downloads the release's
  binary and `tonearm-<tag>-installer.tar.gz` (config example, units, this script), checks both
  against the release key it carries, and runs the installer from the bundle, so units and
  binary always match. `scripts/package-release.sh` refuses to package when that key is not
  `deploy/minisign.pub`. It removes `/etc/tonearm/minisign.pub`, which older versions installed
  and nothing reads any more. It never runs the installed binary as root: its `--version` runs
  through `setpriv` as uid and gid 65534, without groups, capabilities, environment or stdin,
  with `no_new_privs` and a 10 s limit (`runuser -u nobody` when `setpriv` is missing; without
  either the version is not read).
- **Questions** are asked on the terminal itself, so `curl ... | sudo bash` can still ask.
  Each starts from what is installed (settings saved from the interface win over
  `config.toml`), and an untouched answer leaves the file byte for byte. `--yes` takes the
  environment instead and keeps what is configured unless `--reconfigure` is given.
- **Secrets** come from the environment, an `--env` file or a hidden prompt, reach the binary
  on stdin and never appear on a command line.
- **The files** the installer shares with Settings are produced by the binary
  (`tonearm setup render-output`, `dropin`, `probe`, `set`, `set-secret`, ...), so a change in
  Settings and a re-run of the installer give the same text.
- **The music folder** is checked as the users that will read it. The `setup` commands are also run as `mpd`, which cannot read the
  configuration, so only those that touch the state directory load it. Where one cannot, the
  installer offers ACLs and leaves owners and groups of the files alone; it never joins a
  person's own group.
- A copy stays on the machine as `sudo tonearm-install`; `--upgrade` swaps only the program
  and the units.
- **Before `lib/common.sh` exists** the downloaded file is all there is, so the download,
  signature and package functions live in `linux-setup.sh` itself. `deploy/lib/common.sh`,
  shared with `proxmox-setup.sh`, is adapted from cuemix-web (same author).
- **Values** that end up in a config file or a command line are validated first, so none can
  carry quotes, spaces or shell syntax. The room address check accepts exactly what the server
  accepts (`tonearm_proto::validate::cuemix_url_syntax`, `scripts/test-cuemix-url.sh`), or the
  service would refuse the config the installer wrote.
- **Secret prompts** turn echo off before the question shows, so nothing typed or pasted early
  appears. The secrets are not exported to `apt` or `systemctl`. A saved one is replaced only
  when typed at the prompt or with `--reconfigure`.
- **The binary** is replaced atomically (copying over a running executable fails with "text
  file busy") and asked for its version at once, so an unrunnable file fails there.
- **Allowed hosts** list the host name, the machine's addresses and the extra names. The server
  accepts IP addresses and `*.local` anyway; listing them records what the installer saw.
- **Settings:** a fresh install has the room address in `config.toml`; a later change is saved
  in the settings store, where the interface also writes it.
- **The music group** is `MUSIC_GID`, else the folder's group, else a new one. Never root (0),
  the unmapped `nobody` (65534) or the group of a folder under `/home`.
- **MPD:** Debian's `mpd.socket` is masked, because socket activation would open
  `/run/mpd/socket` (and a TCP port in some setups). The installer writes `/etc/mpd.conf`
  (database, playlists, state and stickers in `/var/lib/mpd`, `auto_update "no"`, the ffmpeg
  decoder, an ALSA output on `MPD_ALSA_DEVICE` with `always_on "no"`, so MPD releases the card
  when playback stops; without a card a null output, or an MP3 stream with `MPD_HTTPD_PORT`).
  With cuemix-web MPD leaves the volume alone (`mixer_type "none"`), else it turns the card's
  own control or scales the sound itself. A drop-in hardens `mpd.service`: the socket
  directory belongs to the group `tonearm` (0750) and the file system, the music included, is
  read-only except `/var/lib/mpd`. `tonearm` and `mpd` both join the music group and `mpd`
  joins `audio`. The password is random letters and digits,
  so `mpd.conf` needs no quoting, is made without a pipe that closes early (a SIGPIPE would
  abort under `pipefail`) and is kept on a re-run.
- **The root helpers** are run once without a request after the service starts: they write their
  status files, so the interface knows they are there.

### Host helper

The music folder and MPD's output live in root-owned files, so the service cannot change them
itself. `host/` splits the work the same way the updater does:

- The service (`web/host_api.rs`, `/api/host`, admin-gated for changes, and for **Test**, which
  reads the server's disk) writes
  `<state>/host-request` and reads `<state>/host-status.json`.
- `tonearm-host.path` starts `tonearm-host.service`, which runs `tonearm host-apply` as root.
  It treats the request as untrusted: the folder must pass `tonearm_proto::host::folder_path`
  (no system directories, no quotes or specifiers) and be readable by `tonearm` and `mpd`,
  probed as those users; the output must be one of three kinds with a plain device or port.
- It then writes `config.toml`, the `music_directory` or `audio_output` block of an
  `mpd.conf` the installer wrote, and the systemd drop-ins that let each service see the
  folder (`20-library.conf`, `zz-library.conf`), restarts what changed and, if a service does
  not stay up, puts the old files back. After a folder change it asks MPD to rescan. It uses `rescan`, not
  `update`: another folder may hold other files under the same names.
- Files are written in place, so they keep their owner and mode (`mpd.conf` is `root:tonearm`).
  The units hide `/home` (`ProtectHome=yes`), so a folder there is bound back; `zz-library.conf`
  sorts after the installer's `tonearm.conf`, whose `ProtectHome=` it may override. A link is
  resolved and the target checked like a typed path.
- The server gives up on a helper after 90 s. A job's id is the time it was asked, so a
  restarted server still knows the answer. A folder probe stops counting at 200,000 entries.
- The page (`views/host.rs`) watches a job for two minutes: the helper restarts services, so the
  server not answering meanwhile is expected.

The helper's unit has a read-only system apart from `/etc/tonearm`, `/etc/systemd/system`,
`/etc/mpd.conf` and the state directory, no devices and only the capabilities needed to write
those and to look at the music folder as another user (`deploy/tonearm-host.service`). To
learn which control a sound card has, it asks the mixer service (`probe CARD`) instead of
opening the card. The installer writes the same files through `tonearm setup ...`. Without the helper, **Test** runs
inside the service and saving is refused.

### Updater

`update/` in the server, split by privilege:

- `github.rs` lists the releases (ETag cache in `<state>/update-cache.json`; redirects only to
  GitHub's hosts, or to the configured `[update] api_url`, which tests use for a fake). At most 5
  redirects. A GitHub name that resolves to a local address is refused; a configured mirror may
  be local. Drafts, duplicates and tags that are not `vX.Y.Z[-pre]` are dropped, and a version
  with a pre-release part counts as one whatever the flag says.
- **Release notes** are the text of the GitHub release, up to 20,000 characters, cut at the end
  of a line. They stay out of `UpdateState`, which goes to every page on connection and at each
  step of a download: `GET /api/updates/notes/{version}` gives those of one version when its row
  is opened. A cached list without notes loses its ETag, so the next check fetches it whole.
  `views/release_notes.rs` draws headings, lists, bold, emphasis, code and `https` links as
  elements; anything else is shown as it was written, never as HTML.
- `verify.rs` checks a release: minisign signatures (prehashed, trusted comment
  `tonearm <file name>`) of the binary and `SHA256SUMS`, then the binary's sum. The key is
  `deploy/minisign.pub`, compiled in; no key file on the machine is read, so a build whose
  compiled-in key does not parse installs nothing.
- `service.rs` (the unprivileged server) checks on the schedule in the settings
  (`update.check`, `update.interval_h`, `update.auto_install`), downloads and verifies, stages
  the files in `<state>/update-staged/` and writes `<state>/update-request`. It publishes an
  `UpdateState` to every client (`ServerMsg::Update`) and follows the helper through
  `<state>/update-status.json`. "Check now" within 30 s of the last check reuses its answer, a
  `304` keeps the cached list, the downloads of an install have 10 minutes, a finished job is
  shown for 30 minutes after a restart, and automatic install does not retry a version the
  helper failed or rolled back.
- `apply.rs` is `tonearm update-apply`, run as root by `tonearm-update.service` when
  `tonearm-update.path` sees the request. It trusts nothing it reads from the state
  directory (no symlinks, size caps, signatures checked again), swaps
  `/usr/local/bin/tonearm` by rename, restarts the service, waits up to 60 s for `/api/health`
  to report the new version and otherwise restores the previous binary. The version that was
  running is kept in `/var/lib/tonearm-update/`, the one **Roll back** returns to. A healthy or degraded
  (MPD away) answer counts; after a rollback the running and kept versions swap places.
- The request file is `install <version>` or `rollback`, nothing else is accepted. The status
  file carries `helper: 1`, which tells the server the helper is set up: run without a request,
  the helper only writes that file.

`net/http.rs` is the one HTTP client for servers whose status matters (the updater, Lidarr,
slskd, the room and Shelly devices): it returns the status and every header (`304` with the
ETag, rate limits), reads bodies by length, by chunks or until the close through one capped
decoder, and uses the TLS configuration and `User-Agent` of `net::Fetcher`, which accepts
only a `200`. The caller of `net::http` passes the address to connect to, so a name is resolved
and checked once. It has no cookies, proxies or compression.

## Key choices

| Area | Choice | Why |
|---|---|---|
| Playback | MPD (FFmpeg decoder, ALSA) | Mature decoding, gapless playback, ReplayGain, HLS radio. Tonearm does not decode audio. |
| MPD access | Unix socket only, with a password | Nothing on the network can drive MPD directly. |
| Library index | Built from MPD's database; server memory is the source of truth | Instant search and browsing; start-up does not wait for a full MPD read. |
| Browser copy of the index | Full compressed snapshot keyed by its hash, cached by the browser | A-Z browsing and artist/album search need no network. |
| Wire format | JSON over WebSocket, types shared with the interface | Easy to debug. A binary format only if measurements call for it. |
| Interface | Leptos CSR built with trunk (rarely used screens split off), embedded | Small WASM; the same static-files-plus-WebSocket model as cuemix-web. |
| Release | One static x86_64 musl binary | No runtime dependencies on the target. |
| Style | Dark only, system fonts, 44 px touch targets | Light, accessible, consistent with cuemix-web. |

### Server dependencies

Versions and features are in `crates/tonearm/Cargo.toml`. Everything builds for musl with no
more than the C compiler that `musl-tools` provides.

| Crate | Used for | Why this one |
|---|---|---|
| `hyper`, `hyper-util` | The accept loop | `axum::serve` has no header-read timeout; axum already depends on both. |
| `tokio-tungstenite` | The WebSocket client to the room controller | Plain `ws` only, no TLS. |
| `sha1` | Signing Podcast Index requests (`SHA-1(key + secret + date)` is the directory's scheme) | RustCrypto, pure Rust, same family as `sha2`. |
| `sha2`, `base64` | The CSP hashes of the inline scripts and styles | Shared with `build.rs`. |
| `rustls`, `tokio-rustls`, `webpki-roots` | Outbound HTTPS (`net/`) | The `ring` provider (C and assembly), and the Mozilla root list compiled in: the container has no CA bundle to rely on. |
| `minisign-verify` | The updater's signature checks | Pure Rust, no dependencies of its own. |
| `flate2` | The library snapshot and its browser copy (gzip) | Pure Rust (`miniz_oxide`). |
| `image` | Thumbnails, cover candidates and uploads, station logos (JPEG, PNG, WebP, ICO) | Pure Rust decoders, without rayon. |
| `jiff` | Automations: local time in the system time zone | Reads `/etc/localtime` and `/usr/share/zoneinfo`. |
| `symphonia` | The seek bar's waveform | MPL-2.0, see [Licences](#licences). |
| `libc` | `O_NOFOLLOW`, `O_DIRECTORY`, `O_NONBLOCK` | The cover writer never follows a last-component symlink and checks where the open folder really is; the updater's root helper opens its request and staged files the same way. Already in the tree through tokio. |
| `brotli` (build) | Precompressing the embedded interface | Pure Rust, like `flate2`. |

## Performance rules

1. Show something before any code runs: `index.html` has inline critical CSS and a static
   skeleton; the WASM app mounts over it with no layout shift. The app relies on the
   classes and fixed boxes of that skeleton; the rest of the styles are in `style/app.css`.
2. Cache what never changes: assets have content-hashed names (the favicon too; the PNG
   icons carry `?v=<hash>`) and are served immutable and cache-first by the service worker.
   Page loads are network-first with a 1.5 s timeout, falling back to the cached shell,
   so a new release shows on the next reload and the app still opens offline.
   An open page follows an update or a rollback by itself: when the server's `welcome` names
   another version, or another interface build (`ui_build`, the hash `gen-sw.sh` writes into
   the page's `ta-build` meta tag and `build.rs` compiles into the server: two betas of one
   version differ there), and no update job is running, the page drops the cached shell,
   unregisters the service worker and reloads. `localStorage` is kept. It does this once per
   version and build (a `sessionStorage` marker), then offers a **New version** button instead.
3. Fixed sizes for rows, tiles and covers, so nothing jumps.
4. The whole artist/album catalogue lives in the browser.
5. Small payloads: precompressed assets, system fonts, no web fonts.
6. Optimistic UI: taps respond within a frame; the next server event corrects them.

### The Artists list

The A-Z list (`views/music.rs`, `Artists`) has one row per artist, a thousand or more, so the
rows are written as an HTML string (`artist_rows`, names escaped) with nothing reactive in them.
The first frame has 20 rows (`FIRST_PAINT`, a tall screen's worth); from 80 ms after it, one
40-row chunk (`CHUNK_ROWS`) is appended per animation frame with plain DOM calls. A row's avatar colour
is one of 24 `h0`-`h23` classes in `app.css`: the CSP blocks `style` attributes in parsed HTML. The
same artist row is drawn twice, as this HTML string (`artist_rows`) and as a view for the
search hits (`artist_row`), so a change to one must be made to the other: a view per row is what
made the long list slow and the tab's first load too large. Leptos views
for the rows, or a reactive slot per chunk, made the first frame slower and cost the Music tab
about 10 KB more on its first load.
Each 40-row chunk is a `ul` with `content-visibility:auto`; its height before it is first drawn
is `--chunk`, 40 times the first row's height, so a jump does not land on a guessed height.
A new catalog (the server's index hash changes, for example once the cover check has run)
draws the list again in place: Leptos keeps the list element, so the chunks appended by hand
are removed first and the rows built before are appended again in the same task, each artist
once, so the scroll position and a held rail letter survive the redraw. A chunk holding fewer
than 40 rows (the first 20, the rest of the first chunk, the last one) gets an intrinsic size
for its own row count, set through the CSSOM (the page's CSP blocks `style` attributes), so off
screen it does not count as a whole chunk. After the
last chunk the list ends with "End of list (N artists)" and **Back to top**.
- **Search.** While the search box has text the list is hidden, not removed, so it is there as
  it was when the box is cleared.
- **Now playing**: one effect adds the `now` class to the playing artist's row by its id,
  instead of every row watching the player.
- **Rail**: a pointer move lights its letter directly (the `at` class), with no reactive update
  in between, and scrolls once per frame, however many moves arrive. The jump builds rows only
  as far as that letter, puts its first artist just under the sticky header, and corrects for a
  few frames while the chunks it passed are drawn. The rail runs from the lower of the sticky
  header's bottom and the list's top down to 12 px above the player bar, or the list's end when
  that comes first. `fit_rail` reads the header, list and player boxes on mount, on resize and
  when the lines above the list change; each scroll frame then sets the top and height from
  `scrollTop` and `scrollHeight` alone (`place_rail`). During a drag on the rail it keeps its
  box: the height is not refitted and the sticky top is pinned where the rail stood when the
  drag began, so the letters stay under the finger while the list scrolls; release refits it. Below 13 px a letter, every other letter is a dot. The letters of the rows
  on screen (`on`) are found after the scroll settles, one read per frame. After a long jump the
  chunks there are not drawn yet (`content-visibility:auto`) and the probe finds no row; only
  then it tries again on the next frames, up to 8.
- **Events**: one native listener on the list handles pointer, wheel (passive, so scrolling never
  waits for it), drag start and picture loads; each `on:` handler would add its own code.
- **Mouse drag**: a press on the list that moves 6 px scrolls it instead of clicking, and on
  release it glides, slowing down, until another press or a wheel turn. Rows are not drag
  sources (`draggable="false"`), or the browser would start dragging the link. Touch scrolling
  is the browser's own.
- **Preloading** (`preload.rs`): pictures likely to be needed next are decoded in idle time,
  three at a time, at most 48 waiting, the newest guess first: the rows a fling is heading for,
  the first rows of the next letters in the drag's direction, and the album covers of an artist
  under the mouse or a finger. Nothing is preloaded with Save-Data on.
- **Server**: thumbnails read from disk are kept in memory (`art::Store`, 16 MiB, newest kept),
  and their responses carry `Server-Timing: thumb;desc=memory|disk`.

Budgets: the rail's letter latency is compared with main's build in CI
([Budget harness](DEVELOPMENT.md#budget-harness)); the longest frame of a wheel fling, which moves in whole
frames, is held to its target and hard cap only. Landing, rail fit and the mouse drag are
checked in `e2e/library.spec.ts`.

The budgets are enforced in CI (`make budgets`): headless Chromium with a 4x CPU slowdown
and a 20 Mbit/s, 20 ms network, on a generated library of 3,000 albums and 40,000 tracks.
The WASM size budget (`e2e/budgets.json`) counts, brotli-compressed, what each of the three
tabs and the player downloads before its first frame: the first module, the code the chunks
share and that page's chunk. The limit is the heaviest tab (Music) plus 3 percent. A 121.5 KB limit is
not reachable by splitting screens: Leptos, the decoding of every server message and the player
are all needed first.

### Chunks

The interface is a first module (shell, now-playing bar, the WebSocket and state)
plus chunks (`crates/tonearm-ui/src/lazy.rs`). Code that several chunks share goes into
numbered `chunk-N` files.

| When it is fetched | Chunks |
|---|---|
| Before the app replaces the skeleton | the one the opening page needs |
| Right after the first frame | `player` (full-screen player and queue), `pages` (an artist's page, an album's page and a playlist's page, the likeliest taps from Music) and the other tabs: `radios`, `podcasts`, `music` (the A-Z list, the list of playlists, search), `settings` (the front page) |
| Then, when the browser is idle (not when it asks to save data) | the tools: `covers` (Covers, artist pictures, the cover finder), `requests`, `duplicates` (with Liked & disliked, the trash and the removal sheet), `tidy` (Tags & names) |
| On first use | `sections` (the Settings sub-pages), `room-card` or `volume` (the top of Settings), `automations` (devices and the automations editor) |

A page whose chunk is here renders at once, so a tab tap does not wait for the network. Tapped
earlier, it shows *Loading…* and appears when the chunk does.

- **Build:** trunk cannot split, so its post-build hook `crates/tonearm-ui/scripts/split-wasm.sh` replaces the
  WASM and JS it produced: cargo's linked module goes through `wasm-split-cli` (pinned; the
  `#[wasm_split]` macro is `wasm_split_helpers`), `wasm-bindgen` and `wasm-opt`. wasm-split
  merges small shared chunks greedily while one more request seems dearer than the bytes it
  saves; its default (16 KiB) made a tab load code only other tabs use whenever a change tipped
  a merge (Radios went from 285.5 to 299.5 KB with a Duplicates change). The script passes
  `--request-cost 5120`, which leaves every first load at least 3 KB under its limit (Radios
  281.6, Music 294.1, Settings 236.3, Player 289.6, Podcasts 299.2 KB; at 7168 Music went over). Every file of one build carries the same hash in its name. It needs `-Clink-args=--emit-relocs` and
  `strip = false`; `.cargo/config.toml` also sets Leptos's `erase_components`, which makes the
  whole interface about a quarter smaller. A `RUSTFLAGS` variable replaces that list and breaks
  the build.
- **Profiles:** trunk builds with `--release`; `wasm-release` optimises for size and keeps the
  symbols, which the splitter needs and `wasm-opt` drops. Build scripts are optimised in
  development builds too, because `build.rs` brotli-compresses the embedded interface.
- **The hooks:** run `trunk build` from `crates/tonearm-ui`. `Trunk.toml` has one post-build
  hook that runs `split-wasm.sh`, then `gen-sw.sh`: trunk runs the hooks of a stage in parallel,
  and the service worker must list the split files (`gen-sw.sh` needs only POSIX sh and
  coreutils). The `wasm_split_helpers` version and the
  `wasm-split-cli` that CI installs go together, and `wasm-bindgen` is exactly the version of the
  crate in `Cargo.lock`.
- **Names:** one hash covers the whole set, because the files only work together and the two JS
  modules import each other, so neither name can come from its own content. `split-wasm.sh` is
  part of the hash: it rewrites the files. Only what is fetched is renamed (the two import
  statements and the file URLs); `"./__wasm_split.js"` as a key of the import object stays, as
  the WASM expects it.
- **Offline and updates:** the service worker precaches the chunks with the rest of the shell.
  Without one (plain HTTP) they come over the network as in the table, and the content hash
  in each name lets the browser keep them. A chunk that cannot be fetched, for instance on a
  page older than the server, shows a **Reload** button; opening the page again retries.
  The loader is in the first module and writes that failure line itself instead of calling
  `ui::failed`: the call adds 8.4 KB to the first load of the player.
- The content security policy is unchanged: chunks are same-origin files.

#### How to add a lazy screen

A new page, tool or sheet goes into a chunk. The first module holds only what every page needs
at once: the shell (header, tabs, toasts), the now-playing bar and its seek, the WebSocket,
the state and the decoding of server messages, and the *Add to playlist* sheet.

1. Write the component in `crates/tonearm-ui/src/views/`.
2. In `lazy.rs`, add a `Screen` variant (it must be `Copy`: pass ids, signals or callbacks).
3. Give it a chunk in `Screen::chunk` and, if it has a route, in `chunk_of`. Reuse the chunk it
   belongs to, or add one: a `Chunk` variant, a `#[wasm_split(name, fallible)]` loader with its
   render function, an arm in `load` and one more slot in `READY`.
4. In `app.rs`, render the route with `on_demand(Screen::..)`. For a sheet inside a page, call
   `on_demand` only once it is wanted (the cover finder in `views/music.rs`).
5. Add the chunk to `TABS` or `TOOLS` only if a first tap on it must not wait.
6. Add the screen to the `chunks` tests in `e2e/shell.spec.ts`.

Two things pull code back into the first load:

- **Naming the component outside `lazy.rs`.** Anything the first module calls stays in it, so a
  helper that the now-playing bar uses is in every first load.
- **Sharing between chunks.** Code used by several chunks goes into a `chunk-N` file, and the
  one that all tabs use is part of every first load. Share a helper only when it is worth that.
  The rate buttons (`views/rate.rs`) take a const parameter, `HERE`, so that each chunk has its
  own copy instead.

Check the size before pushing:

```sh
(cd crates/tonearm-ui && trunk build --release)
node scripts/wasm-sizes.mjs
```

It prints what each tab downloads before its first frame and the size of every module;
`npm --prefix e2e run budgets` enforces the limit. CI's interface job puts the same report in
its run summary.

## Security model

Summary; the policy is in [SECURITY.md](../SECURITY.md), with the table of
[what leaves your server](../SECURITY.md#what-leaves-your-server). Keep that table current
when a feature makes a new outbound request.

- **Network:** a host allowlist on every request and an origin check on the
  WebSocket, admin, radio search and import, cover, Lidarr, Tags & names, Duplicates and trash
  routes; a strict content security policy (`default-src 'self'`,
  `script-src 'self' 'wasm-unsafe-eval'`, `frame-ancestors 'none'`); header timeouts; connection, per-client and body limits; strict
  JSON; an optional admin token (pairing link, HttpOnly SameSite=Strict cookie, constant-time
  comparison). The token gates changes, not reads: like the library itself, `GET /api/trash`
  and `GET /api/duplicates` (titles, paths, sizes) answer any device on the network.
- **File system:** the server runs as its own user under `ProtectSystem=strict`. It reads the
  music root and writes to it only `cover.jpg` in album folders, what
  [Tags and names](#tags-and-names) changes (tags and file names) and what
  the albums and songs the [trash](#trash) moves to `_Tonearm_Trash/`, restores or deletes
  (Duplicates' set-asides included, and once the old `.tonearm-removed/`),
  besides the state directory. The album folder is canonicalised and must stay under the (canonical) music root;
  it is opened with `O_DIRECTORY|O_NOFOLLOW` and the open folder is checked again through
  `/proc/self/fd`, so a symlink swapped in between cannot lead out of the root. An existing
  `cover.jpg` that is a symlink or not a regular file is refused. The image is decoded and
  re-encoded by the server and size-capped, then written to a new temporary file next to it
  (`O_EXCL|O_NOFOLLOW`, mode 0644), synced and renamed over `cover.jpg` (the folder is synced
  too). Uploads are limited before decoding (`Content-Length` and a streaming cap) and must
  be JPEG, PNG or WebP both by content type and by their first bytes; the file name is never
  used.
- **Outbound requests:** only to the services the features need (radio directory, cover
  sources, Lidarr, slskd and the file addresses you give in [Stuck requests](#stuck-requests),
  cuemix-web, Shelly devices on the local network only, see Automations;
  Discover's suggestions: MusicBrainz and ListenBrainz, see Requests).
  Pasted URLs pass an SSRF guard (http(s), no local
  addresses unless allowlisted, redirects checked at each hop) before anything uses them.
  Cover sources and pasted cover addresses go through the same client (`net/`, see Cover
  finder), as do the radio directory and pasted station addresses (see Station directory),
  and station logos. Station logos (`radio/logo.rs`): the
  name is resolved, every answer must be public, the connection goes to that address, at
  most 3 redirects (each checked the same way, never `https` to `http`), a 10 s limit per
  fetch and a 512 KB cap, and only PNG, JPEG, WebP, GIF and ICO pass, judged by their first
  bytes and the `Content-Type`. An ICO (`favicon.ico`) is decoded (at most 512 pixels a side)
  and kept as a PNG of its largest picture. When the logo address gives nothing usable, or a
  picture under 96 pixels, the station's homepage (or the site of the logo address) is read,
  256 KB at most, for the icons its `<head>` lists (`apple-touch-icon`, `icon` links by size,
  then `og:image`, never SVG), and the first one that passes the same checks is kept, all
  within 25 s. Four logos are fetched at once, a failed address is not tried again for 15 minutes, and
  any failure answers a plain 404. They are cached in `<state>/radio-logos/` under the logo address and served from
  `/api/radio/logo/{id}` (`nosniff`, long cache keyed by `?v=`), so the page's
  `img-src 'self' data:` never needs a third party. `net::Fetcher` is the guarded HTTPS
  client for all of these. The updater talks only to `api.github.com` and follows downloads
  only to GitHub's hosts, through its own small client (`net::http`: status codes, ETags,
  progress) on the same TLS configuration (rustls with `ring`, root list compiled in).
- **Lidarr:** the one outbound address the user configures, so it may be on the local network
  (unlike pasted URLs): `http(s)` only, never link-local or multicast, no redirects followed,
  5 s connect, 15 s call (45 s for searches) and 16 MB limits, the API key only in an `X-Api-Key` header, routes behind the
  admin and origin checks except the state and the album cover proxy (see Requests (Lidarr)).
- **Updates:** signed with minisign and checked twice: by the server before staging and by
  the root helper before installing, each against the pinned key. The server never gains a
  privilege: it can only ask, through a file, for a signed version to be installed or for
  the kept one to come back.
- **Waveform reads** (`/api/waveform`) take a path from the request, so they are the one
  place where a request names a file. Only `waveform::resolve` turns it into one: relative
  components only, a known audio extension, canonicalised and strictly under the canonical
  music root (links out of it refused), a regular file under 4 GiB, opened read-only. Decoding
  is bounded in frames and in time, runs one file at a time at the lowest priority, and a
  full queue answers 503. Nothing is written outside `<state>/waveform/`.
- **Library reads over HTTP** (`/api/library/index/{hash}`, `/api/library/album/{id}`,
  `/api/library/search`, `/api/cover/{album}/{size}/{v}`) sit behind the same host and
  origin checks. They only read the in-memory index and the thumbnail cache: an unknown
  hash, id or picture version is a 404, the query is capped at 100 characters and 30 hits,
  thumbnail names are checked as hex before any file is opened, and nothing from a request
  reaches MPD. Playing goes through the WebSocket commands, which send only indexed paths.
- **systemd sandbox:** no capabilities, no devices (MPD owns the sound card), a syscall
  filter, restricted address families, no writable-and-executable memory.
  See `deploy/tonearm.service`. A second sound card's volume is turned by a unit of its own
  ([A second sound card](#a-second-sound-card)).
- **Secrets:** entered in the interface, write-only toward clients, stored with mode 0600
  (or provisioned with systemd credentials), never logged or exported.
- **Supply chain:** signed releases, pinned CI actions, `cargo deny` and `cargo audit`,
  gitleaks, a check that no private network details are committed.

### Web request guards

- Every request must name a known host (IP literal, `localhost`, a `.local` name, the configured hostname, or an `allowed_hosts` / `allowed_origins` entry), otherwise 421. This is the DNS-rebinding guard.
- Routes that call the origin check (`/ws`, admin, radio search/filters/import, covers, Lidarr, Tags & names and Duplicates changes) refuse a cross-site `Origin` with 403. No `Origin` means a non-browser client.
- `X-Forwarded-For`, `-Host` and `-Proto` count only when `trust_forwarded_headers` is on and the TCP peer is in `trusted_proxies`; the rightmost entry (appended by the proxy) is used. An IPv4-mapped peer address counts as IPv4; an IPv4-mapped network is not accepted in `trusted_proxies`, so it is written as IPv4.
- Responses carry a CSP without `'unsafe-inline'`, `X-Frame-Options: DENY`, `nosniff`, `Referrer-Policy: no-referrer` and same-origin opener/resource policies. The CSP also lists the checked host as `ws:`, since older Safari does not count `ws:` as `'self'`.
- Header-read and request timeouts bound slow-header and slow-body clients; only `GET /ws` upgrades are exempt from the request timeout. `/api/lidarr/*` reads its body within it, then gets a longer time to answer, because Lidarr's searches ask its metadata server. HTTP connections and WebSockets (total and per address) are capped. The header read limit is 10 s (also how long an idle keep-alive connection stays open), a request 15 s including its body, and 256 HTTP connections are served at once. An expired request gets 408 and a closed connection, so a trickled body frees its slot; the timeout sits inside the host guard, so the 408 carries the security headers. When `accept` fails (out of file descriptors) the server waits 100 ms instead of spinning. Shutdown lets open requests finish but does not wait for WebSockets.
- JSON bodies of changing routes are at most 16 KiB unless the route asks for more, are parsed into typed structs, and may hold no control character other than tab, newline and CR.
- Only embedded asset names are served, so path traversal is not possible. The shell is also answered to a browser navigation to a client-side route, never under `/api` or `/ws`: a missing API path stays a 404.

### Admin token

Off by default (`[web] admin_token`). When on, admin actions need a paired device; playback and browsing stay open to the local network. The token is 32 random bytes in `secrets.json` (or the systemd credential `admin_token`). A malformed token is an error, never replaced silently, and a server that should be locked but cannot load its token does not start. `tonearm --pair-link` prints `http://<hostname>.local:<port>/#pair=<token>`; the log never contains the token. The token sits in the URL fragment so it reaches no server log or `Referer`. Pairing sets an `HttpOnly`, `SameSite=Strict` cookie (`Secure` behind an HTTPS proxy); scripts can use `Authorization: Bearer`. Comparison is constant-time. The cookie lasts a year. Failed pairings are logged at most once a minute, with the count of those not logged.

### Guarded fetcher

`net/fetch.rs` is the client for third-party addresses. The first address and every redirect target pass the SSRF text checks, every resolved address must be public, and the connection goes to a checked address. HTTPS uses rustls with the compiled-in Mozilla roots; an https to http redirect is refused. Requests are HTTP/1.0, so no content encodings or chunked bodies. Head and body are size-capped and each hop is timed. Redirects only as many as the caller allows. `truncate` keeps the start of a long (live) body, or what arrived within 3 s; `trusted` is for an administrator-configured address, which may be local, and follows no redirect. Images need both an accepted `Content-Type` and matching magic bytes, and the sniffed type counts. Optional per-host pacing. The user agent names the app and project page only. MusicBrainz asks for a name, a version and a way to learn about the application. A server that answers 503 or 429 can be asked again after 2, 5 and 15 s; a timeout is not retried. A TLS peer that closes without `close_notify` is tolerated, and what arrived is judged by its bytes. A fetcher may be restricted to listed host names and their sub-domains, over `https`, on every hop. Covers, artist photos, Discover and Tags & names share one, so its pacing holds across them. The `ring` provider is deprecated in rustls for lacking post-quantum key exchange; that does not matter for public pictures and metadata, and `aws-lc-rs` needs a bigger C toolchain.

The server reads every URL with `net::http::Target::parse` (at most 4,096 characters, `http` or `https`, no user name or password). `check_url` reads pasted and remote addresses: it holds them to 2,048 characters and adds the address rules unless the address is one the configuration trusts. The address rules (`net/ssrf.rs`): only public unicast addresses pass, not loopback, private, link-local, shared (CGNAT, which Tailscale uses), multicast, reserved or documentation space, and IPv4 carried in IPv6 (mapped, compatible, NAT64, 6to4) is judged as IPv4. Host names must be ASCII (punycode). A last label that looks numeric is refused outright, because `inet_aton` reads `2130706433`, `0x7f.1` or `0177.0.0.1` as IPv4 although Rust's parser does not. Every address a name resolves to must pass, since one private answer among public ones is how DNS rebinding hides.

## Configuration and state

- **Writing state:** `fsutil::write_atomic(path, data, mode)` replaces a file of the state and
  cache directories: a new temporary file next to it with a name of its own for every call
  (`<name>.<pid>-<n>.tmp`, created exclusively, so never through an existing file or link),
  `fsync`, then a rename. Several tasks may write one path at once; each rename puts a whole
  file there. A failed write removes its temporary file; one cut short by a crash leaves it
  behind. `save_json` is JSON over `write_atomic`, and `write_private` is `write_atomic` with
  mode 0600.
- **Damaged state files:** two policies.
  - `fsutil::load_json` renames a file that does not parse to `<name>.damaged`, logs a warning
    and starts empty. It reads the state Tonearm writes and can rebuild or do without: the
    duplicate lists, ratings, the trash list, the Lidarr requests, the cover marks and
    suggestions, the tag retry list and suggestions, and the library, photo, audio-key and
    lookup caches.
  - `radios.json` and `automations.json` carry a version that a newer Tonearm may have written:
    an unreadable or newer file is left as it is and saving is refused.
- **Files two processes write:** `secrets.json` and `settings.json` (the server, and
  `tonearm setup set-secret` and `set`) and `radios.json` (the server, and
  `tonearm import-mympd`). Each change takes an exclusive
  `flock` on `<file>.lock` (`fsutil::locked`), reads the file again, changes only what it
  meant to and writes it, so neither undoes the other's change. The lock file is opened
  read-only when it exists, else created with mode 0600 and the owner of the data file (or
  its folder), so the service user and a helper run as root can both take it; a link is not
  followed. A process waits up to 5 s for the other; when the lock cannot be taken the change
  is refused and logged, never written without it. The lock is never held across an
  `.await`. `--pair-link` only reads.
- `fsutil::read_limited` reads a bounded regular file without
  following a link or blocking on a FIFO, and `fsutil::take_request` is how both root helpers pick up their request.
- **Config:** `/etc/tonearm/config.toml` (`--config` or `TONEARM_CONFIG` for another path),
  written once from `config.example.toml` and never overwritten; `TONEARM_*` environment
  variables override it. Sections: `[web]`, `[storage]`, `[log]`, `[room]`, `[mpd]`,
  `[library]`, `[update]`, `[radio]`, `[lidarr]`. Settings saved from the interface win over the
  file.
  A `cover-sources/` folder next to the file holds the admin's
  [custom cover sources](#custom-cover-sources).
- **Logs:** `tracing` to journald, one line per event; `RUST_LOG` sets the level. Under systemd
  the lines carry no timestamp: the journal adds its own.
- **Health:** `/api/health` is used by the updater and by reverse proxies. MPD being away is a
  degraded status, not a failure; the updater reads that field to decide on a rollback.

State directory (`/var/lib/tonearm/`, mode 0700 under systemd):

| File or folder | Holds |
|---|---|
| `settings.json` | Settings changed from the interface. |
| `secrets.json` | MPD password, admin token, API keys, device passwords (0600). |
| `radios.json`, `radio-logos/` | Favourites and cached logos. |
| `activity.json` | The Activity log. |
| `library.json.gz`, `thumbs/`, `waveform/` | Index snapshot, thumbnail and waveform caches; all rebuildable. Artist photos and `artist-photos.json` are in `thumbs/` too. |
| `library-added.json` | When each file was added, for **Music > Recent**. Cannot be rebuilt: without it the dates start again from MPD's. |
| `covers.json`, `cover-suggestions.json`, `cover-search-job.json`, `cover-candidates/`, `cover-backups/` | Cover marks, suggestions waiting for review, the running bulk search, their pictures, replaced covers. |
| `lidarr-requests.json` | Followed requests. |
| `lidarr-monitoring.json` | Albums Tonearm stopped in Lidarr, and what Lidarr has still to be told. |
| `musicbrainz-cache.json`, `musicbrainz-related.json`, `listenbrainz-similar.json`, `lidarr-covers/` | Rebuildable caches of Requests and Discover. |
| `library-list.json` | The latest library list (albums and their ids). Dated copies go to `[library] list_dir`. |
| `running` | Present while the server runs; left behind by a kill, which the next start reports in Activity. |
| `tidy-journal/`, `tidy-lookups.json`, `tidy-artists.json`, `tidy-refused.json`, `tidy-retry.json` | Tags & names: the undo log, cached lookups of albums and of artists, the files that cannot be written and why, and the tag changes a job has not written (unreached or failed). |
| `duplicates.json`, `duplicates-followed.json`, `duplicates-audio.json` | Duplicates: flagged and set-aside copies, groups that are not duplicates; the last rename batch the flags followed; the rebuildable audio keys. |
| `automations.json` | Devices, rules, last runs. |
| `plays.jsonl` | [Keep playing](#keep-playing): one line per song played, the latest 20,000 to 22,000. Safe to delete: Radio forgets what was skipped. |
| `artist-links.json` | [What brings songs together](#what-brings-songs-together): links and similar artists per MusicBrainz id. Rebuilt by the crawl. |
| `song-sounds.json`, `blissify/`, `listen-request`, `listen-running`, `listen-status.json` | [What brings songs together](#what-brings-songs-together): the numbers of each song, blissify's own database and last log, and the hand-off to the helper. Rebuilt by listening again. |
| `autofill.json` | [Keep playing](#keep-playing): its songs in the queue, what it offered lately, the hold on this queue. |
| `ratings.json`, `trash.json` | [Ratings](#ratings) (back this up: it cannot be rebuilt) and what is in the [trash](#trash). |
| `update-cache.json`, `update-staged/`, `update-request`, `update-status.json` | The updater and its hand-off to the root helper. |
| `host-request`, `host-status.json` | The hand-off to the [host helper](#host-helper). |

The root helper keeps the previous binary in `/var/lib/tonearm-update/`, which the service
cannot write.

### Configuration loading

The file is `--config`, else `$TONEARM_CONFIG`, else `/etc/tonearm/config.toml`. A missing file means defaults plus a warning; an unreadable or invalid one is an error. Unknown keys only warn, so an older binary still starts with a newer config after a revert. Environment overrides apply last. An invalid `trusted_proxies` entry is a startup error. Warnings are returned to the caller because the logger does not exist yet (its level is configured here).

### Secrets file and credentials

`secrets.json` is a flat name/value object, mode 0600, replaced atomically. A change reads the file again under its lock and changes only its own names, so a secret the setup helper stored while the server runs stays. systemd credentials (`$CREDENTIALS_DIRECTORY`) win over the file and are never written back. A trailing newline in a credential file is not part of the value. An API key typed in Settings is trimmed, printable ASCII without spaces and at most 256 bytes; empty clears it. The MPD password a root helper uses is `/etc/tonearm/mpd_password`, else the one in `secrets.json`. A `Secret` does not reveal its value through `Debug`, `Display` or `Serialize`; only `expose()` does.

### Settings store

`settings.json` in the state directory holds the settings changed from the interface: a flat
object written atomically with mode 0600 (it holds no secrets; those stay in `secrets.json`).
The first key is `room.cuemix_url`. Its default comes from `[room] cuemix_url` in
`config.toml` or `TONEARM_CUEMIX_URL`; a value saved from the interface wins, and an empty
saved value switches the room off. A saved value that no longer validates (a file from another
version) is ignored with a warning. Only the `config.toml` default may name this machine, a
link-local or a multicast address; a saved address never may. A change is validated by the server (the interface runs
the same check from `tonearm-proto`), saved, applied live (the room link reconnects) and
broadcast as `ServerMsg::Settings` to every client.

### Playback settings

`playback.crossfade` (default `2`), `playback.replaygain` (`off`) and
`playback.gapless_albums` (`on`) are ordinary settings; `settings.json` is the truth, not
MPD's state file. `playback.rs` follows the settings and the player, and sends `crossfade` and
`replay_gain_mode` when the wanted value changes and again after every (re)connection to MPD,
so a restart of MPD or of Tonearm ends in the same state. Another MPD client that changes
them is left alone until the next such moment.

MPD has no gapless switch: it always reads the next song ahead, and a crossfade replaces the
join with an overlap. "Gapless albums" is therefore done here: while the next queue entry is
the same album (same album tag, and same folder or same artist; not with random or single),
the crossfade sent is 0. It is set when the track or the queue changes, well before MPD
starts mixing the next join. With ReplayGain on as well, MPD applies each song's gain before
mixing, so both sides of a fade keep their own level.

`GET /api/outputs` names MPD's enabled outputs for the page.

## Where to change things

| To change | Start in | Also |
|---|---|---|
| A player command | `Command` in `tonearm-proto/src/lib.rs`, `plan` in `engine/mod.rs` | `web/ws.rs` (routing, admin gating), `live.rs` (optimistic effect), `mpd/fake.rs`, `tests/player.rs` |
| A message pushed to clients | `ServerMsg` in `tonearm-proto` | a row of `feeds` in `web/ws.rs`, `ws.rs` in the UI |
| An HTTP route | `routes` in `web/server.rs` or the feature's `web/*_api.rs` | body limit; one `Gate` per area, put on each gated method with `Gate::layer` (`origin_layer` for the origin check alone, both in `web/guard.rs`); a line in `tests/guards/gate.rs` |
| A setting | key and check in `tonearm-proto`, `settings.rs` | the page in `views/` |
| A config key | `config.rs` | `config.example.toml`, [DEPLOYMENT.md](DEPLOYMENT.md) |
| A long job | `jobs::Job` in `jobs.rs`, pushed as `ServerMsg::Job` | `JobCard` in `views/job_card.rs` |
| File work and its failures | `fsutil::off`, `FileError` in `fileerror.rs` | [Trash](#trash) |
| A request to another server | `net/http.rs` | `net/fetch.rs` for third-party addresses, [Security model](#security-model) |
| A state file | `load_json` and `save_json` in `fsutil.rs` | [Configuration and state](#configuration-and-state) |
| A page or route | `route.rs`, `app.rs`, `views/` | `lazy.rs` for its chunk |
| Album grouping or sorting | `library/model.rs` | `tests/library.rs` |
| A cover source | `covers/sources.rs` | `covers/mod.rs`, `tests/covers.rs` |
| Which screens are in which chunk | `crates/tonearm-ui/src/lazy.rs` | [Chunks](#chunks) |
| Which CI jobs a change runs | `scripts/ci-changes.sh` | `scripts/test-ci-changes.sh`, [DEVELOPMENT.md](DEVELOPMENT.md#continuous-integration) |
| How duplicates are grouped or kept | `duplicates/detect.rs`, `duplicates/rank.rs` | `tests/duplicates.rs`, [Duplicates](#duplicates) |
| What a like or dislike weighs | `ratings/taste.rs`, `lidarr/discover.rs` | `e2e/ratings.spec.ts`, [Ratings](#ratings) |
| Which songs follow the queue, and when | `autofill/pick.rs`, `autofill/mod.rs` | `tests/keep_playing.rs`, [Keep playing](#keep-playing) |
| What ties two artists, or two sounds | `map/ties.rs`, `lidarr/related.rs`, `autofill/hearing.rs` | `tests/keep_playing.rs`, [What brings songs together](#what-brings-songs-together) |
| What removing an album moves | `trash/plan.rs`, `trash/mod.rs` | `tests/ratings.rs`, [Trash](#trash) |
| When Lidarr stops or starts monitoring an album | `lidarr/monitoring.rs` | `tests/monitoring.rs`, [What Lidarr stops monitoring](#what-lidarr-stops-monitoring) |
| The naming convention of Tags & names | `tidy/naming.rs` | `e2e/tidy.spec.ts`, [The naming convention](#the-naming-convention) |
| Where the server may connect | `net/ssrf.rs`, `net/fetch.rs`, `net/http.rs` | [Security model](#security-model) |
| The sandbox | `deploy/tonearm.service`, `deploy/tonearm-update.service`, `deploy/tonearm-host.service`, `deploy/tonearm-listen.service` | `deploy/linux-setup.sh` |
| What the installer asks or writes | `deploy/linux-setup.sh`, `host/files.rs`, `host/setup.rs` | [INSTALL.md](INSTALL.md), `deploy/proxmox-setup.sh` |
| The look or behaviour of a screen | `views/`, `style/app.css` | [DESIGN-GUIDELINES.md](DESIGN-GUIDELINES.md) |
| Size or speed budgets | `e2e/budgets.json`, `e2e/budgets.spec.ts` | [Performance rules](#performance-rules) |
| The version | `scripts/bump-version.sh` | [RELEASING.md](RELEASING.md) |

## Licences

Tonearm is MIT licensed. MPD (GPL) is a separate program reached over a socket.
Dependencies must be compatible with that; `deny.toml` enforces an allowlist of licences. The
one exception is `symphonia` (waveform decoding, MPL-2.0, file-level copyleft), allowed per
crate: Tonearm uses those crates unmodified, so MPL asks for their licence and for saying
where their source is. Any other MPL-2.0 crate still fails `cargo deny check`; a new exception
is added in `deny.toml` by the PR that brings the dependency, which names the crate and the
reason and flags it in its text. `BSL-1.0` (Boost) is allowed for `xxhash-rust`, through Leptos
`server_fn`; `CDLA-Permissive-2.0` is the licence of the Mozilla root list (`webpki-roots`).
`cargo deny` checks the targets that ship (and `x86_64-unknown-linux-gnu` for development);
vulnerabilities, yanked crates and unmaintained direct dependencies fail it.

**Notices.** `THIRD-PARTY-LICENSES.txt` is generated by `scripts/third-party-licenses.py` from
`cargo tree` (the musl server and the WASM interface; procedural macros left out) and the
licence and NOTICE files each crate publishes; for a crate that publishes none, the stored
text in `licenses/` is used. musl, the Rust standard library and the Lucide icons are added
from `licenses/` and `crates/tonearm-ui/LICENSES/`. The file is committed, `build.rs` embeds
it (served as `/licenses.txt`, linked from **Settings > About**), each release carries it as a
signed asset, and CI fails when it no longer matches `Cargo.lock`
(`scripts/third-party-licenses.py --check`). `licenses/musl.txt` is the copyright file of
Debian's musl package.
