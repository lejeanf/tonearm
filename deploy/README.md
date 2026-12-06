# deploy/

Files that run on the machine, not in CI. The step-by-step guide is
[`docs/DEPLOYMENT.md`](../docs/DEPLOYMENT.md).

| File | State |
|---|---|
| `proxmox-setup.sh` | Run as root on a Proxmox VE 8/9 host. Creates a new unprivileged Debian 13 LXC (idempotent, never touches a container it did not create), pushes the binary, unit and config into it and runs `linux-setup.sh` there. `--binary PATH` or `--version vX.Y.Z` (SHA-256 and minisign checked), `--ctid N` to upgrade the binary of an existing install, `--ctid N --configure` to add the music share, sound card and hook script to a container this script created (changes printed first, container stopped and started), `--dry-run`. |
| `proxmox.env.example` | Every setting of `proxmox-setup.sh`, each explained. Copy to `proxmox.env` (git-ignored). |
| `linux-setup.sh` | The in-container installer, also usable on any Debian or Ubuntu machine with systemd: the `tonearm` user, `/usr/local/bin/tonearm`, the unit, `/etc/tonearm/config.toml`, start, health check. `--dry-run`, `--binary-only`, `--force-config`. Since M1 it also installs MPD (`mpd.conf`, hardened drop-in, password credential) and the music group; `MPD=0` skips that. |
| `lib/common.sh` | Logging, dry-run and validation helpers shared by both scripts. |
| `tonearm.service` | The hardened systemd unit. `systemd-analyze security` rates it **1.7 OK** as a user-manager approximation; check it again on the real host with `systemd-analyze security tonearm`. |
| `minisign.pub` | The release public key the updater pins. **A placeholder until the maintainer generates the real key** (`docs/RELEASING.md`); the release workflow refuses to sign while it is a placeholder. |

## What lands when

| Milestone | What |
|---|---|
| M1 (done) | The installer gains MPD: the `mpd` drop-in and its hardening, the sound card and the music share (`--configure` for an existing container). |
| M2 | `tonearm-update`: the root updater (shell script, systemd timer and path units). It downloads a release, verifies the minisign signature and the SHA-256 sum, swaps the binary atomically, checks `/api/health` and rolls back on failure. `linux-setup.sh` has a marked hook (`install_updater`) for it. |
| M6 | The final setup script for the production container, and the switch-back rehearsal. |

Until M2 an upgrade is `deploy/proxmox-setup.sh --ctid N --binary PATH` (or `--version`).
Until the first release exists and `minisign.pub` holds the real key, install from a binary
you built yourself.

## Shell scripts

`make lint` runs `shellcheck -x` over `deploy/*.sh` and `scripts/*.sh` (CI does the same).
`lib/common.sh` is covered through `source=` directives in the scripts that load it.
