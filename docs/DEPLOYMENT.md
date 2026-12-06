# Deploying Tonearm on Proxmox VE (first test install)

This guide installs Tonearm in a **new, separate, unprivileged Debian 13 container** on a
Proxmox VE 8 or 9 host. It does not touch any existing container.

> **What you get in this version.** The server and the web interface, serving **sample data**.
> There is no music player yet: MPD, the sound card and the music share are set up in
> milestone M1 (see [ROADMAP.md](ROADMAP.md)). This install proves the container, the
> hardened systemd unit, the network access and the install and upgrade path. Nothing here
> needs a sound card or a music share.

The scripts are `deploy/proxmox-setup.sh` (on the host) and `deploy/linux-setup.sh` (inside
the container; the first script pushes and runs it for you). Addresses below
(`192.0.2.x`, `tonearm.example.lan`) are documentation examples: use your own.

## 1. Prerequisites

On the Proxmox host:

- Proxmox VE 8 or 9, with a root shell (web UI shell, SSH or console).
- A Linux bridge for the LAN (normally `vmbr0`), a storage that can hold container disks
  (`local-lvm`, `local-zfs`...) and one that can hold templates (`local`).
- Internet access from the host (the Debian 13 template is downloaded with `pveam`) and from
  the container (the installer may `apt install curl`).
- `git` or another way to copy this repository to the host (section 3).
- A free container ID and, if you want a fixed address, a free IP address.

To build the binary yourself (section 2) you also need, on a build machine (WSL or any
Linux): Rust 1.88 or newer, `rustup target add wasm32-unknown-unknown
x86_64-unknown-linux-musl`, `cargo install --locked trunk` and `musl-tools`.

## 2. Get the binary

The server is one static x86_64 file with the web interface inside. Use **one** of:

### Option A: build it (works today)

There is no release yet, so build it. In the repository checkout, in WSL or Linux:

```sh
rustup target add wasm32-unknown-unknown x86_64-unknown-linux-musl
cargo install --locked trunk          # once
sudo apt install musl-tools           # once (Debian, Ubuntu, WSL Ubuntu)

make musl
file target/x86_64-unknown-linux-musl/release/tonearm
```

`make musl` builds the interface with trunk, then the server with
`cargo build --release --locked --target x86_64-unknown-linux-musl -p tonearm`. The `file`
line must say `statically linked` (or `static-pie linked`); the setup script refuses any
other build. Copy the result to the Proxmox host:

```sh
scp target/x86_64-unknown-linux-musl/release/tonearm root@pve.example.lan:/root/tonearm.bin
```

### Option B: download a release (once one exists)

`proxmox-setup.sh --version vX.Y.Z` downloads
`tonearm-vX.Y.Z-x86_64-unknown-linux-musl` and `SHA256SUMS` from the GitHub release of
`lejeanf/tonearm` and checks the SHA-256 sum. It also checks the minisign signatures when
`deploy/minisign.pub` holds the real release key **and** `minisign` is installed on the host
(`apt install minisign`). Otherwise it warns, loudly, that only the sum was checked. Until
the first release is published and the key is generated ([RELEASING.md](RELEASING.md)),
use option A.

## 3. Copy the repository to the host

The scripts need the repository files next to them (`deploy/`, `config.example.toml`). On
the host:

```sh
git clone https://github.com/lejeanf/tonearm.git
cd tonearm
```

If the repository is private, or you want the exact working tree you built from, copy it
instead from the build machine (the binary does not need to be inside it):

```sh
rsync -a --exclude target --exclude .git --exclude node_modules ./ root@pve.example.lan:/root/tonearm-src/
```

and `cd /root/tonearm-src` on the host. Every command below runs on the host, in that
directory, as root.

## 4. Fill in `deploy/proxmox.env`

```sh
cp deploy/proxmox.env.example deploy/proxmox.env
nano deploy/proxmox.env
```

The file is plain shell: `NAME=value`, no spaces around `=`, `#` starts a comment, and a
value with spaces or commas followed by spaces needs quotes. Leave a variable out to get its
default. The example file explains every variable too; this is the same list:

