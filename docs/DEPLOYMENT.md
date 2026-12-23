# Deploying Tonearm on Proxmox VE (first test install)

This guide installs Tonearm in a **new, separate, unprivileged Debian 13 container** on a
Proxmox VE 8 or 9 host. It does not touch any existing container.

> **What you get.** The server and the web interface, with MPD installed in the same
> container. A music share and a sound card are optional: without them MPD runs with a
> silent output, which is enough to prove the container, the hardened units, the network
> access and the install and upgrade path. Section 12 adds the share and the sound card.

> **When to use this container.** Test changes on a local instance first
> ([DEVELOPMENT.md](DEVELOPMENT.md)); it is isolated per branch. Use the Proxmox container for
> what needs the real thing: the sound card, the real music share, the Shelly plug, the installer
> itself, and release candidates.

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
Linux): Rust 1.89 or newer, `rustup target add wasm32-unknown-unknown
x86_64-unknown-linux-musl`, `cargo install --locked trunk`, `wasm-split-cli`
(`sh scripts/install-wasm-split.sh`) and `musl-tools`.

## 2. Get the binary

The server is one static x86_64 file with the web interface inside. Use **one** of:

### Option A: build it

In the repository checkout, in WSL or Linux:

```sh
rustup target add wasm32-unknown-unknown x86_64-unknown-linux-musl
cargo install --locked trunk          # once
sh scripts/install-wasm-split.sh      # once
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

### Option B: download a release

`proxmox-setup.sh --version vX.Y.Z` downloads
`tonearm-vX.Y.Z-x86_64-unknown-linux-musl` and `SHA256SUMS` from the GitHub release of
`lejeanf/tonearm` and checks the minisign signatures with the release keys in `deploy/`
(`minisign-next.pub` for any version, `minisign.pub` for a `0.x` version only, and only while
the container runs a `0.x` Tonearm or none), then the SHA-256 sum ([RELEASING.md](RELEASING.md)). It needs `minisign`
on the host (`apt install minisign`) and refuses to install without it: the sum alone comes
from the same place as the binary.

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
| `HWADDR` | Fixed MAC address of the container's network card, so the router can reserve its address before it exists. Empty: Proxmox picks one. | empty | `BC:24:11:00:00:01` |
| `TAGS` | Proxmox tags, separated by `;`. | `tonearm` | `tonearm;beta` |
| `SSH_KEY_FILE` | Public key file on the host added to the container's root, for SSH. Empty: none (use `pct enter`). | empty | `/root/.ssh/id_ed25519.pub` |
| `HTTP_BIND` | `address:port` the server listens on inside the container. Port 1024 or higher. | `0.0.0.0:8080` | `0.0.0.0:8080` |
| `EXTRA_ALLOWED_HOSTS` | More names you will type in the browser, comma separated (section 10, "421"). The host name, IP addresses, `localhost` and `*.local` need no entry. | empty | `tonearm.example.lan` |
| `TRUSTED_PROXIES` | Reverse proxies in front of Tonearm; their `X-Forwarded-*` headers are then trusted. Empty when you connect directly. | empty | `192.0.2.10,192.0.2.0/28` |
| `ADMIN_TOKEN` | `true`: only paired devices may use admin actions (section 8). `false`: everyone on the network. | `false` | `false` |
| `MUSIC_HOST_DIR` | Directory on the host with the music, bind-mounted into the container (section 12). Empty: no share. | empty | `/srv/media/music` |
| `MUSIC_CT_DIR` | Where the share appears in the container. Keep the old player's path so stickers carry over. | `/mnt/music` | `/mnt/music` |
| `MUSIC_UID`, `MUSIC_GID` | Numeric owner of the music files on the host (`stat -c '%u %g' DIR`), mapped 1:1 into the container. Required with `MUSIC_HOST_DIR`; `/etc/subuid` and `/etc/subgid` need `root:<id>:1`. | empty | `1000`, `1000` |
| `MUSIC_READONLY` | `1`: mount the share read-only (`ro=1`); Tonearm can then not write covers or downloads into it. | `0` | `1` |
| `SOUND` | `1`: pass the host's sound card through. `0`: MPD gets a silent null output (or the HTTP stream below). | `0` | `1` |
| `MPD_HTTPD_PORT` | With `SOUND=0`: MPD streams what it plays as MP3 320k over HTTP on this port (`http://<container>:<port>/`) instead of the null output. Empty: no stream. | empty | `8000` |
| `MPD_ALSA_DEVICE` | The ALSA device MPD plays on (`aplay -L`). | `hw:0,0` | `hw:0,0` |
| `MPD_RELEASE_CARD` | `1`: MPD gives the card back when playback stops. | `1` | `1` |
| `HOST_AUDIO_GID` | Group id of the host's `audio` group (`getent group audio`), mapped 1:1 with `SOUND=1`. | `29` | `29` |
| `HOOKSCRIPT` | Proxmox hook script `storage:snippets/name.sh` (must exist and be executable), set with `pct set --hookscript`. | empty | `local:snippets/amp.sh` |
| `CUEMIX_URL` | Optional. Address of your cuemix-web server, so the room card works from the first start (section 7a). `http://host[:port]`, plain http, no path. | empty | `http://192.0.2.20:8080` |

