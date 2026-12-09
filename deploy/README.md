# deploy/

Files that run on the machine, not in CI. The step-by-step guides are
[`docs/INSTALL.md`](../docs/INSTALL.md) (any Linux) and
[`docs/DEPLOYMENT.md`](../docs/DEPLOYMENT.md) (Proxmox).

| File | State |
|---|---|
| `proxmox-setup.sh` | Run as root on a Proxmox VE 8/9 host. Creates a new unprivileged Debian 13 LXC (idempotent, never touches a container it did not create), pushes the binary, unit and config into it and runs `linux-setup.sh` there. `--binary PATH` or `--version vX.Y.Z` (SHA-256 and minisign checked), `--ctid N` to upgrade the binary of an existing install, `--ctid N --configure` to add the music share, sound card and hook script to a container this script created (changes printed first, container stopped and started), `--env FILE` for another settings file, `--dry-run`. |
| `beta-ct.sh` | Run as root on the Proxmox host. Creates the **beta** container next to production through `proxmox-setup.sh`: fixed address, MPD streaming over HTTP (no sound card), the music share read-only, the updater off, root SSH by one key only, optionally a one-time copy of production's state. Idempotent; `--destroy`, `--reset`, `--dry-run`. Builds reach it with `scripts/beta-deploy.sh` ([`docs/DEVELOPMENT.md`](../docs/DEVELOPMENT.md), "Beta environment"). |
| `proxmox.env.example` | Every setting of `proxmox-setup.sh`, each explained. Copy to `proxmox.env` (git-ignored). |
| `linux-setup.sh` | The installer, for any Linux with systemd and inside the Proxmox container; releases publish it as `install.sh`. Alone, it downloads and verifies a release; then asks its questions (`--yes`: from the environment), sets up the `tonearm` user, the binary, the units, `config.toml` and MPD, and keeps what is configured. `--upgrade`, `--reconfigure`, `--env FILE`, `--force-config`, `--dry-run`. |
| `lib/common.sh` | Logging, dry-run and validation helpers shared by both scripts. |
| `tonearm.service` | The hardened systemd unit. `systemd-analyze security` rates it **1.7 OK** as a user-manager approximation; check it again on the real host with `systemd-analyze security tonearm`. |
| `tonearm-update.path`, `tonearm-update.service` | The updater's root helper: the path unit starts the service when Tonearm writes `/var/lib/tonearm/update-request`; the service runs `tonearm update-apply`, which re-verifies the staged release, swaps the binary, restarts Tonearm, checks `/api/health` and rolls back on failure. Installed by `linux-setup.sh` (also with `--binary-only`) and pushed by `proxmox-setup.sh` (also with `--ctid N`). |
| `tonearm-host.path`, `tonearm-host.service` | The root helper behind Settings > Library (music folder) and Playback (audio output): `tonearm host-apply`. Installed by the same two scripts. |
| `minisign.pub` | The release public key the updater pins (compiled in; also copied to `/etc/tonearm/minisign.pub`). **A placeholder until the maintainer generates the real key** (`docs/RELEASING.md`); the release workflow refuses to sign while it is a placeholder. |

## What lands when

| Milestone | What |
|---|---|
| M1 (done) | The installer gains MPD: the `mpd` drop-in and its hardening, the sound card and the music share (`--configure` for an existing container). |
| 0.1.0 (done) | The updater: Settings > Updates, `tonearm-update.{path,service}` (see `docs/DEPLOYMENT.md`, section 11a). |
| M6 | The final setup script for the production container, and the switch-back rehearsal. |

Without the updater (or to repair an install) an upgrade is
`deploy/proxmox-setup.sh --ctid N --binary PATH` (or `--version`). Until the first release
exists and `minisign.pub` holds the real key, install from a binary you built yourself.

## Shell scripts

`make lint` runs `shellcheck -x` over `deploy/*.sh` and `scripts/*.sh` (CI does the same).
`lib/common.sh` is covered through `source=` directives in the scripts that load it.
