# Developing Tonearm

Every working copy runs its own throwaway Tonearm: a server, a private MPD and a small sample
library, all under your home directory. Nothing is shared, so several branches, worktrees or
Claude sessions can run side by side without overwriting each other's binary. Test here first.
The Proxmox test container ([DEPLOYMENT.md](DEPLOYMENT.md)) is for what only real hardware or
the real installation can show: the sound card, the real music share, the Shelly plug, the
installer, and release candidates.

## Requirements

- Linux or WSL, Rust 1.88+, `trunk` (`cargo install trunk --locked`) and the
  `wasm32-unknown-unknown` target.
- `python3` and `curl`.
- MPD 0.23 or newer. Either install it (`mpd` on `PATH`), or point `MPD_BIN` at a binary. For an
  extracted copy that is not installed, also set `MPD_LIBRARY_PATH` to the colon-separated
  directories that hold its shared libraries. MPD is never started as a system service.

## Run an instance

```sh
scripts/dev-instance.sh up            # named after the current branch (or the folder)
scripts/dev-instance.sh up my-test    # an explicit name
scripts/dev-instance.sh status        # every instance, its port and state
scripts/dev-instance.sh logs [NAME] [-f]
scripts/dev-instance.sh down [NAME]   # stops server and MPD; safe to repeat
scripts/dev-instance.sh down NAME --purge   # also deletes the instance directory
```

`up` builds the interface with trunk and the server with cargo, then starts MPD and the server
in the background and prints the URL. The server listens on `127.0.0.1` only. Each worktree has
its own cargo target directory under `${XDG_CACHE_HOME:-~/.cache}/tonearm-dev/target`, so
worktrees do not rebuild each other's work. Running `up` again rebuilds and restarts the server
and leaves MPD running.

| Option | Effect |
| --- | --- |
| `--no-build` | Reuse the binary of the last `up` of this instance. |
| `--port N` | Use this port. Otherwise a stable port in 18100-18999 is derived from the name; `up` refuses to start when it is taken, so pass `--port` then. |
| `--music DIR` | Use a real library instead of the samples (see below). |
| `--cuemix URL` | Room address, for example `http://192.0.2.20:8080`. Remembered for the instance. |
| `--httpd` | MPD plays to an HTTP stream (FLAC) at port + 1000 instead of the silent output, so you can listen. |
| `--host ADDR` | Bind address, default `127.0.0.1`. |
| `--messy` | Add sample albums with missing tags and bad names, for Tags & names (new sample libraries only). |
| `--online-covers` | With `--music`: let the cover finder ask the online sources (off by default). |

Instance data lives in `${XDG_STATE_HOME:-~/.local/state}/tonearm-dev/<name>/`: `mpd.conf`,
the MPD database, `state/` (the server's state dir), `tonearm.log`, `mpd.log`, pid files and
the sample library in `music/`. Names are reduced to letters, digits, `.`, `_` and `-`
(`feat/x` becomes `feat-x`).

## The sample library

`scripts/dev-samples.py` writes 30 short tagged FLAC files on the first `up` and caches them in
the instance directory; nothing is committed. It covers several artists and albums, a
compilation (album artist "Various Artists"), albums with and without `cover.jpg`, a two-disc
album, a track that exists twice (same title, artist and audio, on two albums) and
non-Latin and accented names. Delete `music/.generated` to regenerate.

## A real library

```sh
scripts/dev-instance.sh up --music /path/to/music
```

MPD indexes that folder, which it only reads. The instance turns the online cover lookups off;
`--online-covers` turns them on, to test the cover finder against the real sources. Tonearm
can still write `cover.jpg` into an album folder when you upload or pick a cover in the
interface, so use a copy of the library when you test that. A large library takes MPD a
while to index; the server answers before it is done.

## Cover coverage dry run

How many of a library's missing covers each online source would find, without writing
anything: save the cover overview of a server and run the finder's search on it.

```sh
curl -s http://127.0.0.1:PORT/api/covers > covers.json
cargo run --release -p tonearm --example cover_dry_run -- covers.json --every 4 > report.csv
```

It asks MusicBrainz, Deezer and iTunes at the finder's pace (about 5 seconds an album) and
fetches each source's best picture to check its size. `--every K` takes one album in K,
`--limit N` stops after N. The summary (the share each source finds, and the finder's first
pick) goes to stderr; the CSV has one line per album.

## Tests

`scripts/test-dev-instance.sh [BINARY]` checks port derivation, argument handling and the sample
generator. When MPD and a release binary are available it also runs a full cycle: `up
--no-build`, health, a library search, `down`. CI runs the part that needs no MPD.