A minimal file for a fixed address:

```sh
CTID=210
IP=192.0.2.50/24
GATEWAY=192.0.2.1
EXTRA_ALLOWED_HOSTS=tonearm.example.lan
```

The same with the music share and the sound card (section 12):

```sh
MUSIC_HOST_DIR=/srv/media/music
MUSIC_UID=1000
MUSIC_GID=1000
SOUND=1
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
installs and starts MPD, starts the service and waits for `/api/health`; removes the pushed
files. The installer asks nothing here: its answers come from `deploy/proxmox.env`
([INSTALL.md](INSTALL.md) describes it). Running it again is safe: it recognises its own
container and reinstalls without touching the config. (An existing container's music share, sound card and hook script are
**not** applied by a plain re-run: section 12 explains `--configure`.)

It ends with the URL. The script never destroys anything and never modifies a container it
did not create.

## 7. Open the interface

Open `http://<container address>:8080/` (for example `http://192.0.2.50:8080/`) in a
browser on the same network. You should see the Tonearm interface. A thin strip "Reconnecting to player" means the
server cannot reach MPD (section 10). `http://tonearm.local:8080/` works too when
mDNS (Bonjour, Avahi) is available on your devices; the container does not run an mDNS
responder itself, so use the address if it does not resolve.

Quick check from the host:

```sh
pct exec <CTID> -- curl -fsS http://127.0.0.1:8080/api/health
```

returns `{"status":"ok","version":"...","uptime_s":...,"mpd_connected":true}`; the status is
`degraded` while MPD cannot be reached.

### 7a. Connect the room (cuemix-web)

This is optional: without it the top of Settings is the player's own volume. The room card
(Monitors and Headphones) controls your **cuemix-web**
server. There is nothing to install or pair on its side: Tonearm only needs its address.

- **In the interface:** Settings, Advanced settings, then **cuemix-web**, type the address (for example `http://192.0.2.20:8080`) and press Enter or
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
may use admin actions. Today those are the radio imports (`/api/radio/import/*`).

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

## 8a. Importing myMPD favourites from the command line

The web interface can import a myMPD favourites file (**Settings → Radios → Import**). On a
box without a browser at hand, the binary does the same:

```sh
# copy webradio_favorites.mpack (myMPD: usually /var/lib/mympd/tags/) or an .m3u/.pls file
pct push <CTID> webradio_favorites.mpack /tmp/webradio_favorites.mpack
pct exec <CTID> -- chmod 644 /tmp/webradio_favorites.mpack
# look first: lists what is new, already there, or refused, and writes nothing
pct exec <CTID> -- runuser -u tonearm -- /usr/local/bin/tonearm --config /etc/tonearm/config.toml import-mympd /tmp/webradio_favorites.mpack --dry-run
# then for real
pct exec <CTID> -- runuser -u tonearm -- /usr/local/bin/tonearm --config /etc/tonearm/config.toml import-mympd /tmp/webradio_favorites.mpack
pct exec <CTID> -- rm /tmp/webradio_favorites.mpack
```

