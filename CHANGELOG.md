# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). The workspace version in `Cargo.toml` must match
the release tag (`v<version>`); the release workflow refuses a mismatch. Version `0.0.0`
means nothing has been released yet.

## [Unreleased]

Milestone M0: foundation. Nothing here is released.

### Added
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
