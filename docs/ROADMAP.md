# Roadmap

Milestones are small and each ends with something demonstrated, not just merged. Versions
are indicative.

| # | Milestone | Content | Done when |
|---|---|---|---|
| **M0** | Foundation and spikes | Workspace, CI, security checks, release pipeline dry run, config and logging, `/api/health`, phone-first shell, PWA manifest and service worker, skeleton-to-app mount, measurements (bundle size, lazy loading, mount timing). A design preview of every screen with sample data. A first installer for a test container ([DEPLOYMENT.md](DEPLOYMENT.md)). | CI is green on an empty app. A dry-run release verifies against its signing key. Budgets are set from measured baselines. The interface framework is confirmed. The shell installs as a PWA. |
| **T1** | cuemix-web service token | **Not needed:** cuemix-web 0.10.0 already accepts server-side clients without a token (no `Origin` header, an allowed `Host`). The room link ships with a Tonearm milestone instead. | Tonearm sets room volume and power through cuemix-web (see Architecture, "Room audio"). |
| **M1** | MPD core and player | MPD client (idle and pool), engine, WebSocket snapshot and patches, player, queue, activity log, Media Session. | An album plays gaplessly; after an MPD restart the interface reconnects with the queue intact. |
| **M2** | Library, then **v0.1.0** | Index (server and disk snapshot), browser copy, A-Z, search, thumbnails, missing and low-resolution cover detection, scale test. First signed release and updater. | The real library browses and searches within budget. A release installs through the updater and a deliberately bad update rolls back. |
| **M3** | Music interface | Artists, album grid, tracks, actions, fixed-size virtual lists, phone and desktop layouts. | Scroll and tap budgets pass in CI and on a phone. |
| **M7** | Cover finder | ID, name, optional keys, own search, URL, upload with crop; review screen, bulk job, wanted list, `cover.jpg` writes. | Every album without a cover ends up with one, on the wanted list, or marked as having none. |
| **M4** | Playlists (implemented, unreleased) | Browse, create, edit, reorder, add from anywhere. MPD stored playlists end to end: list, open, play, shuffle, play from a track, create, rename, delete, reorder, remove, add from albums, artists, tracks, the queue and the current track; pushed to every device. | Existing playlists appear and play; a round trip passes end to end (`tests/playlists.rs`, `e2e/playlists.spec.ts`). |
| **M5** | Radios | Favourites, one-time import from another MPD interface, radio-browser, logo proxy, SSRF guard, privacy setting. | Imported favourites play; a URL on the local network is refused. |
| **M6** | Settings, room, deploy, then **v0.5.0** | Simple volume view, advanced settings, update screen, final setup script, switch-back rehearsal. | Volume and power drive the room; the previous setup can be switched back to within minutes. |
| **S1** | Spike: Lidarr behaviour | Record real API responses for requests, imports, rejections and upgrades. | A short written result per open question; mocks built from the recordings. |
| **M8** | Requests and upgrades | Requests and the import gate, guided import, "upgradeable" filter, two approvals, A/B comparison, revert, playlist remapping. | A real album goes from request to imported; one upgrade is compared, replaced and reverted. |
| **M9** | Automations | Rule engine and editor, Shelly devices (added by address, tested, live power reading), power, switch, time and playback triggers, the coffee scenario, dry run. Discovery on the network was dropped. | A scripted trigger starts the right playlist once a day and logs why it skipped a repeat. |
| **M10** | Measure and polish, then **v1.0** | Profile on real data; adopt the deferred performance ideas only where numbers justify them; PWA polish; final accessibility pass. | Every performance budget is met on a phone and in CI. |

## Not in v1

Exposing MPD to other clients, several zones, user accounts, scripting, access from the
internet. Later ideas: smart playlists, jukebox, ratings and play counts, lyrics, sleep
timer, more CPU targets, a .deb package.

## Quality gates (every milestone)

CI green; independent review of the diff, with a security review of anything network
facing; the exit criteria demonstrated; docs and changelog updated.

## Fuzzing

Fuzzing is not part of M0. It starts in M1 with the MPD protocol parser (`cargo-fuzz`, short
runs on pull requests and longer nightly runs) and extends to the Lidarr JSON parsing in M8.