| Variable | What it is | Default | Example |
|---|---|---|---|
| `CTID` | ID of the new container. Must not be used by any container or VM (`pct list`, `qm list`). Empty: the next free ID. | next free | `210` |
| `CT_HOSTNAME` | Host name inside the container; `<name>` and `<name>.local` are accepted as Host names. Letters, digits, hyphens. | `tonearm` | `tonearm` |
| `BRIDGE` | Proxmox bridge the container plugs into (`ip -br link show type bridge`). | `vmbr0` | `vmbr0` |
| `IP` | `dhcp`, or a fixed `address/prefix`. | `dhcp` | `192.0.2.50/24` |
| `GATEWAY` | Router address. Required for a fixed `IP`, ignored for `dhcp`. | empty | `192.0.2.1` |
| `DNS` | DNS server for the container. Empty: the host's. | empty | `192.0.2.1` |
| `STORAGE` | Storage for the root disk (`pvesm status`). | `local-lvm` | `local-zfs` |
| `TEMPLATE_STORAGE` | Storage for the Debian 13 template download. | `local` | `local` |
| `CORES` | CPU cores. | `1` | `1` |
| `MEMORY_MB` | Memory in MiB, at least 128. The server idles far below that; the unit caps it at 256 MiB. | `512` | `512` |
| `ROOTFS_GB` | Root disk size in GiB. | `4` | `4` |
| `ONBOOT` | `1`: start with the host, `0`: do not. | `1` | `1` |
| `SSH_KEY_FILE` | Public key file on the host added to the container's root, for SSH. Empty: none (use `pct enter`). | empty | `/root/.ssh/id_ed25519.pub` |
| `HTTP_BIND` | `address:port` the server listens on inside the container. Port 1024 or higher. | `0.0.0.0:8080` | `0.0.0.0:8080` |
| `EXTRA_ALLOWED_HOSTS` | More names you will type in the browser, comma separated (section 10, "421"). The host name, IP addresses, `localhost` and `*.local` need no entry. | empty | `tonearm.example.lan` |
| `TRUSTED_PROXIES` | Reverse proxies in front of Tonearm; their `X-Forwarded-*` headers are then trusted. Empty when you connect directly. | empty | `192.0.2.10,192.0.2.0/28` |
| `ADMIN_TOKEN` | `true`: only paired devices may use admin actions (section 8). `false`: everyone on the network. | `false` | `false` |
| `CUEMIX_URL` | Optional. Address of your cuemix-web server, so the room card works from the first start (section 7a). `http://host[:port]`, plain http, no path. | empty | `http://192.0.2.20:8080` |

A minimal file for a fixed address:

```sh
CTID=210
IP=192.0.2.50/24
GATEWAY=192.0.2.1
EXTRA_ALLOWED_HOSTS=tonearm.example.lan
```

## 5. Dry run

Nothing is changed, every action is printed:

```sh
deploy/proxmox-setup.sh --dry-run --binary /root/tonearm.bin
```

Check the `pct create` line (ID, address, bridge, storage), the `pct push` lines and the
final `pct exec ... linux-setup.sh` line. The script already validated every setting (a
typo in an address or a missing bridge stops it here), and it refuses an ID that is in use.

## 6. Real run

```sh
deploy/proxmox-setup.sh --binary /root/tonearm.bin
```

What it does, in order: downloads the Debian 13 template if the template storage has none;
creates the container (unprivileged, nesting on, no swap, tag `tonearm`, description marked
so a later run recognises it); starts it and waits for its network; pushes the binary, the
unit, the example config and the installer; runs the installer, which creates the `tonearm`
user, installs `/usr/local/bin/tonearm` and the unit, writes `/etc/tonearm/config.toml`,
starts the service and waits for `/api/health`; removes the pushed files. Running it again
is safe: it recognises its own container and reinstalls without touching the config.

It ends with the URL. The script never destroys anything and never modifies a container it
did not create.

## 7. Open the interface

Open `http://<container address>:8080/` (for example `http://192.0.2.50:8080/`) in a
browser on the same network. You should see the Tonearm interface with **sample data**:
nothing plays, because there is no MPD yet. `http://tonearm.local:8080/` works too when
mDNS (Bonjour, Avahi) is available on your devices; the container does not run an mDNS
responder itself, so use the address if it does not resolve.

Quick check from the host:

```sh
pct exec <CTID> -- curl -fsS http://127.0.0.1:8080/api/health
```

