# Security policy

## Reporting a vulnerability

Please report it **privately** through GitHub: *Security* tab, *Report a vulnerability*
(a private security advisory on this repository). Do not open a public issue for a
vulnerability. Expect an acknowledgement within a few days; this is a small project
maintained in spare time.

Include the version (`/api/health` reports it), what you did and what happened.

## Supported versions

The latest release is the supported one:
fixes land there and are delivered through the signed updater.

## Threat model

Tonearm is built for a **trusted home network**. It is not meant to be exposed to the
internet, and it has no user accounts. What it defends against:

- other devices on the same network or web pages in a browser on that network
  (host and origin checks, strict content security policy, request limits, an optional
  admin token with a pairing link);
- a compromised dependency or a malformed input reaching the file system (the server runs
  as an unprivileged user in a systemd sandbox, and writes only where it is told to;
  paths are canonicalised and image uploads are bounded and re-encoded);
- a cover write that escapes the music root (the album folder is canonicalised, opened
  without following symlinks and checked again once open; `cover.jpg` is replaced by an
  atomic rename and only ever holds a JPEG the server encoded itself);
- a tag write or rename that leaves the music root or destroys music (paths are checked
  against the canonical root, links to elsewhere are refused, nothing is overwritten or deleted,
  and every batch is logged so it can be undone; the browser names albums, never paths);
- losing music while clearing duplicates (only copies with the same audio can be moved, after
  a confirmation, to a hidden folder in the music root, never the copy that is kept; only the
  files listed there can be deleted for good, after another confirmation);
- losing music by removing an album (after a confirmation it is only moved to a hidden folder
  in the music root, the browser naming the album, never a path; it is deleted only when the
  trash is emptied, after another confirmation);
- server-side request forgery through pasted radio or cover URLs and the cover sources
  (http(s) only, local addresses refused unless allowlisted, redirects checked at every hop);
- leaking who you are to outside services (cover and logo lookups go out from the server
  with a generic client name and no personal details; optional API keys are write-only);
- tampered updates (release files are signed with minisign and checked against a pinned
  public key and a SHA-256 sum before anything is installed, with automatic rollback).
  The unprivileged server downloads and checks a release; a separate root helper
  (`tonearm-update.service`) checks it again before swapping the binary, so a compromised
  server can at most ask for another **signed** release or for the kept previous one.
  Downgrades are possible on purpose (Roll back, or installing an older listed release),
  but only to versions signed with the same key; with the admin token on, only a paired
  device can ask for either;
- a compromised server reaching the sound cards (it has no device access at all). The volume
  of a second sound card is turned by `tonearm-mixer@.service`, started per connection by
  `tonearm-mixer.socket` (only the `tonearm` group may connect): a dynamic user in the `audio`
  group that may open only the ALSA character devices, with no network, no capabilities and a
  read-only system. It reads one request a line (`get`, `set`, `switch`, and `probe`, which the root helper
  uses to learn a card's control, so that no other unit opens a card, and which checks the name
  it is given before writing it into `mpd.conf`) and checks every word:
  a card number or id of a card that exists, a level from 0 to 100; everything else is refused.
  The server's own sandbox is unchanged, and the request needs a paired device when the admin
  token is on.

What it does not defend against: an attacker with access to the host, or anyone you give
the admin token to. MPD is reached over a local unix socket only and is never exposed.

## What leaves your server

Tonearm has no accounts, no telemetry, and sends nothing to its authors. Your server does
ask other services for some things; each of them sees your public IP address and the client
name `Tonearm/<version>` with the project's address. Your browser talks only to your server,
except for links you follow.

