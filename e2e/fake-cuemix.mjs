import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { pathToFileURL } from "node:url";

const SILENCE = 255;
const POINTS = [46, 47, 64, 65];
const PATCH = Array.from({ length: 46 }, () => SILENCE);
[PATCH[38], PATCH[39], PATCH[42], PATCH[43]] = POINTS;

function frame(text) {
  const body = Buffer.from(text);
  const n = body.length;
  const head = n < 126 ? Buffer.from([0x81, n]) : Buffer.from([0x81, 126, n >> 8, n & 255]);
  return Buffer.concat([head, body]);
}

function parse(buf) {
  const frames = [];
  for (;;) {
    if (buf.length < 2) break;
    let n = buf[1] & 127;
    let at = 2;
    if (n === 126) {
      if (buf.length < 4) break;
      n = buf.readUInt16BE(2);
      at = 4;
    }
    const masked = (buf[1] & 128) !== 0;
    const end = at + (masked ? 4 : 0) + n;
    if (buf.length < end) break;
    const payload = Buffer.from(buf.subarray(end - n, end));
    if (masked) payload.forEach((_, i) => (payload[i] ^= buf[at + (i % 4)]));
    frames.push({ op: buf[0] & 15, payload });
    buf = buf.subarray(end);
  }
  return { frames, rest: buf };
}

export async function startFakeCuemix(port = 0, { delay = 0 } = {}) {
  const received = [];
  const refreshes = [];
  const load = { now: 0, peak: 0, delay, refusal: null };
  const room = {
    meters: "music",
    main: { db: -33, return_db: null },
    phones: { db: -10, return_db: null },
  };
  const sockets = new Set();
  const send = (event) => {
    const data = frame(JSON.stringify(event));
    for (const s of sockets) s.write(data);
  };
  const power = () => {
    const one = (c) => ({ on: c.db > -100, fading: c.fading ?? null, plug: null, return_db: c.return_db });
    return { event: "power", main: one(room.main), phones: one(room.phones) };
  };
  const setDb = (name, db) => {
    room[name].db = db;
    send({ event: "changed", params: [{ param: name === "main" ? "main_vol" : "phones_vol", db }] });
    send(power());
  };
  const fade = (name, db, fading) => {
    room[name].fading = fading;
    setDb(name, db);
  };
  const command = (c) => {
    if (c.cmd === "set") {
      const name = c.param === "main_vol" ? "main" : "phones";
      room[name].fading = null;
      setDb(name, c.db);
    } else if (c.cmd === "power") {
      const ch = room[c.channel];
      if (c.on) {
        const db = ch.return_db ?? -30;
        ch.return_db = null;
        setDb(c.channel, db);
      } else if (ch.db > -100) {
        ch.return_db = ch.db;
        setDb(c.channel, -100);
      }
    } else if (c.cmd === "set_return_level") {
      room[c.channel].return_db = c.db;
      send(power());
    }
  };

  const server = createServer((req, res) => {
    let body = "";
    req.on("data", (d) => (body += d));
    req.on("end", () => {
      const json = (status, value) => {
        res.writeHead(status, { "content-type": "application/json" });
        res.end(JSON.stringify(value));
      };
      if (req.url === "/api/v1/summary?fresh=true") {
        refreshes.push(Date.now());
        send(power());
        return json(200, { version: "0.10.0" });
      }
      if (req.url === "/api/v1/summary") return json(200, { version: "0.10.0" });
      if (req.url === "/api/v1/command" && req.method === "POST") {
        const cmd = JSON.parse(body);
        received.push({ v: cmd.db, t: Date.now() });
        load.peak = Math.max(load.peak, ++load.now);
        setTimeout(() => {
          load.now -= 1;
          if (load.refusal) return json(400, { ok: false, error: load.refusal });
          command(cmd);
          json(200, { ok: true });
        }, load.delay);
        return;
      }
      return json(404, {});
    });
  });

  server.on("upgrade", (req, socket) => {
    const accept = createHash("sha1")
      .update(`${req.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest("base64");
    socket.write(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    sockets.add(socket);
    socket.on("error", () => {});
    socket.on("close", () => sockets.delete(socket));
    let buf = Buffer.alloc(0);
    socket.on("data", (data) => {
      const { frames, rest } = parse(Buffer.concat([buf, data]));
      buf = rest;
      for (const f of frames) {
        if (f.op === 8) socket.end();
        else if (f.op === 9) socket.write(Buffer.concat([Buffer.from([0x8a, f.payload.length]), f.payload]));
        else if (f.op === 1) command(JSON.parse(f.payload.toString()));
      }
    });
    const hello = [
      {
        event: "snapshot",
        state: { main: { db: room.main.db }, control_room: { phones_db: room.phones.db } },
        session: { device: { model: "UL5E" } },
      },
      power(),
      { event: "patch", sources: PATCH },
    ];
    for (const event of hello) socket.write(frame(JSON.stringify(event)));
  });

  let tick = 0;
  const timer = setInterval(() => {
    tick += 1;
    const t = tick / 30;
    const beat = Math.exp(-((t * 2) % 1) * 3);
    const levels = {
      music: [0, 1.3, 2.1, 3.4].map((p, i) => -24 + 16 * beat + 4 * Math.sin(t * 3 + p) + (i < 2 ? -2 : 2)),
      still: [-14, -17, -9, -11],
      silent: [],
    }[room.meters];
    const raw = Array.from({ length: 70 }, () => SILENCE);
    levels.forEach((db, i) => (raw[POINTS[i]] = Math.max(0, Math.min(254, Math.round(-2 * db)))));
    send({ event: "meter_raw", raw });
  }, 33);

  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    room,
    command,
    fade,
    received,
    refreshes,
    set refusal(message) {
      load.refusal = message;
    },
    set delay(ms) {
      load.delay = ms;
    },
    get peak() {
      return load.peak;
    },
    stop: async () => {
      clearInterval(timer);
      for (const s of sockets) s.destroy();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const fake = await startFakeCuemix(Number(process.argv[2] ?? 8137));
  console.log(`fake cuemix-web on ${fake.url}`);
}