returns `{"status":"ok","version":"...","uptime_s":...}`.

### 7a. Connect the room (cuemix-web)

The room card at the top of Settings (Monitors and Headphones) controls your **cuemix-web**
server. There is nothing to install or pair on its side: Tonearm only needs its address.

- **In the interface:** Settings, **Connect cuemix-web** (or Advanced settings, then
  **cuemix-web**), type the address (for example `http://192.0.2.20:8080`) and press Enter or
  leave the field. A check says it was saved; the status line under it reads **Connected**
  with the cuemix-web version once the link is up. It applies at once and survives restarts
  (it is saved in `/var/lib/tonearm/settings.json`). An empty address turns the room off.
- **At install time:** set `CUEMIX_URL` in `deploy/proxmox.env` (or `deploy/linux-setup.env`);
  it is written to `[room] cuemix_url` in `/etc/tonearm/config.toml`. The same key can be
  edited by hand, or overridden with `TONEARM_CUEMIX_URL`. An address saved in the interface
  wins over the file.

Use the server's **IP address** (or a name it answers to): cuemix-web refuses host names it
does not know (HTTP 421). Only plain `http://` addresses are supported, and an address typed in the interface cannot
be this machine itself (`localhost`, `127.x`), link-local or multicast; a cuemix-web on the same
machine can be set in `config.toml` (`[room] cuemix_url`) or `CUEMIX_URL` instead. If the status stays
red, check from the Tonearm container that `curl http://<address>/api/v1/summary` answers.

## 8. Pairing and the admin token

With `ADMIN_TOKEN=false` (the default) there is nothing to pair: every device on the network
may use admin actions, of which there are none yet in this version.

With `ADMIN_TOKEN=true` the server creates a 64-character token in
`/var/lib/tonearm/secrets.json` on first start. The token is **never written to the
journal** (the log only says it exists). Print the pairing link when you need it:

```sh
pct exec <CTID> -- runuser -u tonearm -- /usr/local/bin/tonearm --config /etc/tonearm/config.toml --pair-link
```

The link looks like `http://tonearm.local:8080/#pair=<token>`. Open it once on each device
that may use admin actions; the token is in the part after `#`, which browsers never send
to a server. If `.local` does not resolve, replace the host with the container's address and
keep the `#pair=...` part. Treat the link like a password; do not paste it into chats or
tickets. To turn the token on after the install, edit `/etc/tonearm/config.toml`
(`admin_token = true`) and `systemctl restart tonearm`.

## 9. Logs, health and hardening

All commands work from the host with `pct exec <CTID> --` in front, or inside
`pct enter <CTID>`:

```sh
journalctl -u tonearm -f                    # live log
journalctl -u tonearm -n 50 --no-pager      # last 50 lines
systemctl status tonearm
curl -fsS http://127.0.0.1:8080/api/health
systemd-analyze security tonearm            # exposure score of the unit
```

`systemd-analyze security tonearm` on the real host is a measurement worth recording: the
unit is rated as an approximation in `deploy/README.md`, and a container may report
differently from the machine it was tested on. A healthy start logs `configuration loaded`
and `tonearm X.Y.Z running`.

## 10. Troubleshooting

