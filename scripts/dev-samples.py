#!/usr/bin/env python3
"""Writes a small tagged FLAC library for dev instances (see docs/DEVELOPMENT.md).

Usage: dev-samples.py DIR [--messy]

--messy adds albums with missing or inconsistent tags and badly named files, for the
Tags & names page.

Only the standard library is used. Audio is 8 kHz mono 16-bit sine tones stored in
VERBATIM FLAC subframes; tags are Vorbis comments. Output is deterministic.
"""
import math
import os
import struct
import sys

RATE = 8000
BLOCK = 4096
SECONDS = 4


def crc8(data):
    crc = 0
    for b in data:
        crc ^= b
        for _ in range(8):
            crc = ((crc << 1) ^ 0x07) & 0xFF if crc & 0x80 else (crc << 1) & 0xFF
    return crc


def crc16(data):
    crc = 0
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x8005) & 0xFFFF if crc & 0x8000 else (crc << 1) & 0xFFFF
    return crc


def utf8_number(n):
    return chr(n).encode("utf-8")


def tone(freq):
    total = RATE * SECONDS
    return [int(9000 * math.sin(2 * math.pi * freq * i / RATE)) for i in range(total)]


def frames(samples):
    out = []
    for number, start in enumerate(range(0, len(samples), BLOCK)):
        chunk = samples[start:start + BLOCK]
        if len(chunk) == BLOCK:
            size_code, tail = 0b1100, b""
        else:
            size_code, tail = 0b0111, struct.pack(">H", len(chunk) - 1)
        header = bytes([0xFF, 0xF8, (size_code << 4) | 0b0100, 0b00001000])
        header += utf8_number(number) + tail
        header += bytes([crc8(header)])
        body = bytes([0x02]) + struct.pack(">%dh" % len(chunk), *chunk)
        frame = header + body
        out.append(frame + struct.pack(">H", crc16(frame)))
    return b"".join(out)


def block(kind, data, last):
    return bytes([(0x80 if last else 0) | kind]) + len(data).to_bytes(3, "big") + data


def flac(samples, tags):
    audio = frames(samples)
    packed = (RATE << 44) | (0 << 41) | (15 << 36) | len(samples)
    info = struct.pack(">HH", BLOCK, BLOCK) + (0).to_bytes(3, "big") * 2
    info += packed.to_bytes(8, "big") + bytes(16)
    vendor = b"tonearm dev-samples"
    comments = [f"{k}={v}".encode("utf-8") for k, v in tags]
    vc = struct.pack("<I", len(vendor)) + vendor + struct.pack("<I", len(comments))
    for c in comments:
        vc += struct.pack("<I", len(c)) + c
    return b"fLaC" + block(0, info, False) + block(4, vc, True) + audio


def cover_jpeg(level):
    """A 16x16 flat grey baseline JPEG, hand-assembled."""
    def seg(marker, payload):
        return bytes([0xFF, marker]) + struct.pack(">H", len(payload) + 2) + payload

    d = level - 128
    k = abs(d).bit_length()
    bits = "10" + format(d if d > 0 else d + (1 << k) - 1, "0%db" % k) + "0" + "00" * 3
    bits += "1" * (-len(bits) % 8)
    scan = bytearray()
    for i in range(0, len(bits), 8):
        b = int(bits[i:i + 8], 2)
        scan.append(b)
        if b == 0xFF:
            scan.append(0)
    dht_dc = bytes([0x00, 1, 1] + [0] * 14 + [0, k])
    dht_ac = bytes([0x10, 1] + [0] * 15 + [0])
    return (
        b"\xff\xd8"
        + seg(0xDB, bytes([0]) + bytes([8] * 64))
        + seg(0xC0, bytes([8, 0, 16, 0, 16, 1, 1, 0x11, 0]))
        + seg(0xC4, dht_dc) + seg(0xC4, dht_ac)
        + seg(0xDA, bytes([1, 1, 0x00, 0, 63, 0]))
        + bytes(scan) + b"\xff\xd9"
    )


