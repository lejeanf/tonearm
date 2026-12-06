# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). The workspace version in `Cargo.toml` must match
the release tag (`v<version>`); the release workflow refuses a mismatch. Version `0.0.0`
means nothing has been released yet.

## [Unreleased]

Milestones M0 (foundation) and M1 (MPD core and player). Nothing here is released.

### Updater
- **Settings > Updates** is real: the installed version, scheduled checks (6 h, 12 h, daily
  or weekly; settings `update.check`, `update.interval_h`, `update.auto_install`, saved on
  the server), **Check now**, the versions list with release notes, Latest/Previous tags
  and a beta filter, and **Install** / **Roll back**, each confirmed by a second tap and
  followed by a progress sheet (download, signature, install, restart, health check). Automatic installs
  are off by default and only take the newest stable release.
- The server lists the releases of `lejeanf/tonearm` (ETag cache, rate limits reported),
  downloads the musl binary, `SHA256SUMS` and their `.minisig` files, and verifies the
  minisign signatures (key compiled in from `deploy/minisign.pub`, or
  `/etc/tonearm/minisign.pub` while that is the placeholder) and the SHA-256 sum. Downloads
  follow redirects only to GitHub's hosts. `[update] api_url` (or `TONEARM_UPDATE_API_URL`)
  points it at a mirror or a test server.
- A root helper does the install: `tonearm update-apply`, started by the new
  `tonearm-update.path` / `tonearm-update.service` when the server writes its request. It
  verifies the release again, swaps `/usr/local/bin/tonearm` atomically, keeps the previous
  binary in `/var/lib/tonearm-update/`, restarts Tonearm and rolls back by itself when
  `/api/health` does not report the new version within 60 s.
- Update commands (`UpdateCheck`, `UpdateInstall`, `UpdateRollback`) need a paired device
  when the admin token is on. New protocol message `ServerMsg::Update` (additive).
- The installers set up the helper units and the release key, including on an upgrade
  (`linux-setup.sh --binary-only`, `proxmox-setup.sh --ctid N`).
- One HTTP(S) client (`net.rs`) now serves both station logos and the updater. New
  dependencies: `minisign-verify` (MIT) and `libc` (MIT/Apache-2.0).

### Radio now playing, logos, keyboard
- Station logos: `GET /api/radio/logo/{id}` fetches the logo of a favourite through the
  outbound-address guard (no redirects, 10 s limit, 512 KB cap, PNG/JPEG/WebP/GIF checked by
  their first bytes, SVG refused), keeps it in `<state>/radio-logos/` (atomic write) and
  serves it with `nosniff` and a year-long cache keyed by `?v=`. The content security policy
  is unchanged (`img-src 'self' data:`); a logo that cannot be fetched is a 404 and the
  interface keeps the initials. New dependencies for the HTTPS fetch: `rustls` (with the
  `ring` provider), `tokio-rustls` and `webpki-roots` (the CA list is compiled in; its
  licence, CDLA-Permissive-2.0, is allowed in `deny.toml`).
- The playing favourite is bold in the list (`aria-current`), found by matching the current
  song's address against each station's streams. Tapping it does not restart it; a paused one
  resumes.
- The now-playing bar and the full player show the station's name, the stream's own title
  (MPD `Title`, e.g. "Artist - Track") or else the genre and country, and the logo. A stream
  that is not a favourite shows MPD's `Name` tag, then the address. `Track` gains an optional
  `name` (additive).
- Space (and the media play/pause key) toggles playback from anywhere instead of pressing
  the focused button.

### M1: MPD core and player
- MPD client: async, over the unix socket (TCP for development only), one idle connection
  plus a small command pool, password, reconnect with backoff, a strict protocol parser with
  many unit tests, a `cargo-fuzz` skeleton (`fuzz/`, outside the workspace) and a stand-in
  MPD (`fake_mpd` example) used by the integration and browser tests.
- Engine: mirrors MPD's status, current song, options and queue (versioned `plchanges`
  patches); a snapshot and patches go to every WebSocket client; play, pause, next,
  previous, seek, queue move/remove/clear, play from here, save as playlist and options are
  acknowledged per command; the Activity log keeps the last 1000 entries in memory and in
  the state directory; `/api/health` reports MPD (`degraded` while it is away).
