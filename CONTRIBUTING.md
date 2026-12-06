# Contributing

Issues and pull requests are welcome while the project is small; please open an issue
before a large change.

- Rust 1.88 or newer. `make lint test` must pass: `cargo fmt`, `clippy -D warnings`, no
  `unwrap`/`expect` in server code outside tests, tests for anything with logic.
- Keep it small and clear. Comments explain why, not what.
- Examples, docs and tests use only documentation addresses (`192.0.2.x`) and placeholder
  hostnames (`tonearm.example.lan`). CI rejects private addresses and real-looking
  internal hostnames (`scripts/check-private-ips.sh`).
- Add a line to the `[Unreleased]` section of `CHANGELOG.md` for anything a user would notice.
- Do not copy code from GPL projects (myMPD included). Ideas are free; code is not.
- Contributions are licensed under the MIT licence, like the project.
- Security problems: see [SECURITY.md](SECURITY.md), not a public issue.