# (album artist, album, year, genre, cover level or None, discs, compilation, tracks)
# A track is (title, artist or None for the album artist, frequency in Hz).
LIBRARY = [
    ("Aurora Vale", "Glass Harbor", 2019, "Ambient", 90, [[
        ("Low Tide", None, 220), ("Salt Air", None, 247), ("Lighthouse", None, 262),
        ("Foghorn", None, 294), ("Morning Net", None, 330)]], False),
    ("Aurora Vale", "Night Signals", 2021, "Electronic", None, [[
        ("Relay", None, 349), ("Static Bloom", None, 392),
        ("Carrier Wave", None, 440), ("Standby", None, 494)]], False),
    ("Brick & Mortar Collective", "Ledger Lines", 2015, "Rock", 160, [[
        ("Foundation", None, 196), ("Mortar Mix", None, 233),
        ("Load Bearing", None, 277), ("Topping Out", None, 311)]], False),
    ("Ólafur Árnason", "Hljóð", 2018, "Classical", 200, [[
        ("Þögn", None, 262), ("Ljós í myrkri", None, 311), ("Haustið", None, 370)]], False),
    ("東京ジャズ四重奏", "夜明け前", 2020, "Jazz", None, [[
        ("始発", None, 330), ("朝靄", None, 415), ("出発", None, 466)]], False),
    ("Marlowe & the Quiet Hours", "Long Road", 2022, "Folk", 120, [
        [("Leaving Town", None, 247), ("Gravel", None, 294), ("Mile Marker", None, 330)],
        [("Rest Stop", None, 262), ("Headlights", None, 311), ("Arrival", None, 392)],
    ], False),
    ("Various Artists", "Now Playing Vol. 1", 2023, "Various", None, [[
        ("Low Tide", "Aurora Vale", 220), ("Pulse Width", "Kilo Kite", 523),
        ("Paper Boats", "June Harlan", 587), ("Foundation Remix", "Brick & Mortar Collective", 659),
        ("Dawn Chorus", "Sparrow Syndicate", 698)]], True),
]


# (path, tags) for --messy: what the Tags & names page is there to find.
def messy():
    out = []
    # Nothing but a placeholder album.
    for n in (1, 2, 3):
        out.append((f"unsorted/rip 2003/track{n:02d}.flac", {"ALBUM": "Unknown Album"}))
    # No tags at all; the names say it.
    for n, name in enumerate(("first_light", "slack_water"), 1):
        out.append((f"Aurora Vale/Tides (2016)/{n:02d}_{name}.flac", {}))
    # Two spellings of one artist, and a mixed album artist; no genre.
    for n, aa in enumerate(("Marlowe and the Quiet Hours", "Marlowe & the Quiet Hours"), 1):
        out.append((f"marlowe/short road/{n} short.flac", {
            "TITLE": f"Short Road, Part {n}", "ARTIST": aa, "ALBUMARTIST": aa,
            "ALBUM": "Short Road", "TRACKNUMBER": str(n), "DATE": "2017"}))
    # Good tags, bad names, characters a share refuses.
    for n, title in enumerate(("Signal/Noise?", "Who: Are You*", "Quiet <Again>"), 1):
        out.append((f"downloads/kk-pulse/kk_pulse_{n}.flac", {
            "TITLE": title, "ARTIST": "Kilo Kite", "ALBUMARTIST": "Kilo Kite",
            "ALBUM": "Pulse: Live...", "TRACKNUMBER": str(n), "DATE": "2020",
            "GENRE": "Electronic"}))
    return out


def safe(name):
    return "".join("_" if c in '/\:*?"<>|' else c for c in name).strip()


def main():
    root = sys.argv[1]
    count = 0
    for artist, album, year, genre, cover, discs, compilation in LIBRARY:
        folder = os.path.join(root, safe(artist), safe(album))
        os.makedirs(folder, exist_ok=True)
        if cover is not None:
            with open(os.path.join(folder, "cover.jpg"), "wb") as f:
                f.write(cover_jpeg(cover))
        for disc, tracks in enumerate(discs, 1):
            for number, (title, track_artist, freq) in enumerate(tracks, 1):
                tags = [
                    ("TITLE", title), ("ARTIST", track_artist or artist),
                    ("ALBUMARTIST", artist), ("ALBUM", album), ("DATE", str(year)),
                    ("GENRE", genre), ("TRACKNUMBER", str(number)),
                    ("TRACKTOTAL", str(len(tracks))),
                ]
                if len(discs) > 1:
                    tags += [("DISCNUMBER", str(disc)), ("DISCTOTAL", str(len(discs)))]
                if compilation:
                    tags.append(("COMPILATION", "1"))
                prefix = f"{disc}-{number:02d}" if len(discs) > 1 else f"{number:02d}"
                path = os.path.join(folder, f"{prefix} {safe(title)}.flac")
                with open(path, "wb") as f:
                    f.write(flac(tone(freq), tags))
                count += 1
    if "--messy" in sys.argv[2:]:
        for i, (rel, tags) in enumerate(messy()):
            path = os.path.join(root, *rel.split("/"))
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as f:
                f.write(flac(tone(200 + 17 * i), list(tags.items())))
            count += 1
    print(f"{count} tracks in {root}")


if __name__ == "__main__":
    main()
