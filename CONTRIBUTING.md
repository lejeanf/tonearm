# Contributing

Issues and pull requests are welcome while the project is small; please open an issue
before a large change.

- Rust 1.89 or newer. `make lint test` must pass: `cargo fmt`, `clippy -D warnings`, no
  `unwrap`/`expect` in server code outside tests, tests for anything with logic.
- Changes to the MPD protocol parser (`crates/tonearm/src/mpd/`) are fuzzed by CI for a
  minute per target; run the targets locally for longer when you change parsing
  (`fuzz/README.md`). A crash found by fuzzing gets a unit test with its input.
- Keep it small and clear. No code comments: how code works is written in `docs/`.
- Interface changes follow [docs/DESIGN-GUIDELINES.md](docs/DESIGN-GUIDELINES.md); how the
  code fits together is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
- Examples, docs and tests use only documentation addresses (`192.0.2.x`) and placeholder
  hostnames (`tonearm.example.lan`). CI rejects private addresses and real-looking
  internal hostnames (`scripts/check-private-ips.sh`).
- Add a line to the `[Unreleased]` section of `CHANGELOG.md` for anything a user would notice.
- Do not copy code from GPL projects (myMPD included). Ideas are free; code is not.
- Contributions are licensed under the MIT licence, like the project.
- Security problems: see [SECURITY.md](SECURITY.md), not a public issue.
