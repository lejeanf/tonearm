// Starts the system under test and returns { url, stop }. Everything that is
// specific to *how* the server is launched lives here, so it is easy to adjust.
//
//   TONEARM_BIN   path to a Tonearm binary (e.g. target/release/tonearm). Config is
//                 passed through TONEARM_* environment variables with a temp state dir.
//   TONEARM_WSL   optional distro name: run the (Linux) binary through `wsl -d <distro>`,
//                 for a Windows host that built the server in WSL.
//   E2E_CUEMIX_URL  optional: a running cuemix-web (http://host:port) the server connects to
//                 (room.spec.ts runs its live tests only when it is set).
//   TONEARM_DIST  used when TONEARM_BIN is not set: serve this built interface
//                 (crates/tonearm-ui/dist) with static-server.mjs instead. There is no
//                 /ws in that mode, so the connection tests are skipped.
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startStatic } from "./static-server.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));

function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
    s.on("error", reject);
  });
}

async function waitHealthy(url, child) {
  for (let i = 0; i < 100; i++) {
    if (child.exitCode !== null) throw new Error(`tonearm exited early (code ${child.exitCode})`);
    try {
      if ((await fetch(`${url}/api/health`)).ok) return;
    } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("tonearm did not become healthy in 10 s");
}

export async function startServer() {
  const bin = process.env.TONEARM_BIN;
  if (!bin) {
    const dist = path.resolve(here, process.env.TONEARM_DIST ?? "../crates/tonearm-ui/dist");
    const { server, port } = await startStatic(dist);
    return { url: `http://127.0.0.1:${port}`, hasServer: false, stop: async () => {
        server.closeAllConnections();
        server.close();
      },
    };
  }

  const port = await freePort();
  const wsl = process.env.TONEARM_WSL;
  const stateDir = wsl ? `/tmp/tonearm-e2e-${port}` : mkdtempSync(path.join(os.tmpdir(), "tonearm-e2e-"));
  const cfg = {
    TONEARM_BIND: `127.0.0.1:${port}`,
    TONEARM_STATE_DIR: stateDir,
    TONEARM_LOG_LEVEL: "warn",
    ...(process.env.E2E_CUEMIX_URL ? { TONEARM_CUEMIX_URL: process.env.E2E_CUEMIX_URL } : {}),
  };
  const child = wsl
    ? spawn("wsl", ["-d", wsl, "--", "env", ...Object.entries(cfg).map(([k, v]) => `${k}=${v}`), bin], { stdio: "inherit" })
    : spawn(bin, [], { stdio: "inherit", env: { ...process.env, ...cfg } });
  const url = `http://127.0.0.1:${port}`;
  await waitHealthy(url, child);
  return {
    url,
    hasServer: true,
    stop: async () => {
      child.kill();
      if (!wsl) rmSync(stateDir, { recursive: true, force: true });
    },
  };
}
