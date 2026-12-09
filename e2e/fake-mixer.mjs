// A stand-in for tonearm-mixer.socket with one card (number 1) that has a volume and a mute
// switch. The server is pointed at it with TONEARM_MIXER_SOCKET.
import { mkdtempSync, rmSync } from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

export async function startFakeMixer() {
  const dir = mkdtempSync(path.join(os.tmpdir(), "tonearm-e2e-mixer-"));
  const socket = path.join(dir, "mixer.sock");
  const card = { level: 60, on: true };
  const answer = (line) => {
    const [verb, id, value] = line.split(" ");
    if (id !== "1") return "err no such sound card";
    if (verb === "get") return `ok ${card.level} ${card.on ? "on" : "off"}`;
    if (verb === "set") card.level = Number(value);
    else if (verb === "switch") card.on = value === "on";
    else return "err not a request";
    return "ok";
  };
  const open = new Set();
  const server = net.createServer((conn) => {
    open.add(conn);
    conn.on("close", () => open.delete(conn));
    let pending = "";
    conn.on("data", (chunk) => {
      pending += chunk;
      let end;
      while ((end = pending.indexOf("\n")) >= 0) {
        conn.write(`${answer(pending.slice(0, end))}\n`);
        pending = pending.slice(end + 1);
      }
    });
    conn.on("error", () => {});
  });
  await new Promise((resolve) => server.listen(socket, resolve));
  return {
    socket,
    /** "60 on": the level and the mute switch of the card. */
    card: () => `${card.level} ${card.on ? "on" : "off"}`,
    stop: async () => {
      for (const conn of open) conn.destroy();
      await new Promise((resolve) => server.close(resolve));
      rmSync(dir, { recursive: true, force: true });
    },
  };
}
