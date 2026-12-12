#!/usr/bin/env python3
"""Writes the writable test library of the Tonearm beta (docs/DEVELOPMENT.md, "Test library").

Usage: beta-library-gen.py DIR [--lock-list FILE]
       beta-library-gen.py --plan

Every file is a generated tone made with ffmpeg; all names are invented. --plan prints what
would be written, as JSON, without ffmpeg.
"""
import json
import os
import subprocess
import sys
import tempfile
import unicodedata
from concurrent.futures import ThreadPoolExecutor

ARTISTS = [
    ("Zoë Lévêque", ["Who? What: Where", "Été Indien", "Trailing Dots..."]),
    ("Sigrún Þórsdóttir Trio", ['"Quoted" Stories', "Norður", "Trailing Space "]),
    ("Mötley Ångström", ["50% Off*", "Pipes | <Brackets>", "Zurück"]),
    ("Café Müller & Søn", ["Rock 'n' Roll #1 [Live]", "Crème Brûlée", "A+B=C"]),
    ("DJ Ñandú", ["🌊 Tides", "Señales", "Back\\Slash"]),
    ("The Paper Lanterns", ["Night Ferry", "Glass Orchard", "Slow Weather"]),
    ("Łukasz Żółć", ["Źródło", "Dwa Brzegi", "CON"]),
]

WORDS = [
    "Amber", "Harbour", "Lantern", "Meadow", "Signal", "Orbit", "Paper", "Winter", "Copper",
    "Velvet", "River", "Échappée", "Fjörður", "Mañana", "Garden", "Static", "Juniper", "Atlas",
    "Marble", "Ember", "Quiet",
]
ENDINGS = ["Road", "Song", "Waltz", "Tide", "Light", "Room", "Hour", "Letters", "Dawn", "Blues"]

SPARE_DIR = "Unsorted"
DOWNLOADS = "Downloads"
LOCKED_DIR = DOWNLOADS + "/Locked (no write permission)"


