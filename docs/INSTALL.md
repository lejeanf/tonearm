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
`minisign -V -P RWSR+fqD+64ZmpAjIYJYMONY/5OlxtCdL6uAU9JF4d+96H9R1QERvJIK -m install.sh`.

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

## Where things are

| Path | What |
|---|---|
| `/etc/tonearm/config.toml` | Server settings (root:tonearm, 0640) |
| `/var/lib/tonearm/` | Settings changed in the app, keys (`secrets.json`, 0600), caches |
| `/etc/mpd.conf` | MPD's settings when the installer set it up (the original is kept as `mpd.conf.dpkg-orig-tonearm`) |
| `/etc/tonearm/mpd_password` | The generated MPD password (root, 0600) |
| `/usr/local/sbin/tonearm-install` | The installer, for later runs |
| `/etc/systemd/system/tonearm*` | The service, its drop-ins and the two root helpers |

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
| No sound | Check the device in **Settings > Playback**; `journalctl -u mpd` names a card another program holds. |

Logs: `journalctl -u tonearm -f`.

## Uninstall

This removes the program and its settings, not your music:

```sh
sudo systemctl disable --now tonearm tonearm-update.path tonearm-host.path tonearm-mixer.socket
sudo rm -r /etc/systemd/system/tonearm* /usr/local/bin/tonearm /usr/local/lib/tonearm \
     /usr/local/sbin/tonearm-install /etc/tonearm /var/lib/tonearm /var/lib/tonearm-update
sudo systemctl daemon-reload
```

An MPD set up by the installer stays installed; remove it with your package manager.
