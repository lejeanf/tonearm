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
   room/       cuemix-web API client (scoped service token)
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
temporary limit of 388 KB next to the 121.5 KB target; rarely used screens move into lazy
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

Tonearm is MIT OR Apache-2.0. MPD (GPL) is a separate program reached over a socket.
Dependencies must be compatible with that; `deny.toml` enforces an allowlist of licences.
