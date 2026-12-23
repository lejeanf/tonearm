# Roadmap

What Tonearm does today is in the [user guide](USER-GUIDE.md); what changed in each release is
in the [changelog](../CHANGELOG.md). Versions and order are indicative.

## Ahead

| Milestone | Content | Done when |
|---|---|---|
| **M8**, quality upgrades | An "upgradeable" filter, guided import, two approvals, A/B comparison, revert, playlist remapping. Nothing of yours is replaced without an approval. | One upgrade is compared, replaced and reverted. |
| **M10**, measure and polish, then **v1.0** | Profile on real data, adopt deferred performance ideas only where numbers justify them, PWA polish, a final accessibility pass. | Every performance budget is met on a phone and in CI. |

## On hold and archived

- **Podcasts:** on hold.
- **AutoDJ:** archived; not planned.

## Not in v1

Exposing MPD to other clients, several zones, user accounts, scripting, access from the
internet. Later ideas: smart playlists, jukebox, play counts, lyrics, sleep timer, more CPU
targets, a .deb package.

## Quality gates (every release)

CI green; independent review of the diff, with a security review of anything network facing;
docs and changelog updated. The MPD protocol parser and the Lidarr JSON parsing are fuzzed
(`fuzz/README.md`).
