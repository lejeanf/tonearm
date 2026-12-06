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

## Deployment

One binary, one hardened systemd unit, a config file and a state directory. The first
installer creates a separate Proxmox VE container for testing; see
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

`net.rs` is the one HTTP(S) GET client (rustls), shared by the updater and station logos.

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
  folders. The path is canonicalised and must stay under the music root, the image is
  decoded and re-encoded by the server, is size-capped, and is written by atomic rename.
  Uploads are limited before decoding and accepted by content type, not file name.
- **Outbound requests:** only to the services the features need (radio directory, cover
  sources, Lidarr, cuemix-web). Pasted URLs pass an SSRF guard (http(s), no local
  addresses unless allowlisted, redirects checked at each hop) before anything uses them.
  Station logos are the one image the server fetches for the browser (`radio/logo.rs`): the
  name is resolved, every answer must be public, the connection goes to that address, there
  are no redirects, a 10 s limit and a 512 KB cap, and only PNG, JPEG, WebP and GIF pass,
  judged by their first bytes. They are cached in `<state>/radio-logos/` and served from
  `/api/radio/logo/{id}` (`nosniff`, long cache keyed by `?v=`), so the page's
  `img-src 'self' data:` never needs a third party. The updater talks to
  `api.github.com` and follows downloads only to GitHub's hosts. Both use `net.rs` (rustls
  with `ring`, root list compiled in).
- **Updates:** signed with minisign and checked twice: by the server before staging and by
  the root helper before installing, each against the pinned key. The server never gains a
  privilege: it can only ask, through a file, for a signed version to be installed or for
  the kept one to come back.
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
