# Architecture

Tonearm is a web interface and a small server in front of an MPD daemon. This document is
the public overview and holds the reasoning that code comments point to; the code is the
reference.

- Finding your way: [Code map](#code-map), [Data flows](#data-flows),
  [Where to change things](#where-to-change-things).
- Per feature: [Room audio](#room-audio), [Automations](#automations), [Library](#library),
  [Playlists](#playlists), [Cover finder](#cover-finder), [Station directory](#station-directory),
  [Requests](#requests-lidarr), [Updater](#updater).
- [Configuration and state](#configuration-and-state), [Security model](#security-model),
  [Design notes](#design-notes).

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
   radio/      favourites, radio-browser directory search, pasted-address resolver, logo proxy
   lidarr/     requests: ask Lidarr for music, follow it to the import, rescan
   room/       cuemix-web link: one WebSocket mirror plus short HTTP commands (no token)
   automation/ triggers -> conditions -> actions
   update/     release check, download, signature check; the root install helper
   web/        server, hardening, admin token, health and update endpoints
        |  unix socket only (no TCP), password
        v
 mpd  (distribution package + hardening drop-in): reads the music share, plays through ALSA
```

Most screens work against the server. The Playback, Library, Cover sources, Activity log and
Security pages under Settings > Advanced still carry the orange **Preview** pill (sample
data); `shows_sample` in `crates/tonearm-ui/src/app.rs` is the list. Planned work is in
[ROADMAP.md](ROADMAP.md).

## Code map

### Crates and folders

| Path | Role |
|---|---|
| `crates/tonearm` | The server: a library plus the `tonearm` binary. Embeds the built interface (`TONEARM_UI_DIST`). |
| `crates/tonearm-ui` | The Leptos 0.8 interface (PWA), built by trunk to WASM. |
| `crates/tonearm-proto` | Wire types and input checks shared by both. |
| `deploy/` | Installers, systemd units, the release public key. |
| `scripts/` | Release, version, privacy checks, the local dev instance. |
| `e2e/` | Playwright tests, performance budgets and screenshots; never shipped. |
| `fuzz/` | `cargo-fuzz` targets for the MPD protocol and the Lidarr JSON. |
| `spikes/` | Throw-away measurement apps; excluded from the workspace. |

### Server (`crates/tonearm/src/`)

| Module | Role |
|---|---|
| `main.rs`, `lib.rs` | Command line (serve by default, `--pair-link`, `import-mympd`, `update-apply`), start-up order, shutdown. |
| `config.rs` | `config.toml` and the `TONEARM_*` overrides. |
| `secrets.rs` | `secrets.json` and systemd credentials. |
| `settings.rs` | Settings changed from the interface (`settings.json`). |
| `assets.rs`, `inline_hashes.rs`, `../build.rs` | Embedded, precompressed interface; CSP hashes of its inline code. |
| `mpd/` | `protocol` parses replies and quotes arguments, `conn` is one connection, `client` the pool and the idle connection, `fake` the test MPD. |
| `engine/` | The player actor (`mod`), its mirror of MPD and the patches (`state`), the Activity log (`activity`). |
| `library/` | `scan` reads MPD, `model` groups albums and artists, `snapshot` saves the index, `art` makes thumbnails, `play` turns library items into MPD commands. |
| `playlists/` | Stored playlists: the watched list (`mod`) and the MPD command planning (`plan`). |
| `covers/` | Cover finder: search `sources`, `image` decoding, safe `write` of `cover.jpg`, `store` of marks, the `album` source trait. |
| `radio/` | `store` of favourites, `validate`, `import` and `cli`, `directory` (radio-browser), `resolve` (pasted address), `logo` proxy, `ssrf` address rules. |
| `lidarr/` | HTTP `client`, JSON `model`, request `store`, the request follower (`mod`). |
| `room.rs` | The cuemix-web link. |
| `automation/` | Runner (`mod`), pure trigger and condition `logic`, `shelly` devices, `store`. |
| `net/` | `fetch` is the guarded client for third-party fetches; `http` the small status-aware client of the updater and Lidarr. |
| `update/` | `github`, `verify`, `service` (unprivileged), `apply` (root helper). |
| `web/` | `server` (router, host and origin checks, headers, timeouts), `ws` (the socket), `admin` (pairing token), `body` and `cidr` helpers, and one `*_api` file per HTTP area (`library`, `playlist`, `radio`, `covers`, `lidarr`) plus `automation_ws`. |

### Interface (`crates/tonearm-ui/src/`)

| Module | Role |
|---|---|
| `main.rs`, `app.rs` | Mounts over the skeleton of `index.html`; the shell (header, tabs, now-playing bar) and route switching. |
| `route.rs` | Hash routes (no router crate). |
| `ws.rs` | The one WebSocket: reconnect, command delivery, dispatch of every `ServerMsg` into signals. |
| `live.rs` | Player and queue state: snapshot, patches, optimistic changes. |
| `library.rs` | The browser copy of the library. |
| `auto.rs`, `room.rs`, `station.rs` | State and pure logic for automations, the room card and radio display. |
| `http.rs` | `fetch` helpers for the HTTP API. |
| `media.rs`, `keys.rs` | Lock-screen controls (Media Session) and keyboard shortcuts. |
| `now_playing.rs`, `perf.rs` | The now-playing text saved for the skeleton; performance marks for the budgets. |
| `ui.rs` | Shared components: icons, app store, bottom sheet, knob, settings controls. |
| `preview.rs` | Sample data for the pages not wired yet, and small text helpers (initials, hue). |
| `views/` | One file per page or page group: `player` (also the queue), `music`, `playlists`, `radios`, `radio_import`, `requests`, `lidarr` (its settings), `covers`, `settings`, `automations`, `updates`. |

Outside `src/`: `index.html` (critical CSS and skeleton), `style/app.css`,
`sw/sw.template.js` (service worker, filled in by `scripts/gen-sw.sh`), `public/`.

### Shared types (`crates/tonearm-proto/src/`)

| Module | Role |
|---|---|
| `lib.rs` | `ServerMsg`, `ClientMsg`, `Command`, `Snapshot`, `Patch`, `PROTOCOL_VERSION`, setting keys, room and Activity types. |
| `library.rs`, `playlist.rs`, `radio.rs`, `covers.rs`, `lidarr.rs`, `automation.rs`, `update.rs` | The types of that feature, with the pure rules both sides use. |
| `validate.rs` | Checks the server enforces and the interface shows before sending. |

## Data flows

### Player: MPD to the screen and back

1. One connection waits in MPD's `idle` (`mpd/client.rs`); up to three pooled connections
   run commands. The idle connection reconnects after 200 ms, backing off to 2 s.
2. The engine actor reads what changed (`status` and `plchanges` in one command list),
   updates its mirror and broadcasts a `Patch`.
3. A new WebSocket calls `engine::Handle::subscribe` and gets a `Snapshot` plus the patches
   after it, with no gap. A client more than 128 messages behind gets a new snapshot.
4. `web/ws.rs` also forwards the other features' state, each from its own watch or
   broadcast channel (library, playlists, favourites, settings, room, covers, Lidarr,
   automations, readings, updates).
5. In the browser `ws.rs` dispatches each message into signals; `live.rs` applies patches.
6. A tap sends a `Command` and may show its effect at once. The server runs it on the pool,
   outside the actor, and answers `Ack`; MPD's idle event then produces the real patch. A
   refused command makes the page ask for a fresh snapshot.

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

## Interface

- **Shell:** three tabs (Radios, Music, Settings), a now-playing bar (previous, play/pause,
  next, queue), a Queue page and a full player. Hash routes (`#/music/album/12`,
  `#/settings/updates`, ...), so deep links work without server routing.
- **Look:** Apple-friendly: system fonts, large titles, inset grouped lists, switches,
  bottom sheets, safe areas. Compact rows (44 px, 56 px with a subtitle).
- **Settings apply at once.** There are no Save buttons: a switch or choice sends one
  `SetSetting` command and shows a "Saved" check when the server acknowledges it; a text
  field applies on Enter or blur when valid. Only secrets, destructive confirmations and
  forms that create something keep a button.
- **Screens:** see the [user guide](USER-GUIDE.md).

## Room audio

The room card (Monitors and Headphones) drives your **cuemix-web** server; Tonearm does not talk
to the sound card itself. The `room` module keeps **one long-lived WebSocket** to cuemix-web
(`/ws`) and mirrors the two things it needs from its JSON events: the level of each output
(`snapshot`, `changed`) and its on/off and fade state (`power`: on, fading in or out, the
level a next *On* returns to). Meters and everything else are ignored without being parsed.
The mirror is sent to every Tonearm client as `ServerMsg::Room` (right after `Welcome` and on
every change), together with whether the link is up, the cuemix-web version and, when it is
down, why.

- **Commands:** `RoomSet` (level), `RoomPower` (on/off, a fade run by cuemix-web, with the
  speaker-plug sequence for the monitors) and `RoomReturnLevel` (a drag on a channel that is
  off). Level and power go out as short `POST /api/v1/command` requests, so the `Ack` carries
  cuemix-web's **real outcome**, in its own words when it refuses; the return level only
  exists on the WebSocket. A knob drag is **coalesced**: the last value wins, at most about 20
  writes a second per knob, and every command of the burst is acknowledged by that write.
- **Link:** reconnects with backoff (0.5 s doubling to 15 s, plus jitter), drops a silent link
  after 45 s, and after a reconnect takes the fresh snapshot. While it is down the card shows
  a status line with disabled controls and commands are refused with a readable reason.
- **No token:** cuemix-web 0.10.0 accepts requests that carry no `Origin` header (server-side
  clients) from an allowed `Host` (an IP address always is), so no service token is needed.
  Room commands are open to every Tonearm client, like cuemix-web's own; changing the
  address is a setting and needs a paired device when the admin token is on.
- **Outbound traffic** goes to the configured address only: no redirects are followed, every
  step has a time-out, responses are size-capped, and the address is validated before it is
  saved (`http://host[:port]`, no path, query or credentials; plain http only). An address saved from the interface may not name this machine
  (loopback, `localhost`), the unspecified address, link-local (169.254/16, fe80::/10) or
  multicast space, checked on the literal and again on what a name resolves to, and the
  server connects to the address it checked; private LAN ranges are allowed. Only the
  operator's own address (`config.toml`, `TONEARM_CUEMIX_URL`) may be local. Clients are
  only told "Can't reach it"; the detail goes to the journal, so a saved address cannot be
  used to probe the network. Level and power writes are coalesced per channel (at most four
  writes in flight), and a power change always follows the level writes of its channel.

## Automations

The `automation` module runs "when this, do that" rules (`tonearm-proto::automation`): one
trigger, optional conditions, ordered actions. Devices, rules and the last run of each rule
live in `automations.json` in the state directory; device passwords go to the secrets file
(`shelly_<id>`) and never back to a client (`Device.has_password` only).

- **Devices:** Shelly Gen2+ plugs and meters, read every 2 s with `Switch.GetStatus` (or
  `PM1.GetStatus` on a meter without a relay) over HTTP RPC, with Shelly's SHA-256 Digest
  login when a password is saved. The live readings and 5 minutes of history go to clients
  as `ServerMsg::Readings`; three failed reads in a row mark a device offline and log it once.
- **Triggers:** power above or below a threshold for a hold time (re-armed only after the
  reading stays clearly on the other side, half or one and a half times the threshold, for
  30 s, so a heater cycling on and off doesn't fire again; a device already past the
  threshold at start doesn't fire), relay on or off (on a change only), a time of day on
  chosen days, playback starting or stopping (changes the runner causes itself are ignored).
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
- **Time** is the server's local time (`/etc/localtime`); the interface shows the zone.
- **Outbound rules:** a device address is a host on the local network only (private IPv4,
  IPv6 unique-local; loopback, link-local (the cloud metadata address among them) and public addresses are
  refused), every address a name resolves to must pass, and the connection goes to exactly
  the checked one. Only fixed GET paths are sent, redirects are not followed, each exchange
  has a 2.5 s limit and a 16 KB cap. Digest is answered only for a SHA-256 `qop=auth`
  challenge (no downgrade). Clients see a generic error; the detail goes to the log. Every
  automation command is an admin action when the admin token is on.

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
  "Various Artists" (a compilation). Artist spellings that differ only in case or accents
  are one artist. Sort names drop a leading "The" and honour `ArtistSort`/`AlbumArtistSort`.
- **Ids** are 32-bit hashes of the MusicBrainz id or of the folded artist and title, so they
  stay the same across rebuilds and restarts (deep links keep working).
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
- **Playing:** `LibraryPlay` (an artist, album or track, in order or shuffled, optionally from
  one track) and `LibraryQueue` (append, or play next) turn into one MPD command list of
  `clear`/`add`/`play`. Only paths that are in the index are ever sent, at most 5,000.
- **Covers:** after each build a background pass looks for every album's picture: a
  `cover`/`folder`/`front` image in the album folder (when the music root is readable;
  `cover.jpg` in lowercase, the name the finder writes, before any other spelling), then
  MPD `albumart`, then the embedded picture (`readpicture`). The server decodes it with size
  limits and writes square JPEG thumbnails (96 and 360 px) to `<state>/thumbs/`, named by a
  hash of the source picture; they are served from `/api/cover/{album}/{size}/{v}` (same
  origin, immutable, `nosniff`), so the page's `img-src 'self' data:` is unchanged. Each
  album carries a flag: unchecked, ok, low-res (short side under 500 px) or missing; an
  album with no picture shows its initials.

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
- **Interface:** one "Add to playlist" sheet for the whole app (`Store::add_to_playlist`),
  opened by the icon next to "add to queue" on track rows, the album, artist and queue buttons and the full
  player's button (the current track, by queue id). Deleting a playlist takes a second tap.

### Settings store

`settings.json` in the state directory holds the settings changed from the interface: a flat
object written atomically with mode 0600 (it holds no secrets; those stay in `secrets.json`).
The first key is `room.cuemix_url`. Its default comes from `[room] cuemix_url` in
`config.toml` or `TONEARM_CUEMIX_URL`; a value saved from the interface wins, and an empty
saved value switches the room off. A change is validated by the server (the interface runs
the same check from `tonearm-proto`), saved, applied live (the room link reconnects) and
broadcast as `ServerMsg::Settings` to every client.

## Cover finder

`covers/` finds and writes album covers; `web/covers_api.rs` is its HTTP face
(`/api/covers…`, admin-gated) and the WebSocket pushes `cover_status` (counts, the bulk job,
a revision the page refetches on) and `cover_search` (candidates as they arrive).

- **Library interface.** The finder does not read the library itself: it asks an
  `AlbumSource` (`covers/album.rs`) for an album (`album(id)` with its folder relative to the
  music root, its tags, MusicBrainz ids and current cover size), for the albums that need a
  cover (`albums_missing_covers()`), and tells it when a cover changed (`cover_changed(id)`,
  so the library can refresh its thumbnail). `LibrarySource` implements it over the M2 index:
  album ids, folders, MusicBrainz release ids and the cover flags of `library/art.rs`; a write
  calls `recheck_cover` for every album that reads that folder (the discs of one release),
  and the finder recounts as soon as the library's status changes.
  Without a library (tests, no MPD) a small folder scan stands in (`FolderScan`: audio files
  and `cover|folder|front.jpg/png`, every 10 minutes).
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
  filtered by name), Deezer (fielded, then plain words when that finds no matching album) and
  iTunes. Step 3, only with a key: fanart.tv (needs the release
  group), Discogs, Last.fm. A step runs only when the previous ones found nothing of at least
  500 px that beats the current cover. Results are ranked: by id, exact title, size, source.
- **Fetching.** `net::Fetcher` is the client for every third-party fetch (the updater has
  its own, see Updater): every hop is checked by the SSRF guard
  (`radio/ssrf.rs`), the connection goes to the checked address, redirects are re-checked
  (and https never drops to http), bodies are capped, images are judged by their first bytes.
  Requests carry a generic `User-Agent` (product, version, project address; nothing about the
  user) and are paced per host: one a second, three seconds for iTunes; a 503 or 429 is
  retried once after two seconds.
- **Images.** Every candidate is decoded and re-encoded by the server (`covers/image.rs`,
  the `image` crate with JPEG, PNG and WebP only): input at most 15 MB, 50 megapixels and
  20 000 px a side; EXIF orientation applied; output at most 1500 px and 4 MB of JPEG, and a
  300 px thumbnail served from `/api/covers/candidate/{id}`. The page only ever shows images
  of its own origin, so the CSP stays `img-src 'self' data:`.
- **Writing.** See the security model below and `covers/write.rs`. The previous `cover.jpg` is
  copied to `<state>/cover-backups/` first, for Undo. Marks (Wanted, No cover) live in
  `<state>/covers.json`; Wanted albums are searched again weekly (50 a run, the longest
  waiting first; an album that got a cover some other way, or left the library, leaves the
  list) and what is found becomes a suggestion, never a write.
- **Bulk job and review.** The bulk job and the weekly re-check keep only the candidate they
  suggest for each album. The suggestions are saved to `<state>/cover-suggestions.json` two
  seconds after they last changed and read back at start with their pictures (other files
  of `<state>/cover-candidates/` are removed then). Approving runs in a background task, one
  cover after the other: `cover_status.bulk.writing` counts down and `bulk.failed` keeps the
  last five reasons; the HTTP call returns at once (hundreds of writes on a network share
  outlast the 15-second request limit).
- **Keys** (fanart.tv, Discogs, Last.fm) are secrets: `secrets.json` (0600) or systemd
  credentials, write-only toward clients (`GET /api/covers/keys` says only whether each is
  set), sent in headers where the service allows it and redacted from every error text.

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
  of the interface use them; a long list gets a search field.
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
  Failures are never cached.
- **Privacy.** What goes out is the search text and the chosen filters, in one HTTPS request
  per search, with the client name `Tonearm/<version> ( project address )` and nothing about
  the user. Nothing about what is played is ever sent: Tonearm does not report plays to
  radio-browser.
- **Pasted addresses.** When `q` looks like an address (`tonearm_proto::looks_like_url`), the
  server resolves it and answers with at most one station. It needs a paired device when the
  admin token is on, because it makes the server contact a host the user named. Order: the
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

## Requests (Lidarr)

`lidarr/` asks [Lidarr](https://lidarr.audio/) (API v1, Lidarr 3.x) for music
that is not in the library and follows each request to the import. `web/lidarr_api.rs` is its
HTTP face (`/api/lidarr…`, every route admin-gated: they all use the stored key); the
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
- **Outbound client** (`lidarr/client.rs`, on `net::http`). Only the saved address is
  contacted: `http` or `https`, an optional URL base, no credentials, query or fragment. The
  host may be on the local network or this machine (Lidarr usually is), but a link-local,
  multicast or unspecified address is refused, and a name is refused when any of its
  addresses is. Redirects are never followed (so the key cannot leave for another host), the
  key travels only in the `X-Api-Key` header, connecting has a 5 s limit, each call a 15 s limit
  once connected (45 s for `/search` and `/album/lookup`, where Lidarr asks MusicBrainz), and
  an answer is capped at 16 MB. Failures are classified in `client.rs` and travel as a typed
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
  bytes.
- **Search.** `GET /api/lidarr/search?q=` is Lidarr's `/api/v1/search`: artists and albums
  with the MusicBrainz ids. Each album says whether it is new, known to Lidarr, requested
  through Tonearm, or in the library (`trackFileCount` equals `totalTrackCount`).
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
  30 s while a request just waits for Lidarr to find a release (for three days), and not at
  all when nothing is in flight; a request, a settings change or a library change wakes it.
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

## Deployment

One binary, one hardened systemd unit, a config file and a state directory. The first
installer creates a separate Proxmox VE container for hardware and release-candidate testing;
day-to-day testing uses local instances ([DEVELOPMENT.md](DEVELOPMENT.md)). See
[DEPLOYMENT.md](DEPLOYMENT.md).

### Updater

`update/` in the server, split by privilege:

- `github.rs` lists the releases (ETag cache in `<state>/update-cache.json`; redirects only to
  GitHub's hosts, or to the configured `[update] api_url`, which tests use for a fake).
- `verify.rs` checks a release: minisign signatures (prehashed, trusted comment
  `tonearm <file name>`) of the binary and `SHA256SUMS`, then the binary's sum. The key is
  `deploy/minisign.pub`, compiled in; `/etc/tonearm/minisign.pub` only stands in for the
  placeholder.
- `service.rs` (the unprivileged server) checks on the schedule in the settings
  (`update.check`, `update.interval_h`, `update.auto_install`), downloads and verifies, stages
  the files in `<state>/update-staged/` and writes `<state>/update-request`. It publishes an
  `UpdateState` to every client (`ServerMsg::Update`) and follows the helper through
  `<state>/update-status.json`.
- `apply.rs` is `tonearm update-apply`, run as root by `tonearm-update.service` when
  `tonearm-update.path` sees the request. It trusts nothing it reads from the state
  directory (no symlinks, size caps, signatures checked again), swaps
  `/usr/local/bin/tonearm` by rename, restarts the service, waits for `/api/health` to report
  the new version and otherwise restores the previous binary.

`net/http.rs` is the updater's GET client: it returns the status and headers (`304` with the
ETag, rate limits), reads chunked bodies and large capped downloads with progress, and uses
the TLS configuration and `User-Agent` of `net::Fetcher`, which accepts only a `200`.

## Key choices

| Area | Choice | Why |
|---|---|---|
| Playback | MPD (FFmpeg decoder, ALSA) | Mature decoding, gapless playback, ReplayGain, HLS radio. Tonearm does not decode audio. |
| MPD access | Unix socket only, with a password | Nothing on the network can drive MPD directly. |
| Library index | Built from MPD's database; server memory is the source of truth | Instant search and browsing; start-up does not wait for a full MPD read. |
| Browser copy of the index | Full compressed snapshot keyed by its hash, cached by the browser | A-Z browsing and artist/album search need no network. |
| Wire format | JSON over WebSocket, types shared with the interface | Easy to debug. A binary format only if measurements call for it. |
| Interface | Leptos CSR built with trunk, embedded | Small WASM; the same static-files-plus-WebSocket model as cuemix-web. |
| Release | One static x86_64 musl binary | No runtime dependencies on the target. |
| Style | Dark only, system fonts, 44 px touch targets | Light, accessible, consistent with cuemix-web. |

## Performance rules

1. Show something before any code runs: `index.html` has inline critical CSS and a static
   skeleton; the WASM app mounts over it with no layout shift.
2. Cache what never changes: assets have content-hashed names (the favicon too; the PNG
   icons carry `?v=<hash>`) and are served immutable and cache-first by the service worker.
   Page loads are network-first with a 1.5 s timeout, falling back to the cached shell,
   so a new release shows on the next reload and the app still opens offline.
   An open page follows an update or a rollback by itself: when the server's `welcome` names
   another version and no update job is running, the page drops the cached shell, unregisters
   the service worker and reloads. `localStorage` is kept. It does this once per version
   (a `sessionStorage` marker), then offers a **New version** button instead.
3. Fixed sizes for rows, tiles and covers, so nothing jumps.
4. The whole artist/album catalogue lives in the browser.
5. Small payloads: precompressed assets, system fonts, no web fonts.
6. Optimistic UI: taps respond within a frame; the next server event corrects them.

The budgets are enforced in CI (`make budgets`): headless Chromium with a 4x CPU slowdown
and a 20 Mbit/s, 20 ms network, on a generated library of 3,000 albums and 40,000 tracks.
The WASM size budget is a measured baseline plus a margin (brotli). Every screen is still
built into one bundle, so `e2e/budgets.json` holds a temporary limit next to the 121.5 KB
target, with its history and the measured values. It is temporary
until the M3 lazy split: rarely used screens (the cover finder and the automations editor
among them) move into lazy chunks, and the target comes back. Trunk cannot build those
chunks yet, so the split needs its own build step (see `docs/spikes/m0.md`, section 3).

## Security model

Summary; the policy is in [SECURITY.md](../SECURITY.md).

- **Network:** a host allowlist on every request and an origin check on the
  WebSocket, admin, radio search and import, cover and Lidarr routes; a strict content
  security policy (`default-src 'self'`, `script-src 'self' 'wasm-unsafe-eval'`,
  `frame-ancestors 'none'`); header timeouts; connection, per-client and body limits; strict
  JSON; an optional admin token (pairing link, HttpOnly SameSite=Strict cookie, constant-time
  comparison).
- **File system:** the server runs as its own user under `ProtectSystem=strict`. It reads the
  music root and writes only the state directory and, for covers, `cover.jpg` in album
  folders. The album folder is canonicalised and must stay under the (canonical) music root;
  it is opened with `O_DIRECTORY|O_NOFOLLOW` and the open folder is checked again through
  `/proc/self/fd`, so a symlink swapped in between cannot lead out of the root. An existing
  `cover.jpg` that is a symlink or not a regular file is refused. The image is decoded and
  re-encoded by the server and size-capped, then written to a new temporary file next to it
  (`O_EXCL|O_NOFOLLOW`, mode 0644), synced and renamed over `cover.jpg` (the folder is synced
  too). Uploads are limited before decoding (`Content-Length` and a streaming cap) and must
  be JPEG, PNG or WebP both by content type and by their first bytes; the file name is never
  used.
- **Outbound requests:** only to the services the features need (radio directory, cover
  sources, Lidarr, cuemix-web, Shelly devices on the local network only, see Automations).
  Pasted URLs pass an SSRF guard (`radio/ssrf.rs`: http(s) only, nothing on the local
  network, redirects checked at each hop) before anything uses them.
  Cover sources and pasted cover addresses go through the same client (`net/`, see Cover
  finder), as do the radio directory and pasted station addresses (see Station directory),
  and station logos. Station logos (`radio/logo.rs`): the
  name is resolved, every answer must be public, the connection goes to that address, there
  are no redirects, a 10 s limit and a 512 KB cap, and only PNG, JPEG, WebP and GIF pass,
  judged by their first bytes. They are cached in `<state>/radio-logos/` and served from
  `/api/radio/logo/{id}` (`nosniff`, long cache keyed by `?v=`), so the page's
  `img-src 'self' data:` never needs a third party. `net::Fetcher` is the guarded HTTPS
  client for all of these. The updater talks only to `api.github.com` and follows downloads
  only to GitHub's hosts, through its own small client (`net::http`: status codes, ETags,
  progress) on the same TLS configuration (rustls with `ring`, root list compiled in).
- **Lidarr:** the one outbound address the user configures, so it may be on the local network
  (unlike pasted URLs): `http(s)` only, never link-local or multicast, no redirects followed,
  5 s connect, 15 s call (45 s for searches) and 16 MB limits, the API key only in an `X-Api-Key` header, every route behind the
  admin and origin checks (see Requests (Lidarr)).
- **Updates:** signed with minisign and checked twice: by the server before staging and by
  the root helper before installing, each against the pinned key. The server never gains a
  privilege: it can only ask, through a file, for a signed version to be installed or for
  the kept one to come back.
- **Library reads over HTTP** (`/api/library/index/{hash}`, `/api/library/album/{id}`,
  `/api/library/search`, `/api/cover/{album}/{size}/{v}`) sit behind the same host and
  origin checks. They only read the in-memory index and the thumbnail cache: an unknown
  hash, id or picture version is a 404, the query is capped at 100 characters and 30 hits,
  thumbnail names are checked as hex before any file is opened, and nothing from a request
  reaches MPD. Playing goes through the WebSocket commands, which send only indexed paths.
- **systemd sandbox:** no capabilities, no devices (MPD owns the sound card), a syscall
  filter, restricted address families, no writable-and-executable memory.
  See `deploy/tonearm.service`.
- **Secrets:** entered in the interface, write-only toward clients, stored with mode 0600
  (or provisioned with systemd credentials), never logged or exported.
- **Supply chain:** signed releases, pinned CI actions, `cargo deny` and `cargo audit`,
  gitleaks, a check that no private network details are committed.

## Configuration and state

- **Config:** `/etc/tonearm/config.toml` (`--config` or `TONEARM_CONFIG` for another path),
  written once from `config.example.toml` and never overwritten; `TONEARM_*` environment
  variables override it. Sections: `[web]`, `[storage]`, `[log]`, `[room]`, `[mpd]`,
  `[library]`, `[update]`, `[radio]`. Settings saved from the interface win over the file.
- **Logs:** `tracing` to journald, one line per event; `RUST_LOG` sets the level.
- **Health:** `/api/health` is used by the updater and by reverse proxies.

State directory (`/var/lib/tonearm/`, mode 0700 under systemd):

| File or folder | Holds |
|---|---|
| `settings.json` | Settings changed from the interface. |
| `secrets.json` | MPD password, admin token, API keys, device passwords (0600). |
| `radios.json`, `radio-logos/` | Favourites and cached logos. |
| `activity.json` | The Activity log. |
| `library.json.gz`, `thumbs/` | Index snapshot and thumbnail cache; both rebuildable. |
| `covers.json`, `cover-suggestions.json`, `cover-candidates/`, `cover-backups/` | Cover marks, suggestions waiting for review, their pictures, replaced covers. |
| `lidarr-requests.json` | Followed requests. |
| `automations.json` | Devices, rules, last runs. |
| `update-cache.json`, `update-staged/`, `update-request`, `update-status.json` | The updater and its hand-off to the root helper. |

The root helper keeps the previous binary in `/var/lib/tonearm-update/`, which the service
cannot write.

## Where to change things

| To change | Start in | Also |
|---|---|---|
| A player command | `Command` in `tonearm-proto/src/lib.rs`, `plan` in `engine/mod.rs` | `web/ws.rs` (routing, admin gating), `live.rs` (optimistic effect), `mpd/fake.rs`, `tests/player.rs` |
| A message pushed to clients | `ServerMsg` in `tonearm-proto` | `web/ws.rs` (initial send and change arm), `ws.rs` in the UI |
| An HTTP route | `router` in `web/server.rs` or the feature's `web/*_api.rs` | body limit, admin and origin checks |
| A setting | key and check in `tonearm-proto`, `settings.rs` | the page in `views/` |
| A config key | `config.rs` | `config.example.toml`, [DEPLOYMENT.md](DEPLOYMENT.md) |
| A page or route | `route.rs`, `app.rs`, `views/` | `shows_sample` in `app.rs` |
| Album grouping or sorting | `library/model.rs` | `tests/library.rs` |
| A cover source | `covers/sources.rs` | `covers/mod.rs`, `tests/covers.rs` |
| Where the server may connect | `radio/ssrf.rs`, `net/fetch.rs`, `net/http.rs` | [Security model](#security-model) |
| The sandbox | `deploy/tonearm.service`, `deploy/tonearm-update.service` | `deploy/linux-setup.sh` |
| Size or speed budgets | `e2e/budgets.json`, `e2e/budgets.spec.ts` | [Performance rules](#performance-rules) |
| The version | `scripts/bump-version.sh` | [RELEASING.md](RELEASING.md) |

## Design notes

Reasoning that code comments point to.

### MPD connections

The client keeps a small pool of command connections plus one connection that only waits in `idle`. Pooled connections are opened on demand, reused, and dropped on any error that is not an MPD `ACK`, because the stream may be out of step. A command that fails on a reused connection is retried once on a fresh one: MPD closes quiet command connections after its `connection_timeout`, and that must not surface as an error. The idle connection reconnects forever with a short backoff, so the interface is back within seconds of an MPD restart.

### MPD protocol parsing

`mpd/protocol.rs` is pure (no I/O), so it can be tested with recorded replies and fuzzed. It is strict about framing (unrecognised lines, control characters, invalid UTF-8, over-long lines and over-large replies are errors) and tolerant about content: unknown keys are ignored because newer MPD versions add them. A known key with a malformed value is an error, never a guess.

### Player engine

One actor mirrors MPD. MPD pushes changes over the idle connection; the actor reads what changed and sends a patch. A new client subscribes and gets a snapshot plus every patch after it, with nothing missed in between. Client commands run on the command pool, not inside the actor, so a slow MPD does not delay the fan-out; their effect reaches clients as a normal MPD event.

### WebSocket session

On connect the server sends `Welcome`, the player snapshot, then the current state of each feature (radios, updater, room, settings, covers, Lidarr, library, playlists, automations); each is sent again when it changes. `Hello` asks for a fresh player snapshot. Commands are answered with an `Ack` carrying their id. A frame that cannot be parsed gets an `Ack` with an error (id 0 if it has none) and the connection stays open. Every write has a timeout, so a client that stops reading is disconnected and cannot pin memory.

### Web request guards

- Every request must name a known host (IP literal, `localhost`, a `.local` name, the configured hostname, or an `allowed_hosts` / `allowed_origins` entry), otherwise 421. This is the DNS-rebinding guard.
- Routes that call the origin check (`/ws`, admin, radio search/filters/import, covers, Lidarr) refuse a cross-site `Origin` with 403. No `Origin` means a non-browser client.
- `X-Forwarded-For`, `-Host` and `-Proto` count only when `trust_forwarded_headers` is on and the TCP peer is in `trusted_proxies`; the rightmost entry (appended by the proxy) is used.
- Responses carry a CSP without `'unsafe-inline'`, `X-Frame-Options: DENY`, `nosniff`, `Referrer-Policy: no-referrer` and same-origin opener/resource policies.
- Header-read and request timeouts bound slow-header and slow-body clients; only `GET /ws` upgrades are exempt from the request timeout. HTTP connections and WebSockets (total and per address) are capped.
- Only embedded asset names are served, so path traversal is not possible.

### Admin token

Off by default (`[web] admin_token`). When on, admin actions need a paired device; playback and browsing stay open to the local network. The token is 32 random bytes in `secrets.json` (or the systemd credential `admin_token`). `tonearm --pair-link` prints `http://<hostname>.local:<port>/#pair=<token>`; the log never contains the token. The token sits in the URL fragment so it reaches no server log or `Referer`. Pairing sets an `HttpOnly`, `SameSite=Strict` cookie (`Secure` behind an HTTPS proxy); scripts can use `Authorization: Bearer`. Comparison is constant-time.

### Embedded assets

`build.rs` precompresses the trunk output, so serving never compresses: it picks brotli, gzip or identity from `Accept-Encoding`. Each variant has a strong `ETag`. Files with a trunk content hash in the name are `immutable`; the rest (`index.html`, `sw.js`, manifest) are `no-cache`, revalidated cheaply through the ETag.

### Library HTTP caching

The browser copy of the index is served only under its current hash, so that response is immutable; any other hash is a 404 and the interface retries with the hash from the latest `Library` message. Album track lists are immutable when requested with the current hash in `v`. Covers are versioned the same way. Search covers track titles only (artists and albums are searched in the browser).

### Radio HTTP routes

Search and filters query the radio-browser directory; a pasted address in the search is resolved to a station through the SSRF guard. Import is two steps: upload returns a preview and saves nothing, commit saves the ticked stations. Both import routes are admin actions when the token is on, since they accept an upload and write state. The upload is the raw file as the body, with its name in `?name=`.

### Radio favourites file

`radios.json` in the state directory. Ids are never reused (`next_id` is saved). Writes go to a temp file, are synced and renamed. The file has a schema `version`; an unreadable or newer file is never overwritten: the store comes up empty and blocked and every change fails with the reason. The file is re-read when it changed on disk (`tonearm import-mympd` writes it while the service runs).

### Configuration loading

The file is `--config`, else `$TONEARM_CONFIG`, else `/etc/tonearm/config.toml`. A missing file means defaults plus a warning; an unreadable or invalid one is an error. Unknown keys only warn, so an older binary still starts with a newer config after a revert. Environment overrides apply last. Warnings are returned to the caller because the logger does not exist yet (its level is configured here).

### Secrets file and credentials

`secrets.json` is a flat name/value object, mode 0600, replaced atomically. systemd credentials (`$CREDENTIALS_DIRECTORY`) win over the file and are never written back. A `Secret` does not reveal its value through `Debug`, `Display` or `Serialize`; only `expose()` does.

### Guarded fetcher

`net/fetch.rs` is the client for third-party addresses. The first address and every redirect target pass the SSRF text checks, every resolved address must be public, and the connection goes to a checked address. HTTPS uses rustls with the compiled-in Mozilla roots; an https to http redirect is refused. Requests are HTTP/1.0, so no content encodings or chunked bodies. Head and body are size-capped and each hop is timed. Redirects only as many as the caller allows. `truncate` keeps the start of a long (live) body; `trusted` is for an administrator-configured address, which may be local. Images need both an accepted `Content-Type` and matching magic bytes, and the sniffed type counts. Optional per-host pacing. The user agent names the app and project page only.

### Updater HTTP client

`net/http.rs` is separate from the guarded fetcher (which accepts only `200`) because the updater needs status codes and headers (`304` with ETag, rate limits), chunked HTTP/1.1 bodies, large capped downloads with progress, and redirects limited to GitHub's hosts (checked in `update/github.rs`). The caller passes the address to connect to, so a name is resolved and checked once. No cookies, proxies or compression.

### Room link

`room.rs` keeps one long-lived WebSocket to cuemix-web (`/ws`) to mirror its state. Commands go out as short `POST /api/v1/command` requests that answer with the real outcome, except the return level, which exists only on the WebSocket. Fades and the speaker plug sequence run on cuemix-web. Traffic goes to the configured host only, with no redirects, a time-out on every step and address validation before saving. No token is needed: cuemix-web accepts requests without an `Origin` header from an allowed host. Knob drags are coalesced: the last value of a burst wins, writes are at least `MIN_WRITE_INTERVAL` apart, and every caller gets the real outcome.

### Shelly outbound rules and login

`automation/shelly.rs` reads `Switch.GetStatus` (or `PM1.GetStatus` on a meter without a relay) and `Shelly.GetDeviceInfo`. A device address must be on the local network (private IPv4 or IPv6 unique-local; never loopback, link-local or public), so a saved address cannot reach a cloud metadata endpoint or the internet. Every address the name resolves to must pass, and the connection goes to a checked address. Only fixed GET paths are sent, no redirects are followed, each exchange has a time-out and the answer is capped. Clients see a generic error; the detail goes to the server log. Login is Shelly's HTTP Digest (RFC 7616, SHA-256, `qop=auth`, user `admin`), sent only in answer to a challenge; weaker schemes are not answered. Adapted from cuemix-web's plug client.

### Lock screen (Media Session)

The music plays on the server, and mobile browsers show media controls only for a page that is playing media. While MPD plays, the page therefore loops silence (`/silence.wav`) in an `<audio>` element. The browser may refuse until the first tap on the page; the next tap retries.

Play maps to the player's Play; pause and stop both map to Pause. Next and previous go to the neighbouring favourite (wrapping) while a favourite radio is current, otherwise to the queue. There are no `seekforward`/`seekbackward` handlers: iOS draws +-10 s buttons instead of the track buttons when they exist. Library tracks still seek through `seekto`.

The Media Session API has a fixed list of actions, none for volume or a custom button, so room volume and power cannot be on the lock screen (see USER-GUIDE, "Lock screen"). The code uses `Reflect` calls because the web-sys Media Session types are behind its unstable-API flag.

### Commands from a woken phone

A phone that was locked may hand the page back with its socket closed, or open but dead. Lock screen and headset commands go through `Conn::deliver`: if the send fails, or no `Ack` arrives within 2.5 s, the command is queued, the socket is replaced at once (skipping the backoff) and the command is sent again after the next `Welcome`. Queued commands older than 20 s are dropped.

### Room knob curve

The volume curve of cuemix-web's Monitor and Phones knobs, ported from its `frontend/src/lib/fader.ts` (`volKnobToNorm` / `volKnobFromNorm`): the trim taper, stretched so that the -100 dB floor sits at the start of the arc. Most of the travel goes to the top 40 dB, where listening levels are. The unit tests hold values taken from cuemix-web.

### Service worker

`scripts/gen-sw.sh` writes `dist/sw.js` from the template, filling in a build hash over every shipped file and the asset list, so the bytes of `sw.js` change whenever any asset does and the browser installs the new worker. The worker precaches the whole shell in a cache named after the build and answers assets cache-first. Navigations are network-first with a 1.5 s timeout, falling back to the precached `index.html`, so a rebuild shows on the very next reload. A new worker skips waiting, claims open pages and deletes the old cache. `/api`, `/api/*` and `/ws` are never intercepted.

### Budget harness

Run with Node 22: `TONEARM_BIN=/path/to/tonearm npm --prefix e2e ci`, `npx --prefix e2e playwright install --with-deps chromium`, then `TONEARM_BIN=/path/to/tonearm npm --prefix e2e run budgets`. `TONEARM_WSL` runs a Linux binary from a Windows host. Without `TONEARM_BIN` the built interface is served statically and tests that need `/ws` are skipped.

Profile and budgets live in `e2e/budgets.json`: 4x CPU slowdown, 20 Mbit/s, 20 ms latency; timings are the median of 5 runs against budget x 1.2. "Skeleton painted" is First Contentful Paint (or the `ta:skeleton` mark). The app also sets `ta:swap-start`, `ta:mounted`, the `ta:swap` measure, `ta:interactive` and `ta:library`. axe-core checks run in the same file.

## Licences

Tonearm is MIT licensed. MPD (GPL) is a separate program reached over a socket.
Dependencies must be compatible with that; `deny.toml` enforces an allowlist of licences.
