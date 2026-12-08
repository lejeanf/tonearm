# Security policy

## Reporting a vulnerability

Please report it **privately** through GitHub: *Security* tab, *Report a vulnerability*
(a private security advisory on this repository). Do not open a public issue for a
vulnerability. Expect an acknowledgement within a few days; this is a small project
maintained in spare time.

Include the version (`/api/health` reports it), what you did and what happened.

## Supported versions

Tonearm has not been released yet. Once it has, the latest release is the supported one:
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
  device can ask for either.

What it does not defend against: an attacker with access to the host, or anyone you give
the admin token to. MPD is reached over a local unix socket only and is never exposed.

## Releases and supply chain

- Release binaries are built in GitHub Actions from a tagged commit and signed in a
  protected environment that needs the maintainer's approval. The public key is
  `deploy/minisign.pub`; verify with `minisign -V -p deploy/minisign.pub -m <file>`.
- Every workflow action is pinned to a commit SHA. CI runs `cargo audit`, `cargo deny`
  (advisories, licences, sources), CodeQL, dependency review and gitleaks, weekly as well.
- `Cargo.lock` is committed and builds use `--locked`.
