# Contributing

Issues and pull requests are welcome. Open an issue before a large change.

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
- **Every pull request brings its release notes**, in the `[Unreleased]` section of
  `CHANGELOG.md`. That section becomes the text of the release on GitHub and in **Settings >
  Updates**, so it is written for the people who install it:
  - one entry for each thing a user would notice, small fixes included, under *Added*,
    *Changed*, *Fixed*, *Removed* or *Security*;
  - a first sentence in bold that can be read alone, then what is different, where to find it,
    and what to do after the update if there is something to do (a setting, a key, running the
    installer again);
  - plain words, without file names of the code, commit ids or pull request numbers.

  A pull request that changes nothing a user would notice says so in its description:
  *Release notes: none*, and why.
- Do not copy code from GPL projects (myMPD included). Ideas are free; code is not.
- Contributions are licensed under the MIT licence, like the project.
- Security problems: see [SECURITY.md](SECURITY.md), not a public issue.
