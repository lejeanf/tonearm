# Fuzzing

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) (libFuzzer) targets for the MPD protocol
parser, `crates/tonearm/src/mpd/protocol.rs`, and for the Lidarr JSON, `crates/tonearm/src/lidarr/model.rs`. The parsers are pure (no I/O), so the targets call
them directly. This crate is outside the workspace: it needs nightly Rust, and the rest of the
project builds on stable.

| Target      | Input                     | What it checks                                                        |
| ----------- | ------------------------- | --------------------------------------------------------------------- |
| `mpd_line`  | lines                     | `parse_line` and `parse_greeting`: no panic, a pair re-assembles to its line, error messages stay short |
| `mpd_reply` | raw reply bytes           | lines through `ResponseBuilder` as the client reads them, then the typed views: no panic |
| `mpd_views` | `key: value` lines        | `Status::parse`, `parse_songs`, `to_track`, `parse_idle` without the framing: no panic, bounded output |
| `mpd_quote` | one command argument      | `quote` refuses line breaks and NUL, or produces one word MPD's tokenizer reads back unchanged |
| `lidarr_json` | JSON documents          | every document read from Lidarr (status, search, albums, queue, files, errors), the address check and the path mapping: no panic |

## Running

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked
cp Cargo.lock fuzz/Cargo.lock          # build with the workspace's exact dependency versions
cargo +nightly fuzz run -O mpd_reply fuzz/corpus/mpd_reply fuzz/seeds/replies -- -max_total_time=60
```

`mpd_quote` takes its seeds from `fuzz/seeds/args`, `lidarr_json` from `fuzz/seeds/lidarr` (small answers written by hand in the shape of Lidarr 3.x, all names made up); the other targets from `fuzz/seeds/replies`.
The first directory is the working corpus (ignored by git); the seed directory is read only.

A crash is written to `fuzz/artifacts/<target>/`. Replay it with
`cargo +nightly fuzz run <target> fuzz/artifacts/<target>/crash-...`, fix the parser, and add a
unit test in `protocol.rs` with the input, so stable CI keeps checking it.

## Seeds

`fuzz/seeds/replies/fake-*.txt` are replies of the fake MPD, recorded by
`fuzz/seeds/capture.py` (its docstring says how). `mpd-*.txt` are written by hand in the shape
of real MPD 0.23 and 0.24 replies, including ones the client must refuse (`binary:` data).
All names and paths are made up: no seed may hold data from a real library.

## CI

`.github/workflows/fuzz.yml` runs every target for 60 s on pull requests that touch
`crates/tonearm/src/mpd/`, `fuzz/` or the workflow, and for 30 minutes every night. The corpus
is kept in the Actions cache between runs; a crash fails the job and its input is uploaded
as the `fuzz-crash-<target>` artifact.