It runs as the `tonearm` user and writes `radios.json` in the state directory
(`/var/lib/tonearm/`), adding only stations you do not have yet, so running it twice is
harmless. It is safe while the service runs: the file is replaced atomically and the server
re-reads it when it changes (open pages update on their next change or reload). It exits
with an error, and writes nothing, for a file it cannot read, and refuses to touch a
`radios.json` it cannot understand (damaged, or from a newer Tonearm); the server does the
same and says so in the log.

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
| The strip "Reconnecting to player" stays, or health says `degraded` | The server cannot reach MPD. In the container: `systemctl status mpd`, `journalctl -u mpd -n 50`, `ls -l /run/tonearm-mpd/` (the socket, directory `mpd:tonearm` 0750). A wrong password shows as an authentication error in `journalctl -u tonearm`; `/etc/tonearm/mpd_password` and `/etc/mpd.conf` must carry the same password (re-running the installer rewrites `mpd.conf` from the password file). |
| The setup stops and prints `echo "root:1000:1" >> /etc/subuid` lines | The host does not yet allow root to map those ids (section 12). Run exactly the printed lines, then re-run. The script never edits those files. |
| A play command does nothing, or MPD logs `Failed to open ALSA device` | Another player holds the sound card (stop it, section 12), the device name is wrong (`aplay -L`, `MPD_ALSA_DEVICE`), or the card is not passed through (`SOUND=1` and `ls -l /dev/snd` in the container). |
| `cannot bind HTTP on ...` in the journal | Port in use, or below 1024 (the service has no capabilities). Use a port of 1024 or higher and a reverse proxy for 80 or 443. |
| `Address already in use` after changing the port | Another process holds it: `ss -ltnp` in the container. |
| `/api/health` does not answer within 30 s | `journalctl -u tonearm -n 50`. A config error is printed at the start. Typos in `config.toml` keys are warnings, bad values are errors. |
| The SHA-256 or signature check fails (`--version`) | Do not install it. Re-download; if it repeats, report it ([SECURITY.md](../SECURITY.md)). |
| "minisign is not installed" or "not a release key" (`--version`) | `apt install minisign` on the host, and use a checkout whose `deploy/minisign.pub` is the release key. For a binary you built yourself, use `--binary`. |

## 11. Upgrade the binary

Build or download the new binary (section 2), copy it to the host, then:

```sh
deploy/proxmox-setup.sh --dry-run --ctid <CTID> --binary /root/tonearm.bin
deploy/proxmox-setup.sh --ctid <CTID> --binary /root/tonearm.bin
# or: deploy/proxmox-setup.sh --ctid <CTID> --version vX.Y.Z
```

`--ctid` (alone) is the lightest way to touch an existing container: it pushes the binary
(replacing it atomically), restarts the service and waits for `/api/health`. The config,
the user, the unit and the container settings are left as they are. If you changed
`deploy/tonearm.service` in a new checkout, re-run without `--ctid` instead (it recognises
its own container, keeps the config and reinstalls the unit). `--ctid` also installs or
refreshes the helper units (updater and Settings) and the release key (next section), so an upgrade of
an existing container gains the updater with the same command.

### 11a. The updater (Settings > Updates)

Once a signed release exists, Tonearm updates itself from **Settings > Updates**: it checks
the releases of `lejeanf/tonearm` on GitHub (daily by default; 6 h, 12 h, daily or weekly),
lists them with their notes, and installs or rolls back on request. Automatic installs are
off by default and only ever take the newest **stable** release; betas (pre-releases) are
shown only when you ask for them and are always installed by hand.

The work is split so the service itself never gains any privilege:

1. **The service** (user `tonearm`, no capabilities) downloads the release binary,
   `SHA256SUMS` and their two `.minisig` signatures, checks the signatures against the
   release key and the binary against the signed sum, puts the files in
   `/var/lib/tonearm/update-staged/` and writes the request `/var/lib/tonearm/update-request`.