- Interface: the now-playing bar, full player and Queue page use the live state with
  optimistic taps corrected by the next event; Media Session (lock screen, headset buttons);
  a thin "Reconnecting to player" strip. Library, Radios and Settings stay sample data.
- Installer: MPD with a hardened drop-in, a generated password handed over as a systemd
  credential, the music share as a Proxmox mount point (read-only for MPD) with 1:1 id
  mapping and a check of `/etc/subuid` and `/etc/subgid` that prints the lines to add, the
  sound card (`SOUND=1`), an optional hook script, and `--ctid N --configure` for an
  existing container this script created. Dry runs now say "would ..." instead of claiming
  success.

### Room audio and settings (cuemix-web)
- Room audio: the Monitors and Headphones card in Settings is live. The server keeps one
  WebSocket to your cuemix-web server (reconnects with backoff), mirrors the levels and the
  on/off and fade state, forwards level, on/off and return-level commands with their real
  outcome, and coalesces knob drags (last value wins, about 20 writes a second at most). No
  token is needed. Without an address the card shows a "Connect cuemix-web" row; while the
  server is unreachable the controls are disabled with a status line.
- Settings store: `settings.json` in the state directory (atomic, mode 0600) and the generic
  `SetSetting` command, with the "Saved" check in the interface. First key: the cuemix-web
  address (Settings, Advanced, cuemix-web; or `[room] cuemix_url`, `TONEARM_CUEMIX_URL`,
  `CUEMIX_URL` in `deploy/proxmox.env`), applied live.
- Wire protocol (still version 1, additive): `ServerMsg::Room`, `ServerMsg::Settings`,
  `Command::RoomSet`, `RoomPower`, `RoomReturnLevel` and `SetSetting`.

### M0: foundation

### Added
- Radio favourites are real: an ordered, persisted list (`radios.json` in the state
  directory, atomic writes, schema version, stable ids), shared by every device over
  `/ws` (`ServerMsg::Radios`, `Command::RadioAdd/Move/Remove/Play`). Discover's confirm
  sheet adds to it. `RadioPlay` answers "the player is not available yet" until M1.
- One-time import of myMPD favourites (`webradio_favorites.mpack`) and of `.m3u` / `.m3u8` /
  `.pls` playlists: `POST /api/radio/import/mympd` previews (nothing saved), `POST
  /api/radio/import/commit` saves the ticked stations (admin-protected when the token is
  on, size-capped, origin-checked); a sheet in Settings → Radios; and
  `tonearm import-mympd <file> [--dry-run]` for headless installs.
- Strict station validation (http/https only, no credentials in addresses, no local-network
  hosts in any spelling) and the outbound-address guard (`radio::ssrf`) for the future
  logo proxy and stream resolver. New dependency: `rmpv` (MIT) for MessagePack.
- Cargo workspace: `tonearm` (server), `tonearm-ui` (Leptos interface built by trunk),
  `tonearm-proto` (wire types shared by both).
- CI: format, clippy (server and wasm), tests, MSRV 1.88, interface build, static musl build,
  performance budgets, shellcheck, version and private-address checks.
- Security workflow: cargo audit, cargo deny (licences, bans, sources), CodeQL, dependency
  review, gitleaks; weekly as well.
- Release pipeline: automatic tag on a version bump, build of the static musl
  binary with the interface embedded, minisign signing in a protected environment, GitHub
  release; plus a dry run that signs and verifies with an ephemeral key on every change to
  the release files.
- Server: config file and `TONEARM_*` overrides, secrets file, host allowlist and origin
  checks, header and request timeouts, connection limits, optional admin token with a
  pairing link, trusted proxies, `/api/health`, WebSocket hello, the interface embedded
  with brotli/gzip variants and a hash-based content security policy.
- Interface design preview with sample data (orange "Preview" pill): Radios (favourites,
  discover, add by pasted URL), Music (artists, albums, playlists, requests with album
  selection, missing-cover finder), Queue, full player, Settings (room, collapsible
  Advanced, library root folder, updates with automatic checks, automations editor,
  Shelly devices). Settings apply at once, without Save buttons.
- PWA: manifest, app icon, service worker (network-first pages, cache-first hashed assets,
  offline start).
- First installer for a test Proxmox VE container (`deploy/proxmox-setup.sh`,
  `deploy/linux-setup.sh`) and the hardened systemd unit (`deploy/tonearm.service`).
- Documentation: architecture, roadmap, deployment, user guide, releasing, security policy.
