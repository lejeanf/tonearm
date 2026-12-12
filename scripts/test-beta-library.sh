#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf -- "${tmp}"' EXIT

failures=0
ok() { echo "ok   $1"; }
fail() { echo "FAIL $1"; failures=$((failures + 1)); }
expect_eq() {
	if [[ "$2" == "$3" ]]; then ok "$1"; else
		fail "$1"
		printf '  expected:\n%s\n  got:\n%s\n' "$2" "$3"
	fi
}

plan="${tmp}/plan.json"
python3 "${here}/beta-library-gen.py" --plan >"${plan}"
report="$(python3 - "${plan}" <<'PY'
import json, sys, unicodedata
p = json.load(open(sys.argv[1], encoding="utf-8"))
files = p["files"]
paths = [f["path"] for f in files]
flac = [f for f in files if f["path"].endswith(".flac") and f["kind"] == "ffmpeg"]
songs = {}
for f in flac:
    songs.setdefault(f["song"], []).append(f)
print("unique_paths", len(paths) == len(set(paths)))
print("files", len(files), 300 <= len(files) <= 600)
print("spare_exact", sum(len(v) - 1 for v in songs.values()) > 200)
print("mp3_and_flac", len({f["song"] for f in files if "/mp3/" in f["path"]} & set(songs)) >= 10)
print("downloads", any(p.startswith("Downloads/") for p in paths))
for ch in '?:"*|<>\\':
    if not any(ch in p for p in paths):
        print("missing_char", ch)
print("nfd", any(unicodedata.normalize("NFC", p) != p for p in paths))
print("accents", any("ë" in p for p in paths))
print("trailing", any("Trailing Space /" in p for p in paths) and any("Trailing Dots.../" in p for p in paths))
print("locked", len(p["locked_dirs"]) == 1 and len(p["locked_files"]) == 4 and set(p["locked_files"]) <= set(paths))
for ext in ("flac", "mp3", "m4a", "ogg", "opus"):
    print(ext, any(p.endswith("." + ext) for p in paths))
print("read_only_mp3", any(p.endswith(".mp3") for p in p["locked_files"]))
for key in ("utf16-no-bom", "junk", "stacked", "blank-comment", "zero-comment", "empty", "noise", "cut"):
    print(key, any(f["kind"] == key for f in files))
PY
)"
echo "${report}"
if grep -Eq 'False|missing_char' <<<"${report}"; then fail "plan: what the library holds"; else ok "plan: what the library holds"; fi

root="${tmp}/root"
bin="${tmp}/bin"
log="${tmp}/calls"
mkdir -p "${bin}" "${root}/etc/tonearm" "${root}/var/lib/tonearm" "${root}/var/lib/mpd" "${root}/mnt/music"
for name in systemctl chown curl apt-get ffmpeg; do
	printf '#!/bin/sh\necho "%s $*" >>"%s"\n' "${name}" "${log}" >"${bin}/${name}"
	chmod +x "${bin}/${name}"
done
cat >"${bin}/install" <<'SH'
#!/bin/sh
for a; do last="$a"; done
mkdir -p "$last"
SH
chmod +x "${bin}/install"
cat >"${tmp}/gen.py" <<'PY'
import os, sys
root, lock_list = sys.argv[1], sys.argv[3]
os.makedirs(root + "/Locked")
open(root + "/a.flac", "w").write("new")
open(root + "/ro.flac", "w").write("x")
open(lock_list, "w").write("d Locked\nf ro.flac\n")
PY

cat >"${root}/etc/tonearm/config.toml" <<'EOF'
[web]
bind = "0.0.0.0:8080"
[storage]
state_dir = "/var/lib/tonearm"
[library]
music_root = "/mnt/music"
EOF
cat >"${root}/etc/mpd.conf" <<'EOF'
music_directory       "/mnt/music"
playlist_directory    "/var/lib/mpd/playlists"
db_file               "/var/lib/mpd/tag_cache"
state_file            "/var/lib/mpd/state"
sticker_file          "/var/lib/mpd/sticker.sql"
password              "example@read"
EOF
echo real >"${root}/var/lib/tonearm/trash.json"
echo real >"${root}/mnt/music/real.flac"
cp "${root}/etc/tonearm/config.toml" "${tmp}/config.before"
cp "${root}/etc/mpd.conf" "${tmp}/mpd.before"