2. **`tonearm-update.path`** notices the request and starts **`tonearm-update.service`**, a
   short root job (`tonearm update-apply`, sandboxed: it can write only `/usr/local/bin`,
   `/var/lib/tonearm` and its own `/var/lib/tonearm-update`). It treats the staged files as
   untrusted and checks both signatures and the sum again with its own copy of the key.
3. It keeps the running binary in `/var/lib/tonearm-update/`, swaps the new one in by an
   atomic rename, restarts `tonearm.service` and waits up to 60 s for `/api/health` to report
   the new version. If it does not, it puts the previous binary back, restarts again, and the
   page says **Rolled back** with the reason. After a good install the version that was
   running is kept as **Previous**, the one **Roll back** returns to.

Every step is written to `/var/lib/tonearm/update-status.json`, which the page follows.
With the admin token on, only a paired device can check, install or roll back.

The release keys are compiled into the binary from `deploy/minisign.pub` (trusted for `0.x`
releases only) and `deploy/minisign-next.pub` (trusted for any release). A binary whose
compiled-in current key does not parse reads `/etc/tonearm/minisign.pub`, which the installer
copies from the checkout; with neither, the page explains that nothing can be verified and installs
nothing. The page also says when
the helper units are missing: re-run the installer (`--ctid N` on Proxmox, or
`linux-setup.sh --binary-only` elsewhere).

Check the helper on the host:

```sh
systemctl status tonearm-update.path     # active (waiting)
journalctl -u tonearm-update -n 50       # the last install or rollback
cat /var/lib/tonearm/update-status.json
```

Rolling back by hand, if the interface itself does not come up: `cp
/var/lib/tonearm-update/tonearm.previous /usr/local/bin/tonearm && systemctl restart
tonearm` (as root), or install the older release with `--ctid N --version vX.Y.Z`.

## 12. The music share, the sound card and MPD (M1)

Tonearm plays through **MPD**, which the installer sets up inside the same container: the
unix socket is the only way in (no TCP port), the password is generated and handed to
Tonearm as a systemd credential, and MPD sees the music **read-only**. This section adds the
music share and the sound card to a new or an existing container.

### What the installer does

Inside the container (`deploy/linux-setup.sh`, run for you):

- installs the Debian `mpd` package and writes `/etc/mpd.conf`: unix socket
  `/run/tonearm-mpd/socket`, database, playlists, state and sticker files in `/var/lib/mpd`,
  `auto_update "no"`, the ffmpeg decoder, an ALSA output on `MPD_ALSA_DEVICE` and
  `always_on "no"` so that MPD releases the card when playback stops. With a cuemix-web
  server MPD leaves the volume alone (`mixer_type "none"`); without one it turns the card's
  own volume control, or scales the sound itself when the card has none. A second sound card
  (Settings > Playback) is a second ALSA output whose volume `tonearm-mixer.socket` turns
  (needs `alsa-utils`, which the installer adds).
  Without a sound card (`SOUND=0`) the output is a null output: the player runs, silently; with
  `MPD_HTTPD_PORT` it is an MP3 stream instead.
- masks Debian's own `mpd.socket`, and hardens `mpd.service` with a drop-in: the socket
  directory is owned by the group `tonearm` (0750), the whole file system is read-only for
  MPD except `/var/lib/mpd`, and the **music share is read-only for MPD** (`ReadOnlyPaths`).
- creates a group with the share's group id (`MUSIC_GID`) that `tonearm` (read and write)
  and `mpd` (read) both join, and lets `mpd` join `audio`.
- generates `/etc/tonearm/mpd_password` (root only, 0600) once and keeps it on re-runs; a
  drop-in gives it to the Tonearm service as the credential `mpd_password`.

### The music share: bind mount and id mapping

