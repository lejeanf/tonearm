# Releasing Tonearm

A release is **one pull request and one approval**. The version bump goes through a normal
PR. Merging it into `main` tags the release and builds it. The maintainer then approves the
`release` environment, which lets the signing job read the key and the release be published.

## From a branch to a release

1. **Work** on a branch, open its PR, with its release notes in `[Unreleased]`
   ([CONTRIBUTING.md](../CONTRIBUTING.md)).
2. **Deploy it to the beta**: `scripts/beta-deploy.sh <PR number>` ([DEVELOPMENT.md](DEVELOPMENT.md),
   "Beta environment"). It prints the URL, the version and the commit.
3. **The maintainer tests it there** and says so on the PR. A fix means a new commit and a
   new deploy.
4. **Merge** once CI is green and the beta test passed. Branches are `main` plus the PR
   branches; there is no beta branch.
5. **Publish**: when enough is merged, the steps below make a release from `main`. Production
   gets it through its updater.

Betas are unsigned local builds and never go through the update channel; the release key and
the `release` approval are only used below.

## Steps

1. **Bump the version** on a branch:

   ```sh
   scripts/bump-version.sh 0.1.0          # or 1.0.0-rc.1 for a pre-release
   ```

   It sets `[workspace.package] version` in `Cargo.toml` and the workspace crates in
   `Cargo.lock`, and turns `## [Unreleased]` in `CHANGELOG.md` into `## [0.1.0] - <today, UTC>`
   with a new empty `[Unreleased]` above it. It refuses an empty `[Unreleased]`, a version
   older than the current one, and a tag that already exists. Commit as
   `chore(release): 0.1.0` and open the PR.

