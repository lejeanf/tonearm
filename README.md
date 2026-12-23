# Tonearm

A fast, self-hosted web interface for an [MPD](https://www.musicpd.org/)-based home music
setup, written in Rust.

What is still to come: [docs/ROADMAP.md](docs/ROADMAP.md).

<p>
  <img src="docs/images/radios-favourites.png" alt="Radio favourites" width="240">
  <img src="docs/images/music-album.png" alt="An album with its tracks" width="240">
  <img src="docs/images/player.png" alt="The full player" width="240">
</p>

The pictures show made-up music. A tour of every screen is in the
[user guide](docs/USER-GUIDE.md).

## What it is for

Tonearm is the music interface for one household's MPD server: phone first, desktop as
well, and light enough to feel instant.

Radios, a library with search, playlists, queue and player, covers and artist pictures, tag
and duplicate tidying, likes and a trash, requests through [Lidarr](https://lidarr.audio/),
room volume through [cuemix-web](https://github.com/lejeanf/cuemix-web), automations, and
signed updates, all in one static binary. Every screen is in the
[user guide](docs/USER-GUIDE.md).

It is built, tested, released and updated the way cuemix-web is. Home network only:
Tonearm is not meant to face the internet (see [SECURITY.md](SECURITY.md)).

Tonearm is not affiliated with myMPD and copies no code from it. MPD itself is a separate
program that Tonearm talks to over a local socket; Tonearm neither links nor ships it.

## How it is built

| Part | Technology |
|---|---|
| Server | Rust, axum, tokio; one static x86_64 musl binary |
| Interface | Leptos (client-side rendered, compiled to WebAssembly by [trunk](https://trunkrs.dev/)), embedded in the binary |
| Wire format | JSON over one WebSocket plus a small REST API; types shared in `crates/tonearm-proto` |
| Playback | MPD, reached over its unix socket |

More in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Documentation

- [User guide](docs/USER-GUIDE.md): how the app looks and works, with screenshots.
- [Install](docs/INSTALL.md): on any Linux machine with systemd, one guided script.
- [Deployment](docs/DEPLOYMENT.md): in a Proxmox container.
- [Development](docs/DEVELOPMENT.md): a throwaway local instance per branch or worktree.
- [Architecture](docs/ARCHITECTURE.md), [design guidelines](docs/DESIGN-GUIDELINES.md) and
  [roadmap](docs/ROADMAP.md).

## Building

Rust 1.89 or newer; `make help` lists the targets. Requirements and commands:
[docs/DEVELOPMENT.md](docs/DEVELOPMENT.md#build).

## Releases

Releases are signed with [minisign](https://jedisct1.github.io/minisign/); the public key
is `deploy/minisign.pub`. How a release is made: [docs/RELEASING.md](docs/RELEASING.md).

## Contributing and security

[CONTRIBUTING.md](CONTRIBUTING.md) is short. Report vulnerabilities privately, as
described in [SECURITY.md](SECURITY.md).

## Legal

Tonearm hosts, provides and downloads no music. It plays the files you point it at, and a
request is passed to **your own** Lidarr, which does whatever you configured it to do. Only
download and share music you have the right to; what is allowed depends on where you live.

Album covers, artist photos and station logos belong to their owners. Tonearm fetches them
to show them in your own library, on your own server.

Tonearm is not affiliated with, endorsed by or sponsored by MusicBrainz, the Cover Art
Archive, ListenBrainz, radio-browser, Lidarr, fanart.tv, Discogs or Last.fm. Their names are
theirs. When you add an API key for one of them, its terms apply to you.

What the server sends to these services, and how to switch it off:
[SECURITY.md](SECURITY.md#what-leaves-your-server).

### Credits

- [MusicBrainz](https://musicbrainz.org/): music data. Its core data is
  [CC0](https://creativecommons.org/publicdomain/zero/1.0/); genres and tags, which **Tags &
  names** can write into your files, are
  [CC BY-NC-SA 3.0](https://creativecommons.org/licenses/by-nc-sa/3.0/) (non-commercial).
- [Cover Art Archive](https://coverartarchive.org/): album covers.
- [ListenBrainz](https://listenbrainz.org/): similar artists.
- [radio-browser](https://www.radio-browser.info/): the station directory.
- [fanart.tv](https://fanart.tv/), [Discogs](https://www.discogs.com/) and
  [Last.fm](https://www.last.fm/): pictures, only with a key you add.
- [Lucide](https://lucide.dev/): icons (ISC).

## Licence

[MIT](LICENSE). Unless you state otherwise, any contribution you submit for inclusion is
licensed the same way, without additional terms. The binary also contains third-party
software under its own licences: [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt), also
attached to each release and served by the app (**Settings > Advanced > About**).