| Symptom | Cause and fix |
|---|---|
| Browser shows `421 Misdirected Request` | The `Host` you typed (a DNS name, a reverse-proxy name) is not accepted: this blocks DNS-rebinding pages. IP addresses, `localhost`, `*.local` and the container's host name always work. Add the name to `EXTRA_ALLOWED_HOSTS`, then edit the installed file: `pct enter <CTID>`, `apt install nano` if you want it (or use `vi`), change `allowed_hosts = ["tonearm.example.lan"]` in `/etc/tonearm/config.toml` and run `systemctl restart tonearm`. A re-run of the setup keeps an existing config, so the environment values only apply to a fresh install. |
| `ID ... is already used by a guest this script did not create` | Safety stop. Pick a free `CTID` in `proxmox.env` (or leave it empty). Use `--ctid N` only to upgrade the binary of a Tonearm install you want to change. |
| `bridge ... does not exist`, `storage ... not found` | Fix `BRIDGE` or `STORAGE` with the names from `ip -br link show type bridge` and `pvesm status`. |
| `... already answers a ping` | The fixed `IP` is in use. Choose a free one. |
| `... has no default route after 120 s` | The container has no network: check `BRIDGE`, `GATEWAY`, the DHCP server and, with a fixed address, the prefix length. |
| `pveam` cannot find or download the template | `pveam update`, then `pveam available --section system \| grep debian-13`. The host needs internet and `TEMPLATE_STORAGE` must allow templates. |
| Service fails with `status=226/NAMESPACE` or `status=218/CAPABILITIES` | The unit's sandbox needs namespaces inside the container. The script creates it with `nesting=1`; check `pct config <CTID>` shows `features: nesting=1`. For an existing container, `pct set <CTID> --features nesting=1` and restart it. |
| `cannot bind HTTP on ...` in the journal | Port in use, or below 1024 (the service has no capabilities). Use a port of 1024 or higher and a reverse proxy for 80 or 443. |
| `Address already in use` after changing the port | Another process holds it: `ss -ltnp` in the container. |
| `/api/health` does not answer within 30 s | `journalctl -u tonearm -n 50`. A config error is printed at the start. Typos in `config.toml` keys are warnings, bad values are errors. |
| The SHA-256 or signature check fails (`--version`) | Do not install it. Re-download; if it repeats, report it ([SECURITY.md](../SECURITY.md)). |
| A warning that `minisign.pub` is the placeholder or that minisign is missing | Only the SHA-256 sum was checked, and it comes from the same place as the binary. Acceptable for a test with a binary you built yourself; install `minisign` (and wait for the real key) before relying on a download. |

## 11. Upgrade the binary

Build or download the new binary (section 2), copy it to the host, then:

```sh
deploy/proxmox-setup.sh --dry-run --ctid <CTID> --binary /root/tonearm.bin
deploy/proxmox-setup.sh --ctid <CTID> --binary /root/tonearm.bin
# or: deploy/proxmox-setup.sh --ctid <CTID> --version vX.Y.Z
```

`--ctid` is the only way the script touches an existing container: it pushes the binary
(replacing it atomically), restarts the service and waits for `/api/health`. The config,
the user, the unit and the container settings are left as they are. If you changed
`deploy/tonearm.service` in a new checkout, re-run without `--ctid` instead (it recognises
its own container, keeps the config and reinstalls the unit). The automatic updater
(signed releases, rollback) arrives in M2; the marked hook is `install_updater` in
`deploy/linux-setup.sh`.

## 12. Uninstall

The scripts never delete anything. To remove the test install, run these yourself on the
host. **They permanently destroy the container and everything in it**, so check the ID
first with `pct list` and `pct config <CTID>`:

```sh
pct stop <CTID>
pct destroy <CTID> --purge
```

The Debian template stays on the template storage; remove it from the web UI (storage >
CT Templates) if you want the space back. `deploy/proxmox.env` is a local file; delete it
with the checkout when you are done.

## 13. Install on another machine (no Proxmox)

On any Debian or Ubuntu machine with systemd, as root, from a checkout:

```sh
deploy/linux-setup.sh --dry-run --binary ./tonearm
HTTP_BIND=0.0.0.0:8080 EXTRA_ALLOWED_HOSTS=tonearm.example.lan deploy/linux-setup.sh --binary ./tonearm
```

The settings are the same names as in section 4 (`HTTP_BIND`, `EXTRA_ALLOWED_HOSTS`,
`TRUSTED_PROXIES`, `ADMIN_TOKEN`, `CUEMIX_URL`, plus `SERVER_HOSTNAME`). `deploy/linux-setup.sh --help`
lists the flags.

## What is where in the container

| Path | Content | Owner and mode |
|---|---|---|
| `/usr/local/bin/tonearm` | The binary | root, 0755 |
| `/etc/systemd/system/tonearm.service` | The hardened unit | root, 0644 |
| `/etc/tonearm/config.toml` | Configuration, generated from `config.example.toml` | root:tonearm, 0640 (the service can read it, not rewrite it) |
| `/var/lib/tonearm/` | State: secrets (`secrets.json`, 0600), later favourites and caches | tonearm, 0700 (created by systemd) |

The service runs as the `tonearm` system user with no capabilities, a read-only file system
except its state directory, no devices and a system-call filter; the unit's comments explain
each setting.