def title_of(song):
    return "%s %s" % (WORDS[song // len(ENDINGS) % len(WORDS)], ENDINGS[song % len(ENDINGS)])


def audio(song):
    return {"base": 220 + song * 2, "step": 3 + song % 5, "seconds": 6 + song % 9}


def entry(path, song, tags, kind="ffmpeg"):
    return {"path": path, "song": song, "tags": tags, "kind": kind}


def tags_of(artist, album, track, title, year):
    return {
        "artist": artist,
        "album_artist": artist,
        "album": album,
        "track": str(track),
        "title": title,
        "date": str(year),
        "genre": "Test tones",
    }


def library():
    files, covers, song = [], [], 0
    originals = []
    for a, (artist, albums) in enumerate(ARTISTS):
        for b, album in enumerate(albums):
            folder = "Library/%s/%s" % (artist, album)
            if album == "Été Indien":
                folder = unicodedata.normalize("NFD", folder)
            if (a + b) % 2 == 0:
                covers.append(folder + "/cover.jpg")
            for track in range(1, 11):
                title = title_of(song)
                tags = tags_of(artist, album, track, title, 2000 + a + b)
                name = "%02d %s.flac" % (track, title)
                files.append(entry("%s/%s" % (folder, name), song, tags))
                originals.append((song, artist, album, name, tags))
                copy = dict(tags)
                if b == 1:
                    copy["album"] = album + " (Deluxe Edition)"
                if b == 2:
                    copy["title"] = title.upper()
                    copy["genre"] = "Old rip"
                files.append(
                    entry("%s/%s - %s/%s" % (SPARE_DIR, artist, album.rstrip(" ."), name), song, copy)
                )
                song += 1

    for song_no, artist, album, name, tags in originals[0:10]:
        files.append(
            entry("%s/%s - %s (1).flac" % (DOWNLOADS, artist, tags["title"]), song_no, dict(tags))
        )
    for song_no, artist, album, name, tags in originals[10:15]:
        files.append(entry("%s/%s - %s" % (LOCKED_DIR, artist, name), song_no, dict(tags)))
    for song_no, artist, album, name, tags in originals[20:35]:
        files.append(
            entry(
                "%s/mp3/%s - %s.mp3" % (DOWNLOADS, artist, tags["title"]), song_no, dict(tags)
            )
        )
    return files, covers


def swapped(text):
    return "".join(chr(ord(c) << 8) for c in text)


def messy(first_song):
    files, song = [], first_song

    def add(path, tags, kind="ffmpeg"):
        nonlocal song
        files.append(entry("Messy/" + path, song, tags, kind))
        song += 1

    for n in range(1, 7):
        add("No tags/%02d - Nameless Choir - Untagged %d.flac" % (n, n), {})
    for n in range(1, 6):
        title = "%02d - Brass Heron - Numbered %d" % (n, n)
        add("Numbered titles/%02d.flac" % n, tags_of("Brass Heron", "Counting", n, title, 1998))
    for n in range(1, 6):
        tags = tags_of("Stevens", "Sideways", n, "Garbled %d" % n, 2004)
        for key in ("title", "artist", "album_artist", "album"):
            tags[key] = swapped(tags[key])
        add("Garbled/%02d Garbled %d.flac" % (n, n), tags)
    for n in range(1, 7):
        tags = tags_of("Mixer %d" % (n % 3), "Mixed Up", n, "Mixed %d" % n, 1990 + n % 3)
        add("Mixed album/%02d Mixed %d.flac" % (n, n), tags)
    spellings = ["The Paper Lanterns", "Paper Lanterns", "the paper lanterns", "The Paper-Lanterns"]
    for n, artist in enumerate(spellings, 1):
        add("Spellings/%02d Spelled %d.flac" % (n, n), tags_of(artist, "Spelled", n, "Spelled %d" % n, 2011))
    for n in range(1, 5):
        tags = tags_of("Promo Unit", "Get it www.example.com", n, "Promo %d" % n, 2015)
        if n % 2:
            tags["title"] += " (booking: info@example.com)"
        add("Promo/%02d Promo %d.flac" % (n, n), tags)
    for n in range(1, 5):
        add(
            "Unknown Album/Track %02d.flac" % n,
            {"artist": "Unknown Artist", "album": "Unknown Album", "title": "Track %02d" % n},
        )

    for name, kind, tags in [
        ("utf16 without byte order mark", "utf16-no-bom", {"title": "No Mark", "artist": "Byte Order"}),
        ("junk before the audio", "junk", {"title": "Junk Gap", "artist": "Byte Order"}),
        ("two years in the date", "ffmpeg", tags_of("Byte Order", "Failures", 3, "Two Years", "2007/2008")),
        ("two ID3v2 tags", "stacked", {"title": "Stacked", "artist": "Byte Order"}),
        ("comment with a blank language", "blank-comment", {"title": "Blank Language", "artist": "Byte Order"}),
        ("comment with a zero language", "zero-comment", {"title": "Zero Language", "artist": "Byte Order"}),
        ("read only", "ffmpeg", tags_of("Byte Order", "Failures", 7, "Read Only", 2001)),
    ]:
        files.append(entry("Tag write failures/%s.mp3" % name, song, tags, kind))
        song += 1

    for ext in ("flac", "mp3", "m4a", "ogg", "opus"):
        for n in range(1, 5):
            title = "%s Sample %d" % (ext.upper(), n)
            tags = tags_of("Format Parade", "Formats " + ext.upper(), n, title, 2020)
            files.append(entry("Formats/%s/%02d %s.%s" % (ext, n, title, ext), song, tags))
            song += 1

    files.append(entry("Broken/empty.mp3", song, {}, "empty"))
    files.append(entry("Broken/noise.flac", song + 1, {}, "noise"))
    files.append(entry("Broken/cut short.flac", song + 2, tags_of("Half", "File", 1, "Cut", 2000), "cut"))
    return files


def plan():
    files, covers = library()
    files += messy(max(f["song"] for f in files) + 1)
    read_only = [f["path"] for f in files if f["path"].startswith(SPARE_DIR + "/Zoë Lévêque - Who")][:3]
    return {
        "files": files,
        "covers": covers,
        "locked_dirs": [LOCKED_DIR],
        "locked_files": read_only + ["Tag write failures/read only.mp3"],
    }


def ffmpeg(*args):
    subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", *args], check=True)


def tone(song):
    a = audio(song)
    expr = "0.3*sin(2*PI*t*(%d+40*mod(floor(t*4)*%d\\,7)))" % (a["base"], a["step"])
    return ["-f", "lavfi", "-i", "aevalsrc=%s:s=22050:d=%d" % (expr, a["seconds"])]


CODECS = {
    ".flac": ["-c:a", "flac", "-sample_fmt", "s16"],
    ".m4a": ["-c:a", "aac", "-b:a", "128k"],
    ".ogg": ["-c:a", "libvorbis", "-q:a", "4"],
    ".opus": ["-c:a", "libopus", "-b:a", "96k"],
}


def encode(path, song, tags):
    args = tone(song) + ["-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact"]
    for key, value in tags.items():
        args += ["-metadata", "%s=%s" % (key, value)]
    if path.endswith(".mp3"):
        args += ["-c:a", "libmp3lame", "-b:a", "128k", "-id3v2_version", "3"]
    else:
        args += CODECS[os.path.splitext(path)[1]]
    ffmpeg(*args, path)


def raw_mp3(song):
    with tempfile.TemporaryDirectory() as tmp:
        out = os.path.join(tmp, "a.mp3")
        ffmpeg(
            *tone(song), "-c:a", "libmp3lame", "-b:a", "128k",
            "-id3v2_version", "0", "-write_xing", "0", out,
        )
        with open(out, "rb") as f:
            return f.read()


def id3(frames):
    body = b"".join(
        name + len(data).to_bytes(4, "big") + b"\x00\x00" + data for name, data in frames
    )
    size = bytes((len(body) >> shift) & 0x7F for shift in (21, 14, 7, 0))
    return b"ID3\x03\x00\x00" + size + body


def text_frames(tags):
    return [
        (b"TIT2", b"\x00" + tags["title"].encode("latin-1")),
        (b"TPE1", b"\x00" + tags["artist"].encode("latin-1")),
    ]


def write(root, item):
    path = os.path.join(root, item["path"])
    os.makedirs(os.path.dirname(path), exist_ok=True)
    kind, song, tags = item["kind"], item["song"], item["tags"]
    if kind == "ffmpeg":
        encode(path, song, tags)
        return
    if kind == "cut":
        encode(path, song, tags)
        os.truncate(path, os.path.getsize(path) // 3)
        return
    if kind == "empty":
        data = b""
    elif kind == "noise":
        data = bytes((i * 131 + 7) % 251 for i in range(20000))
    elif kind == "utf16-no-bom":
        data = id3(
            [
                (b"TIT2", b"\x01" + tags["title"].encode("utf-16-le")),
                (b"TPE1", b"\x01" + tags["artist"].encode("utf-16-le")),
            ]
        ) + raw_mp3(song)
    elif kind == "junk":
        data = id3(text_frames(tags)) + b"\x55" * 3000 + raw_mp3(song)
    elif kind == "stacked":
        older = {"title": tags["title"] + " (older tag)", "artist": tags["artist"]}
        data = id3(text_frames(tags)) + id3(text_frames(older)) + raw_mp3(song)
    elif kind in ("blank-comment", "zero-comment"):
        language = b"   " if kind == "blank-comment" else b"\x00\x00\x00"
        comment = (b"COMM", b"\x00" + language + b"\x00" + b"A comment with no language")
        data = id3(text_frames(tags) + [comment]) + raw_mp3(song)
    else:
        raise ValueError("unknown kind: " + kind)
    with open(path, "wb") as f:
        f.write(data)


def generate(root, lock_list):
    p = plan()
    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(lambda item: write(root, item), p["files"]))
    for n, cover in enumerate(p["covers"]):
        ffmpeg(
            "-f", "lavfi", "-i", "color=c=0x%06x:s=300x300" % (0x335577 + n * 0x0b1307 & 0xFFFFFF),
            "-frames:v", "1", os.path.join(root, cover),
        )
    if lock_list:
        with open(lock_list, "w", encoding="utf-8") as f:
            for kind, key in (("d", "locked_dirs"), ("f", "locked_files")):
                for path in p[key]:
                    f.write("%s %s\n" % (kind, path))
    print("%d files and %d covers in %s" % (len(p["files"]), len(p["covers"]), root))


def main(argv):
    if argv == ["--plan"]:
        json.dump(plan(), sys.stdout)
        return 0
    lock_list = None
    if len(argv) == 3 and argv[1] == "--lock-list":
        lock_list, argv = argv[2], argv[:1]
    if len(argv) != 1 or argv[0].startswith("-"):
        print(__doc__, file=sys.stderr)
        return 2
    generate(argv[0], lock_list)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
