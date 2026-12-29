# Developing Tonearm

Every working copy runs its own throwaway Tonearm: a server, a private MPD and a small sample
library, all under your home directory. Nothing is shared, so several branches and worktrees
can run side by side without overwriting each other's binary. Test here first.
The [beta container](#beta-environment) is where a branch meets the real library on the
real network before it is merged. Production ([DEPLOYMENT.md](DEPLOYMENT.md)) is for what only
real hardware or the real installation can show: the sound card, the Shelly plug, the
installer, and releases.

## Requirements

- Linux or WSL, Rust 1.89+, `trunk` (`cargo install trunk --locked`), `wasm-split-cli`
  (`sh scripts/install-wasm-split.sh`: one pinned version, checked against its SHA-256) and the
  `wasm32-unknown-unknown` target. A `RUSTFLAGS` variable in your environment breaks the
  interface build: it replaces the flags of `.cargo/config.toml`, which also makes a newer
  toolchain keep to dependency versions compatible with Rust 1.89 when it regenerates
  `Cargo.lock`.
- `python3` and `curl`.
- `make help` lists shortcuts for the commands CI runs.
- MPD 0.23 or newer. Either install it (`mpd` on `PATH`), or point `MPD_BIN` at a binary. For an
  extracted copy that is not installed, also set `MPD_LIBRARY_PATH` to the colon-separated
  directories that hold its shared libraries. MPD is never started as a system service.

## Build

```sh
rustup target add wasm32-unknown-unknown x86_64-unknown-linux-musl
cargo install --locked trunk          # once
sh scripts/install-wasm-split.sh      # once
sudo apt install musl-tools           # once (Debian, Ubuntu, WSL Ubuntu)

make ui        # build the interface into crates/tonearm-ui/dist
make build     # build the server with the interface embedded
make musl      # the static release binary
make test      # tests of the server and the shared types
make lint      # rustfmt, clippy, shellcheck
make deny      # licences, advisories (needs cargo-deny)
make licenses  # rewrite THIRD-PARTY-LICENSES.txt after changing dependencies
```

`make musl` builds the interface with trunk, then the server for
`x86_64-unknown-linux-musl`. `file target/x86_64-unknown-linux-musl/release/tonearm` must say
`statically linked` (or `static-pie linked`): the Proxmox setup script refuses any other build.
The performance budgets (`make budgets`) run in headless Chromium through Playwright from
`e2e/`. `make release-dry-run` rehearses a signed release locally (needs `minisign`).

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
| `--online-covers` | With `--music`: let the cover finder and the artist photos ask the online sources (off by default). |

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

## Fake MPD

For the browser tests and for trying the interface without MPD or a sound card:

```sh
cargo run -p tonearm --features fake-mpd --example fake_mpd -- --socket /tmp/fake-mpd.sock
TONEARM_MPD_SOCKET=/tmp/fake-mpd.sock cargo run -p tonearm
```

It serves a made-up library and plays by counting time: nothing is decoded or heard. The server's
`mpd::fake` module is behind the `fake-mpd` feature, which the server's own tests and the fuzz
targets enable and a release build does not.

| Option | Effect |
| --- | --- |
| `--library demo` | Three small albums (default). |
| `--library duplicates` | Adds two copies, for Duplicates. |
| `--library untagged` | Adds an album of untagged files. |
| `--library managed` | For renaming with Lidarr. |
| `--library titles` | Titles that repeat the number and artist, for the tag editor. |
| `--library garbled` | UTF-16 tags read in the wrong byte order. |
| `--library swapped` | An artist `!!!`: one album without its album artist, and one album split into folders by swapped title and album tags. |
| `--library undated` | Five albums without a year and with nothing to suggest it: what Needs you asks about. |
| `--library genres` | 24 albums with genres and years, for Keep playing. |
| `--library contact` | Albums named with contact text. |
| `--library scale` or `300x4000` | A generated library: the scale budgets' (3,000 albums, 40,000 tracks), or any size. |
| `--preload N` | Tracks already in the queue (default 8). |
| `--playlist "NAME=URI\|URI"` | A stored playlist to start with (repeatable). |
| `--no-mixer` | No volume. |
| `--password PW` | Ask for a password. |

## A real library

```sh
scripts/dev-instance.sh up --music /path/to/music
```

MPD indexes that folder, which it only reads. The instance turns the online cover lookups and
artist photos off (`[library] cover_sources`); `--online-covers` turns them on, to test them
against the real sources. Tonearm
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

It asks MusicBrainz and the Cover Art Archive at the finder's pace (about 5 seconds an album) and
fetches each source's best picture to check its size. `--every K` takes one album in K,
`--limit N` stops after N. The summary (the share each source finds, and the finder's first
pick) goes to stderr; the CSV has one line per album.

## Beta environment

A second Tonearm container next to production, where any branch or pull request can be tried
on the real library, from any device at home, without touching production. It is not a
release channel: betas are unsigned local builds, pushed over SSH, and production stays on
signed releases.

| | Production | Beta |
| --- | --- | --- |
| Binary | signed releases, through the updater | any branch, PR or commit, through `scripts/beta-deploy.sh` (updater off) |
| Sound | the sound card | MPD streams MP3 320k over HTTP: `http://<beta>:8000/` (a browser, a phone, VLC). MPD opens the port on the first play after it starts, then keeps it open |
| Music share | read-write | **read-only** (`ro=1`): covers and downloads cannot be written; file operations are tried on the [test library](#test-library) |
| State | its own | its own; optionally copied once from production (never `secrets.json`) |
| SSH | none needed | root, **one key only**, no password |

The beta keeps the updater's units but replaces the command they run, so a signed release never
replaces a beta build; the unit still removes the request, so the path unit does not loop.

### Create it (once, on the Proxmox host)

`deploy/beta-ct.sh` drives `deploy/proxmox-setup.sh` with its own settings and installs the
latest release, then adds the beta-only parts. Run `--dry-run` first:

```sh
deploy/beta-ct.sh --ctid 901 --ip 192.0.2.14/24 --gateway 192.0.2.1   --hwaddr BC:24:11:00:00:01 --pubkey 'ssh-ed25519 AAAA... deploy@laptop'   --music /srv/media/music --music-uid 1000 --music-gid 1000   --hosts tonearm-beta.example.lan --proxy 192.0.2.1   --copy-from 900 --prod-ctid 900 --dry-run
```

`--copy-from` copies production's state once, at creation: everything in `/var/lib/tonearm`
and `/var/lib/mpd`, that is Tonearm's settings (with the cuemix-web and Lidarr addresses, so
the beta's room card and requests reach the real services), radios, playlists, play counts
and ratings, the library database and the caches (station logos, cover thumbnails). It never
copies `secrets.json` (API keys) or the updater's files.

Production keeps filling its caches after that copy, so a favourite whose logo production
fetched later shows only its initials on the beta. To catch up without touching the beta's
own settings, radios and playlists, add the cache files the beta lacks (`radio-logos`,
`thumbs`, `lidarr-covers`, `waveform`; services keep running, safe to repeat). These folders
only grow, and their files are named by content; `thumbs/covers.json` is the beta's own index of
its library, so it is not copied:

```bash
deploy/beta-ct.sh --ctid 901 --copy-from 900 --copy-caches --prod-ctid 900
``` `--prod-ctid`
(or `PROD_CTID`) names production so the script refuses to act on it, a second guard next to
the `tonearm-beta` tag. `--help` lists every option. A second run with the same arguments changes only what differs
and keeps the deployed binary; `--copy-state` copies production's state again,
`--destroy` deletes the container and `--reset` recreates it. Both refuse any container that
is not tagged `tonearm-beta`. Settings written to `/etc/tonearm/config.toml` at creation
(`--hosts`, `--proxy`) are not rewritten by a later run.

The key is for deploying only: a dedicated key with no passphrase, generated on the build
machine (`ssh-keygen -t ed25519 -N '' -f ~/.ssh/tonearm_beta_ed25519`), and a host entry
that uses it:

```text
Host tonearm-beta
  HostName 192.0.2.14
  User root
  IdentityFile ~/.ssh/tonearm_beta_ed25519
  IdentitiesOnly yes
```

### Deploy to it

```sh
scripts/beta-deploy.sh                 # main, from GitHub
scripts/beta-deploy.sh feat/playlists  # a branch of this checkout, as it is here
scripts/beta-deploy.sh 42              # pull request #42
scripts/beta-deploy.sh feat/a 42 feat/b   # several at once, merged onto main in this order
scripts/beta-deploy.sh --status        # what runs there now
scripts/beta-deploy.sh --rollback      # the build before the last deploy
scripts/beta-deploy.sh --build-only 42 # build only, deploy nothing
```

`--help` prints the options and settings. A worktree made by Windows git names its repository
with a Windows path, which the script translates for Linux git.

A pull request's code, its build scripts included, runs on this machine during the build
and as root on the beta: deploy only pull requests you trust.

Every ref is merged onto the latest `main` in a throwaway worktree, in the order given, so
several features can be reviewed together before they become one release PR. When two refs
conflict it stops before building, names the ref and the files, and the beta keeps what it
runs. `CHANGELOG.md` and `crates/tonearm-ui/style/app.css`, where every branch appends,
are merged by union (both sides' lines kept), set in the mirror's `info/attributes` only.
The merge commits stay in the local mirror and are never pushed.

The beta always shows what it runs. The server is compiled with `TONEARM_BETA_BUILD` (for
example `main@7c5d545 + feat/a@1a2b3c4 + PR#42@5d6e7f8`), which it sends to the interface: a
**Beta** pill in the header (its tooltip lists the refs; it opens Settings) and a "Beta build"
row under Settings > Server. `/var/lib/tonearm/beta-build.txt` on the beta has the same, with
the full commit ids and the build time. Releases never set it, so they show neither.
Pages already open on the beta reload by themselves after a deploy that changed the
interface, as after an update (see ARCHITECTURE.md, "Performance rules").

It builds the result the way a release is built (`trunk build --release`, then the static
`x86_64-unknown-linux-musl` server with the interface embedded) in a temporary worktree of a
mirror under `~/.cache/tonearm-beta`, with one cargo target directory for every build. The
built interface is kept for the five latest versions of its sources (`crates/tonearm-ui`,
`crates/tonearm-proto`, `Cargo.toml`, `Cargo.lock`), so a server-only change skips trunk.
With a warm cache a build takes about 1.5 min, or 2.5 min when the interface changed: the
release profile (LTO, one codegen unit) is most of it. The first build takes about 4 min. It then
copies the binary to the beta, keeps the running one as `tonearm.prev`, restarts the service
and checks `/api/health`. If the new build does not answer within 30 s, the previous one is
put back. At the end it prints the version, the commit and the URL. It refuses a machine
without `/etc/tonearm/beta`, so it cannot reach production by mistake. Only the binary
changes: a branch that changes the installer (`deploy/`) needs `beta-ct.sh` run again from
that branch.

Settings go in `~/.config/tonearm-beta.env`: `BETA_SSH` (default `tonearm-beta`, the host
entry above), `BETA_URL` (the address printed at the end), `BETA_REPO` (default
`lejeanf/tonearm`).

### Test library

The real share is read-only on the beta, so moving to the trash, restoring, emptying it and
writing tags are tried on a generated library on the container's own disk:

```sh
scripts/beta-library.sh test     # switch to the test library (generated the first time)
scripts/beta-library.sh real     # back to the real share
scripts/beta-library.sh reset    # delete the test library and its state, generate both again
scripts/beta-library.sh status   # which library is in use, file and trash counts
scripts/beta-library.sh tree     # every file, the trash included, with owner and permissions
```

It runs in Linux (WSL) over the deploy key, refuses a machine without `/etc/tonearm/beta`, and
is safe to repeat. Reload open pages after a switch. `beta-deploy.sh` works in either mode.

While the test library is in use, both services have systemd drop-ins (`zz-testlib.conf`) that
point them at copies of their configs and hide `/mnt/music`:

| | Real | Test |
| --- | --- | --- |
| Music | `/mnt/music` | `/srv/tonearm-testlib/music` |
| Tonearm state | `/var/lib/tonearm` | `/var/lib/tonearm-test` |
| MPD database, playlists, stickers | `/var/lib/mpd` | `/var/lib/mpd/testlib` |

Nothing that depends on paths (trash list, duplicate flags, ratings, caches, queue) crosses
over. The test state starts empty, so it holds no API keys, Lidarr, room or radio settings.
`/var/lib/tonearm` is not writable to the server meanwhile.

Host settings (the audio output, for example) and updates only work on the real share: the
root helpers that carry them out keep reading the real config and `/var/lib/tonearm`, so a
request made on the test library silently does nothing.

`scripts/beta-library-gen.py` writes about 500 short generated tones with invented names
(`--plan` lists them without writing). It installs nothing on the build machine; the switch
installs `ffmpeg` on the beta when it is missing.

| Folder | What it tries |
| --- | --- |
| `Library/` | 21 albums of 10 FLAC tracks, names with accents (one decomposed) and characters Windows refuses, covers on some |
| `Unsorted/` | an exact copy of every one of them under other tags; three files are read-only and owned by root |
| `Downloads/` | more exact copies, MP3 versions of 15 songs, and a folder Tonearm cannot write (its files cannot move) |
| `Messy/` | missing, garbled, mixed and promotional tags for Tags & names |
| `Tag write failures/` | MP3s with UTF-16 without a byte order mark, junk before the audio, two years in the date, two ID3v2 tags in a row, a comment whose language is blank or zero, and a read-only file |
| `Formats/` | four tracks each in FLAC, MP3, M4A, Ogg Vorbis and Opus |
| `Broken/` | an empty, a truncated and a random file |

There is no file share: look at the disk with `tree`. After changing the generator, `reset`.

## Interface chunks

`trunk build` cuts the interface into a first module and chunks
([ARCHITECTURE.md](ARCHITECTURE.md#chunks), with
[how to add a lazy screen](ARCHITECTURE.md#how-to-add-a-lazy-screen)); `node scripts/wasm-sizes.mjs`
reports the sizes. A browser test that needs a later chunk to be in
place waits for the performance mark `ta:tabs` (the three tabs) or `ta:prefetched` (the tools
as well). `npm --prefix e2e run budgets` prints what each tab downloads before its first frame.

## Screenshots

`e2e/scripts/screenshots.mjs` rewrites every picture in `docs/images/` from a real server on
the fake MPD's demo library, with fake Lidarr, station directory and release list. Build the
interface, the server and the fake MPD, then on Linux:

```sh
(cd crates/tonearm-ui && trunk build --release)
cargo build --release -p tonearm --bin tonearm --features fake-mpd --example fake_mpd
cd e2e && TONEARM_BIN=../target/release/tonearm \
  TONEARM_FAKE_MPD=../target/release/examples/fake_mpd node scripts/screenshots.mjs
```

The pictures go to `docs/images/`, or to `OUT_DIR`. Phone shots are 390x844 at 2x and the
desktop shot is 1280x800 at 1x.

To check that a change leaves the pages as they look, `e2e/scripts/route-shots.mjs` takes a
picture of every route in `e2e/routes.mjs` (the list `a11y.spec.ts` checks too) at 390 and
1280 pixels wide, with the same server environment as the pictures above, and compares two
such folders pixel by pixel. Extra routes can follow the folder. Shoot before the change,
shoot after it, then compare:

```sh
  TONEARM_BIN=../target/debug/tonearm TONEARM_FAKE_MPD=../target/debug/examples/fake_mpd \
    node scripts/route-shots.mjs shoot <dir> [route...]
  node scripts/route-shots.mjs diff <before> <after>
```

## Icons

`npm --prefix e2e run icons` renders the PNG icons from the SVG sources
([DESIGN-GUIDELINES.md](DESIGN-GUIDELINES.md#icons)) after an SVG changes; the PNGs are
committed. They have no alpha channel, and the 512 px one is also the lock screen artwork.

## Tests

The integration tests in `crates/tonearm/tests/` share `support/`: the test server, the fake MPD
rig (`mpd_rig`, or `serve_fake` for the daemon alone) and small clients. They never reach the
internet. A `*_connect_to` setting sends every outbound connection to a mock on the loopback
address, which tells its hosts apart by the `Host` header. The test server trusts the loopback
address as its proxy, so a test can send forwarded headers, and `room.rs` checks the order of
commands on several worker threads. Waits in `covers.rs` are long because fetching, pacing and
re-encoding pictures takes seconds in a debug build on a busy runner. Where a test needs a
private or link-local address it builds it from numbers, since the leak check refuses the
literal.

Two tests are ignored by default because they use the real services, whose rate limits are for
people and not for every push:

```sh
TONEARM_REAL_SOURCES=1 cargo test -p tonearm --test covers real_sources -- --ignored --nocapture
cargo test -p tonearm --test radio_directory the_real_directory_answers -- --ignored
```

The fuzz targets in `fuzz/` require no panic on any input, and also: `mpd_line`, a
`key: value` pair reassembles to its line and error messages stay short; `mpd_quote`, an
argument is refused or reads back as one word, so it cannot start another command; `mpd_views`,
no view grows beyond its input.

`scripts/test-beta-library.sh` checks what the beta's test library holds, and switching and
reset against a temporary root; it needs no beta and no `ffmpeg`.

`scripts/test-dev-instance.sh [BINARY]` checks port derivation, argument handling and the sample
generator. When MPD and a release binary are available it also runs a full cycle: `up
--no-build`, health, a library search, `down`. CI runs the part that needs no MPD.

### Guards

`crates/tonearm/tests/guards/` holds tests that fail when any part of the app repeats a class of
bug, a new feature included. They run with `cargo test`, on Linux only, and two of them need
`strace`.

| Guard | Fails when | A new feature has to |
|---|---|---|
| `routes::every_changing_route_says_whether_it_takes_a_list` | a `POST` route of `src/web` is not declared | declare in `routes.rs` whether the page sends it a list, and how long one can be |
| `routes::as_many_as_the_page_can_tick_are_taken_like_one` | a list route answers a full list differently from one item (a body limit or an item cap) | give the route a large enough limit (`guard::json_up_to`) |
| `gate::every_route_answers_each_caller_as_listed` | a route answers an unpaired, another-site, plain-text or paired caller differently from its line | change the line in `gate.rs` only when the gating is meant to change |
| `gate::every_route_of_the_router_is_listed` | a method of a route is registered without a line, a line has no route, or a wrong method is answered by a gate instead of 405 | add the line to `gate.rs`: open, origin only or paired |
| `batch::one_bad_item_does_not_stop_the_others` | one unusable item stops the rest, a failure carries system wording (`os error`), or music lands somewhere hidden | add its route and a bad item to the test |
| `off_thread::no_request_does_file_work_on_the_thread_that_answers_it` | a request, or the job it starts, touches the music folder on an async thread | add a step to the scenario, or the route to `NOT_RUN` |
| `crash::a_kill_at_any_step_loses_nothing_and_leaves_nothing_unlisted` | after a kill before any rename, link, removal, new folder or write, a file is lost, doubled, hidden, unlisted or cannot be restored | add the operation to the scenario |

The off-thread guard runs the server on one known thread under `strace` and reads which thread
made each file call. The crash guard runs the same operations again and again, each time killing
the process at the next change of the file system.

Known violations are lists in the tests (`TOO_SMALL_TODAY`, `REFUSED_WHOLE_TODAY`,
`ON_THE_REQUEST_THREAD_TODAY`, `NOT_RUN`). The first three must match exactly: a new violation
fails, and so does a fixed one that is still listed. `NOT_RUN` is what the off-thread guard does
not look at.

CI finds tests by pattern, so a new file needs no registration: `cargo test --locked --workspace`
covers every crate, `npm --prefix e2e test` runs every `e2e/*.spec.ts` except the `@budget` tests
(`npm --prefix e2e run budgets`), and a loop runs every `scripts/test-*.sh`.

`scripts/check-no-comments.sh` fails on a code comment, on its own line or after code, in a
tracked or new file and prints what it examined. Run from WSL in a Windows worktree, it
examines 0 files and fails. What stays is what a tool reads: shebangs, `# shellcheck` directives, `// SAFETY:`
blocks, the version after a SHA-pinned `uses:`, the Lucide licence line, text inside heredocs
and strings, and the two operator templates (`config.example.toml`,
`deploy/proxmox.env.example`).
How code works is written in these documents.

The updater tests use signed release fixtures, two releases from one throw-away key and one
from an untrusted key. `crates/tonearm/tests/fixtures/update/gen.sh` (bash, `minisign`,
`sha256sum`) regenerates them and deletes the secret keys. `.gitattributes` keeps the line
endings of these signed files and of the fuzz seeds, which are raw bytes.

### Browser tests

The specs, their server and their fakes are described in
[Budget harness](#budget-harness). `e2e/helpers.ts` holds what several specs
share. The run has one worker, so that timing tests do not compete for the CPU.

- The interface often flips before the server has the change: wait for the server's state (poll
  it) before a reload, a second command or an assertion about MPD.
- After a navigation, wait for something the new view draws, not only for the address, or the
  next input races it.
- Measure a sheet only once it stands still, and remember that it covers what is under it until
  the route has changed.
- Only a started track can be sought, and a fresh server has started none. Playing a station
  replaces the queue, so a test that played one restarts the fake MPD (`freshMpd`).
- A private network address in a fixture is written in two parts, so that
  `scripts/check-private-ips.sh` does not report it.
- The words of a request that outlasts the server's 15 s general limit are tested in the
  browser; that it may take that long is tested in `crates/tonearm/tests/lidarr.rs`.

### Budget harness

Run with Node 22: `TONEARM_BIN=/path/to/tonearm npm --prefix e2e ci`, `npx --prefix e2e playwright install --with-deps chromium`, then `TONEARM_BIN=/path/to/tonearm npm --prefix e2e run budgets`. `TONEARM_WSL` runs a Linux binary from a Windows host. Without `TONEARM_BIN` the built interface is served statically and tests that need `/ws` are skipped.

Profile and budgets live in `e2e/budgets.json`: 4x CPU slowdown, 20 Mbit/s, 20 ms latency; timings are the median of 5 runs against budget x 1.2.

The interaction budgets (tap to view, tap to Artists, search, library in memory) compare with
main instead of a fixed number, because a shared CI runner's speed varies from run to run by
more than the budgets' margin (the same tap measured 36 to 78 ms), while the samples of one run
agree to within a few milliseconds:
- **In the page.** A tap is a real click; its time runs from the moment the page handles the
  click to the first frame that shows the new view, so the runner's delays in sending the click
  do not count.
- **Against main, in the same job.** CI downloads the server that main's latest successful run
  built (kept 30 days; `TONEARM_BASE_BIN`) and starts it next to this build. Each test takes one
  warm-up and then `tapRuns` (11) samples on each, alternating, so both see the same runner. It
  fails when this build's trimmed mean (without the fastest and slowest quarter, because a tap
  lands one frame earlier or later, so samples often fall into two groups) is more than
  `regressionMax` (1.15) times main's. The log shows both means, the ratio, every sample, and
  the budget and the hard cap.
- **Without main's build** (none in the last 20 runs of main, or a local run without
  `TONEARM_BASE_BIN`), the means are held to budget x 1.2.
- **Targets and a hard cap.** With main's build, a mean over its budget (50 ms for a tap or a
  search, 600 ms for the library in memory) is a warning on the run's summary, and a mean over
  `hardCap` (2) times the budget fails even when main is as slow, so 15% steps cannot add up
  unnoticed.

"Skeleton painted" is First Contentful Paint (or the `ta:skeleton` mark). The app also sets `ta:swap-start`, `ta:mounted`, the `ta:swap` measure, `ta:interactive` and `ta:library`. axe-core checks of every page run in `e2e/a11y.spec.ts`; `e2e/budgets.spec.ts` holds only the timing and size budgets.

The search budget counts the whole Artists list, not only its first rows, because clearing it is part of the cost. It types only once the list has been drawn, so the list's first layout is not counted, and it stops the clock in a task queued from the frame callback, which runs after that frame's layout and paint.

#### Test server

Every spec starts its own server through `startServer` (`e2e/start-server.mjs`), usually by way of `useServer` (`e2e/helpers.ts`). The environment chooses what runs:

| Variable | Meaning |
|---|---|
| `TONEARM_BIN` | A Tonearm binary, such as `target/release/tonearm`. It is configured through `TONEARM_*` variables with a temporary state directory. |
| `TONEARM_WSL` | A distribution name: the Linux binaries and the Node fakes run through `wsl -d <distro>`, for a Windows host that built them in WSL. |
| `TONEARM_FAKE_MPD` | The `fake_mpd` example (`cargo build -p tonearm --features fake-mpd --example fake_mpd`), started next to the server, which is pointed at its socket. Without it the server has no MPD, the *Reconnecting to player* banner shows and the tests that need a player skip themselves. |
| `TONEARM_LIBRARY` | The fake MPD's library: `scale` (default, 3,000 albums and 40,000 tracks, the size the budgets are set for), `demo` or `ALBUMSxTRACKS`. |
| `E2E_CUEMIX_URL` | A running cuemix-web (0.10.x) the server connects to. The live tests of `room.spec.ts` run only with it. |
| `TONEARM_DIST` | Used without `TONEARM_BIN`: the built interface (`crates/tonearm-ui/dist`) is served by `static-server.mjs`, which has no `/ws`, so the app shows *Offline*. |

The options of `startServer`:

| Option | Effect |
|---|---|
| `music` | Paths of empty files in a temporary music root (`TONEARM_MUSIC_ROOT`). |
| `audio` | `{ path: bytes }`: files with that content under the music root. |
| `env` | Further `TONEARM_*` settings. |
| `library` | The fake MPD's library, overriding `TONEARM_LIBRARY`. |
| `playlists` | `{ name: [uri, ...] }`: stored playlists the fake MPD starts with. |
| `files` | `{ name: text }`: files written into the state directory before the start. |
| `bin` | Another server binary than `TONEARM_BIN`; the budgets run main's build this way. |

With a binary, the result has `musicFile(path)` (the file exists under the music root), `trashed(path)` (it is in `_Tonearm_Trash/<id>/`), `moveMusic(from, to)`, `setMode(path, mode)`, `stopMpd`, `startMpd`, `restart` and `stop`.

No test reaches a real outside service: the update check and the station directory point at a closed local port unless a test points them at a fake, and tests of the cover finder set `TONEARM_COVER_SOURCES=false`, so every search ends as not found and nothing is fetched.

#### Fakes

| File | Stands in for |
|---|---|
| `fake-lidarr.mjs` | Lidarr (the API v1 calls Tonearm makes) and MusicBrainz (`/ws/2/`, `TONEARM_MUSICBRAINZ_URL`). Lidarr holds *Example Artist* (eight albums, two singles) and *The Example Band* (a fresh and an upcoming release for Discover; *Best Of* has one official release of five tracks and is found only when searched by name). *Sample Quartet* is in the demo library but not in Lidarr, whose lookup knows it; artists added are kept in `posted`. Nothing is downloaded: a requested album stays requested. The three releases offered for *Studio Album 2* are all rejected, and a grabbed one sits stalled in the queue until it is removed. `slowSearch(ms)` delays searches and lookups, `holdSearch(true)` keeps search commands running. In MusicBrainz, *Example Artist* has a duo and an alias, the label *Sunday Tapes* releases the duo, *Sample Quartet* and *Example Artist*, and a label search containing `outage` fails. `folders` gives artists a folder under the root; `naming` is Lidarr's naming settings. |
| `fake-radio-browser.mjs` | The station directory, with invented stations whose stream addresses are never opened. |
| `fake-github.mjs` | The release list. Its files are not signed by the release key, so an install always stops at the signature check. |
| `fake-cuemix.mjs` | cuemix-web for the room card: levels, On/Off and meters. `room.meters` is `music` (default), `still` (fixed levels) or `silent`. It also runs by hand, `node fake-cuemix.mjs [port]` (default 8137), with `TONEARM_CUEMIX_URL` pointed at it. It meters the UltraLite-mk5 points of an interface whose Phones have their own mix. |
| `fake-mixer.mjs` | `tonearm-mixer.socket` (`TONEARM_MIXER_SOCKET`): card 1 has a volume and a mute switch. |
| `static-server.mjs` | The server's file serving, without `/ws`: `node static-server.mjs <dir> [port]`. |

### Proving a guard

```sh
python3 scripts/prove-guards.py            # every mutation, on a clean tree
python3 scripts/prove-guards.py hidden     # those whose description contains "hidden"
```

Each mutation puts one bug of a class back into the server, runs its guard or job test,
requires the failure it names and restores the file. A guard is a test of `tests/guards`, of
another test file when written `file|test` (the tag writer's: `tag_merge|…`, `tag_paths|…`),
or of the library when its name starts with `tidy::`. A mutation whose anchor is gone is a
failure, not a pass. A bug that two checks prevent takes a tuple of anchors and one of
replacements, so that both go at once. Add one for every new guard. Before any mutation the
tests of the chosen mutations run on the clean tree: one that fails, or a name no test
answers to, stops the run (`baseline is RED`); `scripts/test-prove-guards.sh` holds that
with a stand-in for `cargo`.

```sh
python3 scripts/prove-ui.py                # every interface mutation, on a clean tree
python3 scripts/prove-ui.py rail           # those whose description contains "rail"
```

The same for the interface, run by hand (no CI job runs it: a browser mutation needs a build).
Each mutation puts a fixed bug back into `crates/tonearm-ui`, requires the assertion text it
names and restores the file. A `unit` mutation runs one unit test of `tonearm-ui` (the logic
of the Changes list and Fix all tags); a `browser` mutation rebuilds the interface and the
server and runs the Playwright test that guards it, of `artists-list.spec.ts` or of the spec
named as `spec|test`
(`TONEARM_BIN` and `TONEARM_FAKE_MPD` from `CARGO_TARGET_DIR`'s debug build; `E2E_DIR` points at
an installed copy of `e2e/` if the checkout's has no `node_modules`).

## Continuous integration

A pull request runs the heavy jobs (server, interface, release dry run) only when their inputs
changed: `scripts/ci-changes.sh` maps changed paths to jobs, and `scripts/test-ci-changes.sh`
holds the mapping.

Always run: format, actionlint, shell scripts (with their tests and the comment check), one version, no private network details, cargo
audit and deny, npm audit, gitleaks, dependency review, CodeQL for workflows. CodeQL for
JavaScript runs when JavaScript, TypeScript or HTML changed; CodeQL for Rust never runs on a
pull request, because it takes longer than the rest of CI. `fuzz.yml` has its own path filter
and a nightly run.

The security scans, the release rehearsal and the release tag are jobs of `ci.yml`, so a pull
request or a merge shows one run. A newer push to a pull request cancels its older run; on
`main` each commit has its own group, so a merge's run and its release tag are never cancelled.
The weekly run also catches advisories published since the last merge. Only the musl build
downloads the built interface: elsewhere `build.rs` embeds a placeholder page. `cargo audit`
fails on a known vulnerability and only warns on unmaintained or yanked crates; `e2e/` never
ships but runs in CI, so `npm audit` covers it.

Pins:

- A `# vX.Y.Z` after a pinned `uses:` is read by Dependabot, which keeps it with the SHA.
  Dependabot groups minor and patch updates, and opens security updates at once when they are
  enabled in the repository settings.
- `dtolnay/rust-toolchain` refs are toolchain names, not versions, so it is pinned to a commit
  of its `master` branch (refresh by hand), Dependabot ignores it, and the toolchain is an input:
  a ref like `@1.89.0` would be "bumped" to a Rust that does not exist.
- `trunk` is a prebuilt whose checksum `install-action` verifies; it downloads the
  `wasm-bindgen` that matches `Cargo.lock`.
- The actionlint and gitleaks downloads are pinned by version and SHA-256 (from the release's
  checksums): change both together.

A push to `main`, the Monday run and a manual run do everything. To run everything on a branch:

```sh
gh workflow run ci.yml --ref <branch>
```

The ruleset **main: CI must pass** (Settings, Rules, Rulesets) protects the default branch: it
blocks deletion and force pushes, and requires one check, **CI passed**, from GitHub Actions. A
branch need not be up to date to merge, and nobody can bypass the ruleset.

**CI passed** must keep that exact name and report on every pull request, docs-only ones
included: a required check that never reports blocks the merge, and a renamed one is never
reported. So `ci.yml` has no `on.paths` filter. The job fails when a job fails, or is skipped
without `ci-changes.sh` having said so; a new heavy job goes into its `needs` and its list of
skippable jobs. The security jobs are not part of it.

### Weekly mutation scan

`mutants.yml` runs [cargo-mutants](https://mutants.rs) over the workspace (`tonearm`,
`tonearm-proto`, `tonearm-ui`), a seventh of it each day at 02:43 UTC, so that a week covers it
all. It is not a required check and no release waits for it. `fuzz/` is outside the workspace
and has no tests to run. The interface is tested by its native unit tests only, so what only the
browser tests catch shows as a survivor.

Chunk 1 runs on Monday, chunk 7 on Sunday. A source file belongs to the chunk given by a salted
hash of its path, so editing code moves nothing and a new file is covered from the day it
appears. A renamed file may change chunk. The salt, in `scripts/mutation-scan.sh`, is chosen so
that the chunks hold a similar number of mutants; changing it reassigns every file, and calls
for a run of all chunks.

The result is one issue, **Mutation scan**, with one section per chunk: the commit and run,
counts, survivors by file and timed out mutants. A run rewrites the sections of its chunks and
keeps the others; anything else written in the issue body is lost. An issue body is limited in
size, so a long list is cut there and whole in the run's `mutation-report` artifact. Survivors
leave the run green. A shard that has no result, runs out of time, fails its unmutated tests or
stops on a tool error is named in its chunk's section and turns the run red.

Each test process, and what it starts, runs under `prlimit --data` of 4 GiB, set as cargo's
target runner, so that neither rustc nor the linker has it. A mutant that allocates without end
aborts there and counts as caught, instead of exhausting the runner's memory. The suite's
largest test process holds about 500 MiB. `SCAN_DATA_LIMIT`, in bytes, overrides the limit.

A mutant's tests may take twice as long as the unmutated ones, and its build twice as long as the
unmutated build; past that it counts as timed out. Code that the build itself runs needs the second
limit: `build.rs` compiles `inline_hashes.rs` into itself, so a mutant that loops there never
finishes compiling.

A shard whose runner dies (`The runner has received a shutdown signal`) uploads no artifact:
all its results are lost to the report, which shows it as `no result`. The survivors and timed
out mutants it had found remain in the job's log.

A scheduled run scans its chunk only when a Rust source, a file under a crate's `tests/`, a
Cargo manifest, `Cargo.lock` or `.cargo/` differs from the commit on that section's
`Last completed scan:` line. An incomplete chunk records no new commit there, and without a
readable one the chunk is scanned. A manual run always scans, one chunk or all of them:

```sh
gh workflow run mutants.yml -f chunk=3
gh workflow run mutants.yml -f chunk=all
```

A chunk is split into `SHARDS` jobs (in `mutants.yml`), six running at a time, which leaves the
rest of the account's runners to CI. Each job has a limit inside the six hours a job may run;
raise `SHARDS` when a shard reports its time limit. All chunks at once take several days.

One run of the workflow is active at a time and one can wait behind it. A newer run, scheduled
or manual, cancels the waiting one, even if the newer one then finds nothing to scan: while a
run lasts more than a day, the chunks of the cancelled runs wait for their next weekday or a
manual run. The running one is never cancelled by a newer one.

The logic is in `scripts/mutation-scan.sh`, tested by `scripts/test-mutation-scan.sh`.