On the host (`deploy/proxmox-setup.sh`, from `deploy/proxmox.env`): `MUSIC_HOST_DIR` is
bind-mounted at `MUSIC_CT_DIR` (default `/mnt/music`, the same path as the old player so
that play counts and ratings keep their key). The script uses a **Proxmox mount point**
(`pct set <CTID> -mpN <dir>,mp=<path>`) rather than a raw `lxc.mount.entry` because it is
visible in the web UI and in `pct config`, Proxmox excludes it from backups, and `pct`
reports mistakes. The sound card is the exception: `/dev/snd` is a set of device nodes that
a mount point cannot express, so it uses `lxc.mount.entry`.

An unprivileged container shifts every id by 100000. To let the container's `tonearm` user
write to files that belong to a real user on the host, the script maps exactly
`MUSIC_UID` and `MUSIC_GID` **1:1** (and the host's `audio` group, id 29, when `SOUND=1`),
and everything else to `100000+`. It writes the `lxc.idmap` lines for you and prints them
before it does. Find the two ids with `stat -c '%u %g' <MUSIC_HOST_DIR>`.

Proxmox hands a container the host ids from 100000, 65536 of them. The script always writes both
a uid and a gid map, never rewrites a different map already in the container's configuration, and
inserts its lines before any snapshot section.

**The host must allow it.** Proxmox lets `root` use only the ids listed in `/etc/subuid` and
`/etc/subgid`. For `MUSIC_UID=1000` and `MUSIC_GID=1000` that is one line in each:

```sh
echo "root:1000:1" >> /etc/subuid
echo "root:1000:1" >> /etc/subgid
echo "root:29:1"   >> /etc/subgid     # only with SOUND=1
```

The script checks both files first. If a line is missing it **stops and prints exactly the
lines to add**; it never edits those host files itself. Adding the line only gives `root`
the right to map that one id; it opens nothing by itself.

### The sound card

`SOUND=1` adds `lxc.cgroup2.devices.allow: c 116:* rwm` (the ALSA device major) and
`lxc.mount.entry: /dev/snd dev/snd none bind,optional,create=dir`, so `/dev/snd` is visible
in the container, plus the 1:1 map of the host's `audio` group so that MPD may open it. Check
the device name on the host with `aplay -l` and `aplay -L` (the default `hw:0,0` is the first
card's first device), and set `MPD_ALSA_DEVICE` if yours differs.

**One player at a time.** A sound card that is opened in exclusive `hw:` mode serves only
one player. If the old player container (myMPD or another MPD) shares the card, stop it
(`pct stop <OLD>`) before you play from Tonearm, and the other way round. Tonearm's MPD is
configured to release the card when playback stops (`always_on "no"`); a paused MPD may keep
it open, so press stop (or let the queue end) before you switch players. This release
behaviour has not been verified on real hardware yet. The old container stays untouched.

### An existing container: the exact steps

`--ctid N --configure` brings a container **this script created** (its description carries
the marker) in line with `deploy/proxmox.env`. It refuses any other container. On the host,
in the checkout:

1. Copy the new binary to the host (section 2) and set the variables in `deploy/proxmox.env`:
   `MUSIC_HOST_DIR`, `MUSIC_UID`, `MUSIC_GID`, and for sound `SOUND=1` (plus
   `MPD_ALSA_DEVICE` and `HOST_AUDIO_GID` when yours differ). `HOOKSCRIPT=local:snippets/x.sh`
   is optional (the file must exist and be executable).
2. Rehearse. Nothing is changed; the container's config changes are listed:

   ```sh
   deploy/proxmox-setup.sh --dry-run --ctid <CTID> --configure --binary /root/tonearm.bin
   ```

3. If it stops with lines for `/etc/subuid` or `/etc/subgid`, run exactly those, then repeat
   step 2.
4. If the old player container uses the sound card, stop it: `pct stop <OLD>`.
5. Apply. The container is **stopped for the change and started again** (its network is down
   for about a minute), the config is edited, and MPD and the new Tonearm are installed:

   ```sh
   deploy/proxmox-setup.sh --ctid <CTID> --configure --binary /root/tonearm.bin
   ```

   Without `--binary` the installed binary stays as it is (it must already be a build with
   the player, version 0.9.0 or newer).
6. Check: `pct config <CTID>` shows the `mp0`, the `lxc.idmap` lines and the sound lines;
   `pct exec <CTID> -- systemctl status mpd tonearm --no-pager`; the interface shows no
   "Reconnecting to player" strip.
7. MPD builds its database the first time it starts. `auto_update` is off by design: after
   adding music, use **Rescan** in Tonearm (or `mpc update`). To keep the old play counts and ratings, copy the old sticker file
   (play counts and ratings) to `/var/lib/mpd/sticker.sql` **while MPD is stopped**
   (`systemctl stop mpd`; `chown mpd:audio`), then start MPD again.
8. To undo: `pct stop <CTID>`, delete the `mp0`, `hookscript` and `lxc.*` lines that step 2
   listed from `/etc/pve/lxc/<CTID>.conf` (or `pct set <CTID> --delete mp0`), and start it.
   The script never removes anything itself.

A second run is harmless: lines already present are left alone and a different id map
already in the container's config is **never rewritten** (the script tells you and stops).

### Verify the card and the share

```sh
pct exec <CTID> -- ls -ln /dev/snd                 # audio group (29), crw-rw----
pct exec <CTID> -- runuser -u mpd -- test -r /mnt/music && echo "mpd reads the share"
pct exec <CTID> -- runuser -u tonearm -- sh -c 'echo ok > /mnt/music/.tonearm-write-test && rm /mnt/music/.tonearm-write-test' && echo "tonearm writes"
# MPD's write protection is the service sandbox, so test inside MPD's own mount namespace:
pct exec <CTID> -- sh -c 'nsenter -t "$(systemctl show -p MainPID --value mpd)" -m -- runuser -u mpd -- touch /mnt/music/.mpd-write-test; echo "exit $? (must not be 0: read-only for mpd)"'
pct exec <CTID> -- systemctl restart mpd           # the interface reconnects within a few seconds, queue intact
```

## Direct links in Requests

Optional. For **Use a link** with the address of an audio file or zip, Tonearm needs a folder it
can write and Lidarr can read and move files out of, usually a folder on the share both see,
outside Lidarr's root folder. Inside the container:

1. In `/etc/tonearm/config.toml`:

   ```toml
   [lidarr]
   import_dir = "/srv/import"                  # as Tonearm sees it
   import_dir_in_lidarr = "/data/music/import" # as Lidarr sees it
   ```

2. Allow the service to write there: `systemctl edit tonearm`, then

   ```ini
   [Service]
   ReadWritePaths=/srv/import
   ```

3. `systemctl restart tonearm`.

Tonearm makes folders mode 0775 and files 0664, so give the folder a group that both Tonearm
and Lidarr belong to.

## 13. Uninstall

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

## 14. Install on another machine (no Proxmox)

[INSTALL.md](INSTALL.md): one downloaded file, guided questions. From a checkout, with your
own build: `sudo deploy/linux-setup.sh --binary ./tonearm`.

## What is where in the container

| Path | Content | Owner and mode |
|---|---|---|
| `/usr/local/bin/tonearm` | The binary | root, 0755 |
| `/etc/systemd/system/tonearm.service` | The hardened unit | root, 0644 |
| `/etc/tonearm/config.toml` | Configuration, generated from `config.example.toml` | root:tonearm, 0640 (the service can read it, not rewrite it) |
| `/etc/tonearm/cover-sources/` | Optional, made by you: [custom cover sources](ARCHITECTURE.md#custom-cover-sources), read at start | root:tonearm, 0750; files 0640 |
| `/etc/tonearm/minisign.pub` | The release key, used only when the compiled-in key does not parse | root, 0644 |
| `/etc/systemd/system/tonearm-update.{path,service}` | The updater's root helper and its trigger (section 11a) | root, 0644 |
| `/var/lib/tonearm-update/` | The kept binaries: `tonearm.previous` and its version | root, 0700 (created by systemd) |
| `/var/lib/tonearm/` | State: secrets (`secrets.json`, 0600), the Activity log (`activity.json`), later favourites and caches | tonearm, 0700 (created by systemd) |
| `/etc/mpd.conf` | MPD's configuration, written by the installer (the original is kept as `mpd.conf.dpkg-orig-tonearm`) | root:tonearm, 0640 |
| `/etc/tonearm/mpd_password` | The MPD password, given to the service as the credential `mpd_password` | root, 0600 |
| `/etc/systemd/system/mpd.service.d/tonearm.conf` | MPD's hardening and socket directory | root, 0644 |
| `/etc/systemd/system/tonearm.service.d/10-mpd.conf` | The MPD credential for the Tonearm service | root, 0644 |
| `/etc/systemd/system/tonearm.service.d/20-library.conf`, `mpd.service.d/zz-library.conf` | The music folder in each service's sandbox; Settings rewrites them | root, 0644 |
| `/etc/systemd/system/tonearm-host.{path,service}` | The [root helper](ARCHITECTURE.md#host-helper) behind Settings > Library and Playback | root, 0644 |
| `/usr/local/lib/tonearm/`, `/usr/local/sbin/tonearm-install` | A copy of the installer, to run again | root |
| `/run/tonearm-mpd/socket` | MPD's control socket (directory `mpd:tonearm`, 0750) | created by systemd |
| `/var/lib/mpd/` | MPD's database, playlists, state and sticker file | mpd:audio, 0750 |
| `/mnt/music` (`MUSIC_CT_DIR`) | The music share: read-write for `tonearm` (covers, and the changes asked for in Tags & names, Duplicates and Remove album from disk), read-only for MPD | the host's owner, mapped 1:1 |

The service runs as the `tonearm` system user with no capabilities, a read-only file system
except its state directory, no devices and a system-call filter.

### The units' settings

`tonearm.service`:

- MPD is reached over its unix socket; the unit starts without it and reconnects.
- systemd creates and owns `/var/lib/tonearm`. `/etc/tonearm` is deliberately not a
  `ConfigurationDirectory=`: the installer creates it `root:tonearm` 0750 with `config.toml`
  0640, so the service reads its configuration and never rewrites it, and one place sets those
  permissions.
- The music folder is the one extra place Tonearm writes. The installer's drop-in adds its
  `ReadWritePaths=`; without the installer, add `ReadWritePaths=` for it yourself. Reading
  needs nothing.
- No devices (MPD owns the sound card), no other processes, no kernel settings, no namespaces,
  no realtime scheduling and no writable and executable memory: the WebAssembly interface runs
  in the browser and the server compiles nothing at run time.
- Only the system calls and address families of a network service with a unix-socket client.
- The port is 1024 or higher, as no capability is granted; port 80 needs a reverse proxy.
- Memory, task and file limits keep a flood of connections from taking the container down.

`tonearm-update.path` and `.service`:

- The unprivileged service writes one line, `install X.Y.Z` or `rollback`. The helper reads it
  as untrusted input and removes it first; `ExecStopPost` removes it whatever happened, so the
  path unit does not fire again (`rm` removes a planted link, not its target). A request that
  cannot be removed (a directory planted there) stops after a few starts in a minute.
- Without a request the helper only writes its status file.
- It runs as root but writes only the binary's directory, the state directory and its own
  root-only directory; its two capabilities are for the `tonearm` user's 0700 state directory.
- The time limit covers a switch, a restart and two health checks. The health check is a local
  HTTP request and `systemctl` talks to systemd over its socket, hence the address families.

`tonearm-host.path` and `.service`:

- The request is treated the same way. The unit has no start limit of its own (each change is
  one start; the path unit has the limit).
- It runs as root with the system read-only except what it writes; the music folder is only
  looked at, as the users `tonearm` and `mpd` (hence `SETUID` and `SETGID`). `runuser` records
  the session over netlink and MPD is reached over its socket.

`tonearm-mixer.socket` and `tonearm-mixer@.service`:

- Only the group `tonearm` can connect. Each connection is one instance, which alone may open
  the sound cards' controls: no network, no capabilities, a read-only system.
- `tonearm mixer` answers one request a line (get, set, switch) by running `amixer`. It checks
  every word and reads no file of Tonearm's.
