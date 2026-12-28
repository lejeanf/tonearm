# Installing Tonearm on Linux

For any x86_64 machine with systemd: a home server, a mini PC, a VM. Debian and Ubuntu are
the tested ones; Fedora and Arch are best effort. On Proxmox VE, [DEPLOYMENT.md](DEPLOYMENT.md)
creates a container and runs this same installer inside it.

Tonearm is for a home network. Do not expose it to the internet.

## Install

On the machine that will run it:

```sh
curl -fsSLO https://github.com/lejeanf/tonearm/releases/latest/download/install.sh
sudo bash install.sh
```

The installer downloads the latest release and checks its minisign signature against the
release key it carries, then asks its questions. To check the installer itself first, also
download `install.sh.minisig` and run
`minisign -V -P RWTmSb9uIv7Vg6GoIvj9T44agNzDqOwfG2Z5H35zZgQGRDGb/y+KcTyG -m install.sh`.

From a checkout, with your own build: `sudo deploy/linux-setup.sh --binary ./tonearm`.

## The questions

Enter takes the value in brackets. The first five are needed, the rest can be skipped.

| | Question | Notes |
|---|---|---|
| 1 | Music folder | Checked as the user `tonearm`, with a count of the audio files. If it cannot read the folder (one in your home, say), or can only read it, the installer offers to add ACLs; owners and groups of your files stay as they are. Write access lets Tonearm save covers and tag changes. |
| 2 | Player | Install and set up MPD (recommended), or use an MPD that already runs: its socket or `host:port` and its password. |
| 3 | Audio output | One of the sound cards found, an MP3 stream over HTTP, or nothing. Only with the MPD the installer sets up. |
| 4 | Web port | 8080 unless you change it; 1024 or higher. Put a reverse proxy in front for 80 or 443. |
| 5 | Addresses | Names or URLs you will type in the browser, besides the IP address and `<hostname>.local`. Anything else is answered with HTTP 421. |
| 6 | Reverse proxy | Its address or network, if one is in front. |
| 7 | Device pairing | Whether a device must be paired before it may change settings. |
| 8 | Lidarr | Address and API key, for Requests. |
| 9 | cuemix-web | Address, for room volume. |
| 10 | Cover sources | fanart.tv, Discogs and Last.fm keys. |

Keys and passwords are typed without echo and never appear on a command line or in the
output.

## Changing things later

**In Settings** (no terminal): the music folder (**Library**, with **Test**), the audio
output (**Playback**), Lidarr, cuemix-web and the cover sources. With device pairing on,
only a paired device may.

**By running the installer again**, which shows what is configured and keeps it unless you
type something else (`-` empties an optional value):

```sh
sudo tonearm-install
```

This is the way to change the port, the addresses, the reverse proxy, pairing or the player.
A changed `config.toml` is copied to `config.toml.bak-<date>` first.

## Upgrade

Tonearm updates itself from **Settings > Updates**. From the terminal, to the latest release,
with no questions and no change to your settings:

```sh
sudo tonearm-install --upgrade
```

**Settings > Updates** checks the releases of `lejeanf/tonearm` on GitHub (daily by default;
6 h, 12 h, daily or weekly), lists them with their notes, and installs or rolls back.
Automatic installs are off by default and only take the newest stable release; pre-releases
are shown only when asked for and installed by hand. With the admin token on, only a paired
device can check, install or roll back. A release that does not come up healthy is rolled
back, and the page says why. When the page says the helper units are missing, run the
installer again. To check them:

```sh
systemctl status tonearm-update.path     # active (waiting)
journalctl -u tonearm-update -n 50       # the last install or rollback
cat /var/lib/tonearm/update-status.json
```

If the interface does not come up, as root: `cp /var/lib/tonearm-update/tonearm.previous
/usr/local/bin/tonearm && systemctl restart tonearm`.

## Without questions

`--yes` takes everything from environment variables, or from a file given with `--env`.
Settings already in place are kept; add `--reconfigure` to replace them with what you give.

```sh
sudo MUSIC_DIR=/srv/music MPD_OUTPUT=null HTTP_PORT=8080 \
     PUBLIC_URL=http://music.example.lan bash install.sh --yes
```

`sudo bash install.sh --help` lists every variable. Put secrets (`LIDARR_API_KEY`,
`MPD_PASSWORD`, `FANART_KEY`, `DISCOGS_TOKEN`, `LASTFM_KEY`) in an `--env` file only you can
read, and delete it afterwards. `--dry-run` shows what would happen.