| When | Goes to | What is sent | Default and how to stop it |
|---|---|---|---|
| Running the installer | GitHub; your distribution's package mirrors | A request for the release files and packages | Only when you run it |
| Checking for a new release | GitHub | A request for the list of releases; installing one downloads it | On, daily. **Settings > Advanced > Updates** |
| Searching for album covers (when you ask, and a weekly retry of the Wanted list) | MusicBrainz, Cover Art Archive (Internet Archive) | Artist and album names, MusicBrainz ids | Only on request. `cover_sources = false` under `[library]` |
| The same, with a key you added | fanart.tv, Discogs, Last.fm | Artist and album names or ids, your key | Off until you add a key |
| The same, with a [source the admin added](docs/ARCHITECTURE.md#custom-cover-sources) | The hosts that source names | Artist and album names | Off until a file is in `cover-sources/` |
| Looking for artist photos (in the background) | Your Lidarr; fanart.tv with a key | Artist names to your Lidarr; MusicBrainz artist ids to fanart.tv | On. **Settings > Advanced > Cover sources**, or `cover_sources = false` |
| Looking up tags (**Tags & names**) | MusicBrainz | Artist, album and track-list details of the albums you look up | Only on request |
| Searching in **Requests** (needs Lidarr) | Your Lidarr; MusicBrainz | What you type, MusicBrainz ids of the artists and labels shown | Only when you search |
| **Find the rest** of an album (needs Lidarr) | Your Lidarr; MusicBrainz | To Lidarr: the album's release group id, or its artist and title; to MusicBrainz: the release id from your files, or the release group id | Only when you open the page, once |
| Album covers in **Requests** | Cover Art Archive, Internet Archive, fanart.tv, Lidarr's image cache | The cover's address | With Lidarr set up |
| **You might like** (needs Lidarr) | MusicBrainz, ListenBrainz | MusicBrainz ids of your artists | On. Two switches under **Settings > Advanced > Requests (Lidarr)** |
| **Follow artist links** (in the background, for the radio mix) | MusicBrainz, ListenBrainz | MusicBrainz ids of your artists | Off. **Settings > Playback** |
| A link you give in **Requests** | The host of a file or zip address; for a torrent link, whatever your Lidarr does with it; for a Soulseek folder, your slskd | A request for the file | Only when you give a link |
| **Find elsewhere** in Requests | Bandcamp or Qobuz, from your browser | The artist and album name | Only when you follow the link |
| Searching in **Podcasts** or subscribing | Podcast Index (api.podcastindex.org) | The search words or the show's directory id, and your Podcast Index key, signed with the secret (the secret itself is not sent) | Only when you search or subscribe, and only with a key. Remove the key in **Settings > Advanced > Podcasts** |
| Opening a subscribed show, **Download** in **Podcasts** | The show's feed host, and the host of each episode you download (after any redirects) | A request for the feed or the audio file, with the Tonearm name; your key is not sent | Only when you open a show or tap **Download** |
| Station search and pasted addresses | radio-browser; the host you pasted | The search text and filters, or the address | Only on request. Nothing about what you play is reported |
| Station logos | The logo's host and the station's website | A request for the picture | For favourites that have a logo or website |
| Playing a station | The station (MPD connects to it) | What any radio player sends | Only when you play it |

Lidarr, slskd, cuemix-web and smart plugs are your own devices on your network; what Lidarr then
asks the internet is set in Lidarr.

## Releases and supply chain

- Release binaries are built in GitHub Actions from a tagged commit and signed in a
  protected environment that needs the maintainer's approval. The public key is
  `deploy/minisign.pub`; verify with `minisign -V -p deploy/minisign.pub -m <file>`.
- Every workflow action is pinned to a commit SHA. CI runs `cargo audit`, `cargo deny`
  (advisories, licences, sources), CodeQL, dependency review and gitleaks, weekly as well
  (CodeQL for Rust on `main` and weekly, not on pull requests).
- `Cargo.lock` is committed and builds use `--locked`.

## Checks on the repository

`scripts/check-private-ips.sh` (needs bash, git and GNU `grep -P`) fails on a private network
detail in a tracked or new file:

- an IPv4 address in the private, CGNAT (Tailscale) or link-local ranges, or an IPv6 link-local
  or unique-local address;
- an internal host name (`.lan`, `.internal`, `.home.arpa` and the like; `.local` names are not
  checked, as they cannot be told from code);
- a user's home directory, except generic names and placeholders;
- a Proxmox container or VM id.

Documentation addresses (`192.0.2.x`, `198.51.100.x`, `203.0.113.x`), loopback, `0.0.0.0` and
names with an `example` label pass.

False positives go in `.private-ip-allowlist`, one `<path-glob>|<exact match>` per line. The
list stays short, and each group of entries has its reason here:

| Entries | Reason |
|---|---|
| `web/server.rs` | A test that the server refuses an IPv6 link-local `Host` header. |
| `net/ssrf.rs` | Test vectors of the SSRF guard: reserved ranges and made-up local names it must refuse. |
| `tonearm-proto/src/validate.rs`, `settings.rs`, `docs/ARCHITECTURE.md` | Tests and documentation of the rule that refuses link-local and similar addresses as a room address. |
| `scripts/test-cuemix-url.sh` | The same rule, for the installer. |

`.gitleaks.toml` keeps gitleaks' own secret rules and adds one for private IPv4 addresses. It
allows the release public key (`generic-api-key` flags it for its entropy), and relaxes only the
address rule for the test files that need real private-range literals; every secret rule still
scans them. Keep that list in step with `.private-ip-allowlist`.
