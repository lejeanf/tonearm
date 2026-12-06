# Architecture

Tonearm is a web interface and a small server in front of an MPD daemon. This document is
the public overview; the code is the reference.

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
   playlists/  MPD stored playlists
   radio/      favourites, radio-browser directory, logo proxy
   requests/   Lidarr: requests, import gate, approval-based upgrades
   room/       cuemix-web link: one WebSocket mirror plus short HTTP commands (no token)
   automation/ triggers -> conditions -> actions
   activity/   persisted, structured log, pushed to clients
   web/        server, hardening, admin token, health and update endpoints
        |  unix socket only (no TCP), password
        v
 mpd  (distribution package + hardening drop-in): reads the music share, plays through ALSA
```

At the end of M0 the server has `web/` (hardening, admin token, health, the WebSocket
hello) and serves the complete interface as a **design preview with sample data**, marked
by an orange "Preview" pill. The rest of the server arrives milestone by milestone
([ROADMAP.md](ROADMAP.md)) and replaces the sample data screen by screen.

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
  saved (`http://host[:port]`, no path, query or credentials; plain http only; the only TLS
  in the binary is the logo fetch). An address saved from the interface may not name this machine
  (loopback, `localhost`), the unspecified address, link-local (169.254/16, fe80::/10) or
  multicast space, checked on the literal and again on what a name resolves to, and the
  server connects to the address it checked; private LAN ranges are allowed. Only the
  operator's own address (`config.toml`, `TONEARM_CUEMIX_URL`) may be local. Clients are
  only told "Can't reach it"; the detail goes to the journal, so a saved address cannot be
  used to probe the network. Level and power writes are coalesced per channel (at most four
  writes in flight), and a power change always follows the level writes of its channel.

### Settings store

`settings.json` in the state directory holds the settings changed from the interface: a flat
object written atomically with mode 0600 (it holds no secrets; those stay in `secrets.json`).
The first key is `room.cuemix_url`. Its default comes from `[room] cuemix_url` in
`config.toml` or `TONEARM_CUEMIX_URL`; a value saved from the interface wins, and an empty
saved value switches the room off. A change is validated by the server (the interface runs
the same check from `tonearm-proto`), saved, applied live (the room link reconnects) and
broadcast as `ServerMsg::Settings` to every client.

## Cover finder

`covers/` (M7) finds and writes album covers; `web/covers_api.rs` is its HTTP face
(`/api/covers…`, admin-gated) and the WebSocket pushes `cover_status` (counts, the bulk job,
a revision the page refetches on) and `cover_search` (candidates as they arrive).

- **Library interface.** The finder does not read the library itself: it asks an
  `AlbumSource` (`covers/album.rs`) for an album (`album(id)` with its folder relative to the
  music root, its tags, MusicBrainz ids and current cover size), for the albums that need a
  cover (`albums_missing_covers()`), and tells it when a cover changed (`cover_changed(id)`,
  so the library can refresh its thumbnail). Until the M2 library implements it, a small
  folder scan (`FolderScan`: audio files and `cover|folder|front.jpg/png`, every 10 minutes)
  stands in; `WebConfig::albums` takes the real one.
- **Search.** Step 1, by MusicBrainz release id: the Cover Art Archive's release, then its
  release group. Step 2, by name: a MusicBrainz release-group search (Lucene-escaped, results
  filtered by name), Deezer and iTunes. Step 3, only with a key: fanart.tv (needs the release
  group), Discogs, Last.fm. A step runs only when the previous ones found nothing of at least
  500 px that beats the current cover. Results are ranked: by id, exact title, size, source.
- **Fetching.** `net::Fetcher` is the only HTTP client: every hop is checked by the SSRF guard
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
  `<state>/covers.json`; Wanted albums are searched again weekly and what is found becomes a
  suggestion, never a write.
- **Keys** (fanart.tv, Discogs, Last.fm) are secrets: `secrets.json` (0600) or systemd
  credentials, write-only toward clients (`GET /api/covers/keys` says only whether each is
  set), sent in headers where the service allows it and redacted from every error text.

## Deployment

One binary, one hardened systemd unit, a config file and a state directory. The first
installer creates a separate Proxmox VE container for testing; see
[DEPLOYMENT.md](DEPLOYMENT.md).

## Workspace

| Crate | Role |
|---|---|
| `crates/tonearm` | The server. Embeds the built interface (`TONEARM_UI_DIST`). |
| `crates/tonearm-ui` | The Leptos interface, built by trunk to WASM. |
| `crates/tonearm-proto` | Wire types shared by both: messages, commands, protocol version. |
| `e2e/` | Playwright tests and performance budgets; development only, never shipped. |
| `spikes/` | Throw-away measurement apps; excluded from the workspace. |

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
3. Fixed sizes for rows, tiles and covers, so nothing jumps.
4. The whole artist/album catalogue lives in the browser.
5. Small payloads: precompressed assets, system fonts, no web fonts.
6. Optimistic UI: taps respond within a frame; the next server event corrects them.

The budgets are enforced in CI (`make budgets`): headless Chromium with a 4x CPU slowdown
and a 20 Mbit/s, 20 ms network, on a generated library of 3,000 albums and 40,000 tracks.
The WASM size budget is a measured baseline plus 15 percent (brotli). The design preview
builds every screen into one bundle (about 337 KB), so `e2e/budgets.json` holds a
temporary limit of 410 KB next to the 121.5 KB target; rarely used screens move into lazy
chunks as their real code lands, and the target comes back in M3.

## Security model

Summary; the policy is in [SECURITY.md](../SECURITY.md).

- **Network:** host allowlist and origin check on the WebSocket and API; a strict content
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
  sources, Lidarr, cuemix-web). Pasted URLs pass an SSRF guard (http(s), no local
  addresses unless allowlisted, redirects checked at each hop) before anything uses them.
  Cover sources and pasted cover addresses go through the same client (`net/`, see Cover
  finder), as do station logos. Station logos (`radio/logo.rs`): the
  name is resolved, every answer must be public, the connection goes to that address, there
  are no redirects, a 10 s limit and a 512 KB cap, and only PNG, JPEG, WebP and GIF pass,
  judged by their first bytes. They are cached in `<state>/radio-logos/` and served from
  `/api/radio/logo/{id}` (`nosniff`, long cache keyed by `?v=`), so the page's
  `img-src 'self' data:` never needs a third party. `net::Fetcher` is the only HTTPS client
  the binary has (rustls with `ring`, root list compiled in).
- **systemd sandbox:** no capabilities, no devices (MPD owns the sound card), a syscall
  filter, restricted address families, no writable-and-executable memory.
  See `deploy/tonearm.service`.
- **Secrets:** entered in the interface, write-only toward clients, stored with mode 0600
  (or provisioned with systemd credentials), never logged or exported.
- **Supply chain:** signed releases, pinned CI actions, `cargo deny` and `cargo audit`,
  gitleaks, a check that no private network details are committed.

## Configuration and state

- Config: `/etc/tonearm/config.toml`, written once from an example and never overwritten;
  `TONEARM_*` environment variables override it.
- State: `/var/lib/tonearm/` (settings, favourites, rules, secrets, activity log, index
  snapshot, rebuildable thumbnail cache).
- Logs: `tracing` to journald, one structured line per event; `RUST_LOG` sets the level.
- `/api/health` is used by the updater and by reverse proxies.

## Licences

Tonearm is MIT licensed. MPD (GPL) is a separate program reached over a socket.
Dependencies must be compatible with that; `deny.toml` enforces an allowlist of licences.