ct() { PATH="${bin}:${PATH}" TESTLIB_ROOT="${root}" TESTLIB_GEN="${tmp}/gen.py" bash "${here}/beta-library-ct.sh" "$@"; }

if ct test >/dev/null 2>&1; then fail "guard: a machine without the beta marker is refused"; else ok "guard: a machine without the beta marker is refused"; fi
touch "${root}/etc/tonearm/beta"

ct test >/dev/null
dropin="${root}/etc/systemd/system/tonearm.service.d/zz-testlib.conf"
expect_eq "test: the server reads the test config" "1" "$(grep -c -- '--config /etc/tonearm/config.test.toml' "${dropin}")"
expect_eq "test: the real state directory is taken off the unit" \
	"StateDirectory=
StateDirectory=tonearm-test" "$(grep '^StateDirectory=' "${dropin}")"
expect_eq "test: its own state and music root" \
	'state_dir = "/var/lib/tonearm-test"
music_root = "/srv/tonearm-testlib/music"' \
	"$(grep -E '^(state_dir|music_root)' "${root}/etc/tonearm/config.test.toml")"
expect_eq "test: MPD has no real path left" "" "$(grep -E '/mnt/music|/var/lib/mpd/(playlists|tag_cache|state|sticker)' "${root}/etc/mpd.test.conf" || true)"
expect_eq "test: the password line is kept" "1" "$(grep -c 'example@read' "${root}/etc/mpd.test.conf")"
expect_eq "test: the real configs are untouched" "" "$(diff "${tmp}/config.before" "${root}/etc/tonearm/config.toml"; diff "${tmp}/mpd.before" "${root}/etc/mpd.conf")"
expect_eq "test: the locked file is read-only" "444" "$(stat -c %a "${root}/srv/tonearm-testlib/music/ro.flac")"
expect_eq "test: the locked folder goes to root" "1" "$(grep -c 'chown root:root .*/music/Locked$' "${log}")"

: >"${log}"
ct test >/dev/null
expect_eq "again: nothing restarted" "" "$(grep 'systemctl restart' "${log}" || true)"

mkdir -p "${root}/var/lib/tonearm-test" "${root}/srv/tonearm-testlib/music/.tonearm-trash/1"
echo test >"${root}/var/lib/tonearm-test/trash.json"
echo test >"${root}/var/lib/mpd/testlib/tag_cache"
echo gone >"${root}/srv/tonearm-testlib/music/.tonearm-trash/1/b.flac"
rm -f "${root}/srv/tonearm-testlib/music/a.flac"
expect_eq "status: counts the trash" "in the trash: 1" "$(ct status | grep trash)"
ct reset >/dev/null
expect_eq "reset: the file is back" "new" "$(cat "${root}/srv/tonearm-testlib/music/a.flac")"
if [[ ! -e "${root}/var/lib/tonearm-test/trash.json" && ! -e "${root}/var/lib/mpd/testlib/tag_cache" && ! -e "${root}/srv/tonearm-testlib/music/.tonearm-trash" ]]; then
	ok "reset: test trash list and database are gone"
else
	fail "reset: test state survived"
fi
expect_eq "reset: the real state stays" "real" "$(cat "${root}/var/lib/tonearm/trash.json")"
expect_eq "reset: the real share stays" "real" "$(cat "${root}/mnt/music/real.flac")"

ct real >/dev/null
if [[ ! -e "${dropin}" && ! -e "${root}/etc/systemd/system/mpd.service.d/zz-testlib.conf" ]]; then
	ok "real: the drop-ins are gone"
else
	fail "real: a drop-in is left"
fi
expect_eq "real: status" "mode: real share (read-only)" "$(ct status | head -n 1)"
: >"${log}"
ct real >/dev/null
expect_eq "real again: nothing restarted" "" "$(grep 'systemctl restart' "${log}" || true)"

if [[ "${failures}" -gt 0 ]]; then
	echo "${failures} test(s) failed"
	exit 1
fi
echo "all passed"