## Songs that sound alike

Optional. [blissify](https://github.com/Polochon-street/blissify-rs) is a separate free program that
listens to your songs, and the [radio mix](USER-GUIDE.md#queue-and-player) then follows the sound.
Tonearm does not ship it. To build it on Debian or Ubuntu, with [Rust](https://rustup.rs/)
installed:

```sh
sudo apt install build-essential pkg-config clang libclang-dev libsqlite3-dev libavcodec-dev \
     libavformat-dev libavutil-dev libavfilter-dev libavdevice-dev libswresample-dev libswscale-dev
cargo install blissify --version 0.6.2 --locked
sudo install -m 755 ~/.cargo/bin/blissify /usr/local/bin/
```

Tonearm finds it after a restart (`sudo systemctl restart tonearm`) and starts once nothing has played
for a minute. **Settings > Playback** shows how far it is. Remove the file to stop using it.

## Where things are

| Path | What |
|---|---|
| `/usr/local/bin/tonearm` | The binary (root, 0755) |
| `/etc/tonearm/config.toml` | Server settings (root:tonearm, 0640) |
| `/etc/tonearm/cover-sources/` | Optional, made by you: [custom cover sources](ARCHITECTURE.md#custom-cover-sources), read at start (root:tonearm, 0750; files 0640) |
| `/var/lib/tonearm/` | Settings changed in the app, keys (`secrets.json`, 0600), the Activity log, favourites, caches (tonearm, 0700) |
| `/var/lib/tonearm-update/` | The kept binary `tonearm.previous` and its version (root, 0700) |
| `/etc/mpd.conf` | MPD's settings when the installer set it up (root:tonearm, 0640; the original is kept as `mpd.conf.dpkg-orig-tonearm`) |
| `/etc/tonearm/mpd_password` | The generated MPD password (root, 0600), given to the service as the credential `mpd_password` |
| `/var/lib/mpd/` | MPD's database, playlists, state and sticker file (mpd:audio, 0750) |
| `/run/tonearm-mpd/socket` | MPD's control socket (directory `mpd:tonearm`, 0750) |
| `/usr/local/sbin/tonearm-install`, `/usr/local/lib/tonearm/` | The installer, for later runs |
| `/etc/systemd/system/tonearm*` | The service, its drop-ins and the root helpers |
| `/etc/systemd/system/mpd.service.d/` | MPD's hardening, socket directory and music folder; Settings rewrites the folder's |

How Settings changes root-owned files:
[ARCHITECTURE.md](ARCHITECTURE.md#host-helper).

## Troubleshooting

| Symptom | Cause and fix |
|---|---|
| `421 Misdirected Request` | The name you typed is not listed: run `sudo tonearm-install` and add it at question 5. |
| **Test** says "Can't read: permission denied for user tonearm" | Give that user access: `sudo GRANT_ACCESS=1 tonearm-install --yes`, or set the permissions of the share yourself. |
| "0 audio files found" | The folder is empty or a share is not mounted. |
| A folder on a network share is empty after a restart | The share mounted after Tonearm started: add it to `/etc/fstab` with `_netdev`. |
| Settings cannot save the folder or output | The root helper is missing: `sudo tonearm-install --upgrade`, then check `systemctl status tonearm-host.path`. |
| **Follow the sound** says the helper did not start | Its unit is missing: `sudo tonearm-install --upgrade`, then check `systemctl status tonearm-listen.path`. |
| **Follow the sound** says it stopped | `journalctl -u tonearm-listen` has the reason, and `/var/lib/tonearm/blissify/last-run.log` what blissify said. It tries again after a day, or at once when you switch it off and on. |
| No sound | Check the device in **Settings > Playback**; `journalctl -u mpd` names a card another program holds. |

Logs: `journalctl -u tonearm -f`.

## Uninstall

This removes the program and its settings, not your music:

```sh
sudo systemctl disable --now tonearm tonearm-update.path tonearm-host.path tonearm-listen.path tonearm-mixer.socket
sudo rm -r /etc/systemd/system/tonearm* /usr/local/bin/tonearm /usr/local/lib/tonearm \
     /usr/local/sbin/tonearm-install /etc/tonearm /var/lib/tonearm /var/lib/tonearm-update
sudo systemctl daemon-reload
```

An MPD set up by the installer stays installed; remove it with your package manager.
