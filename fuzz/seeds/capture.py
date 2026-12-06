#!/usr/bin/env python3
"""Record replies of the fake MPD as fuzz seeds (fuzz/seeds/replies/fake-*.txt).

Start the fake first, then run this from the repository root:

    cargo run -p tonearm --example fake_mpd -- --tcp 127.0.0.1:6601 &
    python3 fuzz/seeds/capture.py 127.0.0.1:6601

Each seed is the raw reply bytes, exactly as the client reads them. The fake's library is
made up (`demo_library()`), so the seeds hold no private data.
"""
import socket
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parent / "replies"


class Conn:
    def __init__(self, addr):
        host, port = addr.rsplit(":", 1)
        self.sock = socket.create_connection((host, int(port)), timeout=5)
        self.buf = b""

    def line(self):
        while b"\n" not in self.buf:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise EOFError("fake MPD closed the connection")
            self.buf += chunk
        line, self.buf = self.buf.split(b"\n", 1)
        return line + b"\n"

    def reply(self, text):
        self.sock.sendall(text.encode() + b"\n")
        out = b""
        while True:
            line = self.line()
            out += line
            if line == b"OK\n" or line.startswith(b"ACK "):
                return out


def main():
    addr = sys.argv[1] if len(sys.argv) > 1 else "127.0.0.1:6601"
    OUT.mkdir(exist_ok=True)
    c = Conn(addr)
    seeds = {"greeting": c.line()}
    for name, cmd in [
        ("status-stopped", "status"),
        ("playlistinfo", "playlistinfo"),
        ("plchanges", "plchanges 0"),
        ("play", "play 2"),
        ("status-playing", "status"),
        ("currentsong", "currentsong"),
        ("ack-no-such-song", "play 999"),
        ("ack-unknown-command", "frobnicate"),
        ("ack-bad-quote", 'add "unterminated'),
        (
            "command-list",
            "command_list_ok_begin\nstatus\ncurrentsong\nplchanges 0\ncommand_list_end",
        ),
        ("command-list-ack", "command_list_ok_begin\nstatus\nplay 999\ncommand_list_end"),
        ("single-oneshot", "single oneshot"),
        ("status-options", "status"),
    ]:
        seeds[name] = c.reply(cmd)
    # An idle reply: one connection waits, the other changes something.
    idle = Conn(addr)
    idle.line()
    idle.sock.sendall(b"idle\n")
    c.reply("random 1")
    out = b""
    while not out.endswith(b"OK\n"):
        out += idle.line()
    seeds["idle"] = out
    for name, data in seeds.items():
        (OUT / f"fake-{name}.txt").write_bytes(data)
    print(f"wrote {len(seeds)} seeds to {OUT}")


if __name__ == "__main__":
    main()