2. **Merge the PR** once CI is green; `main` requires the *CI passed* check
   ([Continuous integration](DEVELOPMENT.md#continuous-integration)). CI's *One version everywhere* job
   (`scripts/check-version.sh`) fails a bump that misses a file or the CHANGELOG section.
   CI's *Release dry run* job also runs on this PR (it touches `Cargo.toml`).

3. **Approve the release.** On the merge, CI's *Tag and start the release* job runs only once
   every CI job on that commit passed (it needs *CI passed*), then tags
   the merge commit `vX.Y.Z` and starts `release.yml` on that tag. It builds, then stops at **Sign release files** and
   waits for the `release` environment approval. Open the run under **Actions, Release**,
   check the tag and the build, and click **Review deployments, Approve**. The files are
   then signed, checked against `deploy/minisign.pub`, and published.

CI's release-tag job tags *any* green push to `main` whose `Cargo.toml` version has no tag yet.
If CI fails on the release merge, merging the fix releases that version, from the fixed commit.
The gate against an unreviewed or broken commit is the PR review, the CI check above, and your
approval of the `release` environment. Before approving, confirm that the tag points at the
commit you meant and that CI is green on it (the build in the same run is not a substitute for
the tests). A version is also refused when it is older than the newest tag by SemVer
precedence (`scripts/semver.sh`: `1.0.0-rc.2` is older than `1.0.0`).

A version containing `-` (for example `1.0.0-rc.1`) is published as a pre-release. `sort -V`
and "compare without the `-pre` part" both order pre-releases wrongly, which is why
`scripts/semver.sh` exists.

`scripts/check-version.sh` wants the same version in `Cargo.toml`, in the three workspace crates
of `Cargo.lock` and in the first dated entry of `CHANGELOG.md`, and an Ed25519 key in
`deploy/minisign.pub` (a placeholder or an SLH-DSA key fails it before the merge tags anything).
Version `0.0.0` means nothing is released: it needs only `## [Unreleased]` and is never tagged.
The release-tag job runs no third-party code (git, awk and `gh` only) and never moves a tag or
publishes a version twice.

## What a release contains

- `tonearm-vX.Y.Z-x86_64-unknown-linux-musl`: the static server binary, interface embedded
- `install.sh`: `deploy/linux-setup.sh`, the file [INSTALL.md](INSTALL.md) downloads
- `tonearm-vX.Y.Z-installer.tar.gz`: the units and files that installer needs
- `SHA256SUMS`: of the binary, `install.sh` and the installer archive
- `THIRD-PARTY-LICENSES.txt`: the notices of the software in the binary
- a `.minisig` signature for each of them (trusted comment `tonearm <file name>`)

The installer carries the public key itself; packaging fails if it differs from
`deploy/minisign.pub`. `scripts/package-release.sh` refuses a binary that is not statically
linked, since the target devices have no matching libc, and builds a reproducible installer
archive (fixed order, owner, mode and times). `release.yml` names each published file, because a
glob such as `tonearm-v*` would also match the signatures, and a missing one is an error.

The trusted comment names the file, so a signature cannot be moved to another one.
`scripts/sign-release.sh` takes the key's password from `MINISIGN_PASSWORD`; without it the key
must have none, like the dry run's.

Verify by hand:

```sh
minisign -V -p deploy/minisign.pub -m tonearm-vX.Y.Z-x86_64-unknown-linux-musl
sha256sum -c --ignore-missing SHA256SUMS
```

## The release notes

The text of a release is its section of `CHANGELOG.md`. `scripts/release-notes.sh X.Y.Z` prints
it, with wrapped lines joined because GitHub shows a line break in a release as one.
`release.yml` makes it before the build and shows it in the run's summary, so it can be read
before the approval; `scripts/check-version.sh` fails a version whose section is empty. Tonearm
shows the same text in **Settings > Updates**. A correction after publishing is made on the
release's page on GitHub, and in `CHANGELOG.md`; servers get it at their next check.

## The dry run

`release-dry-run.yml` runs as a job of CI on pull requests that touch the release files, on every
push to `main`, weekly, and on demand (**Actions, Release dry run, Run workflow**). It needs no secrets and publishes nothing:

1. builds exactly what `release.yml` builds (both call `build-release.yml`);
2. generates an **ephemeral** minisign key pair inside the job;
3. signs the release files with it, verifies the signatures and the checksums
   with the ephemeral public key, and checks that a modified binary and a signature moved
   to another file name are rejected;
4. uploads the files and the ephemeral public key as the `release-dry-run` artifact.

The files are packaged again by the same script, and their checksums must agree with the build
job's.

Locally (needs `minisign`): `make release-dry-run`.

## One-time setup (maintainer)

1. **Generate the release key** on your own machine (never in CI):

   ```sh
   minisign -G -E -p deploy/minisign.pub -s tonearm-release.key
   ```

   `-E` matters: since minisign 2.0, `-G` alone makes a post-quantum SLH-DSA key, which the
   updater and the signing job do not accept (`scripts/check-version.sh` refuses it on the PR).
   Choose a strong password. Keep `tonearm-release.key` offline as a backup. Commit the new
   `deploy/minisign.pub`. The updater compiles this key into the binary.
   Then replace the `generic-api-key` allowance in `.gitleaks.toml` if gitleaks flags the
   public key.
2. **Create the `release` environment** (Settings, Environments): required reviewer = the
   maintainer; deployment branches and tags limited to the tag pattern `v*`.
   Add two environment secrets: `MINISIGN_SECRET_KEY` (the whole content of
   `tonearm-release.key`) and `MINISIGN_PASSWORD`.
3. **Recommended: protect the release tags.** Add a tag ruleset (Settings, Rules, Rulesets)
   named "release tags", targeting `v*`, that restricts updates and deletions, with an empty
   bypass list. Leave creations allowed: CI creates the tags.
4. Check with a pre-release such as `0.1.0-rc.1` before `0.1.0` if you want a full rehearsal.

## Why it is built this way

- **The signing key stays behind a human.** The secrets belong to the `release` environment
  only. Only the `sign` job reads them; it runs no third-party build code and has a read-only
  token. Merging a PR is not enough to sign anything.
- **Tag, then dispatch.** A tag created with `GITHUB_TOKEN` does not start other workflows,
  but `workflow_dispatch` does, so CI's release-tag job starts `release.yml` on the new tag.
- **Least privilege.** Build jobs have a read-only token and no cache (a cache written by
  another run must never end up in a published binary); only `publish` can
  write the release. Every action is pinned by commit SHA; no workflow uses
  `pull_request_target`.
- **Pinned build tools.** The interface build splits the WASM with `wasm-split-cli`.
  `scripts/install-wasm-split.sh` pins its version and the SHA-256 of the crate, for CI, the
  release build and development machines alike; update both values together (the checksum is
  the `cksum` of that version in the crates.io index).
- **One build path.** The dry run and the release share `build-release.yml` and the
  packaging and signing scripts, so a change that breaks the release breaks the dry run.

## Re-starting a release

If a run failed before publishing (the tag exists, no release): **Actions, Release, Run
workflow** with "Use workflow from" set to the tag, or `gh workflow run release.yml --ref vX.Y.Z`.
A tag that already has a release is refused, and checked again when publishing, since the
approval can come hours later. A second run for one tag waits for the first. A tag pushed by
hand also starts the release; a manual run on a branch builds and checks but signs and
publishes nothing.
