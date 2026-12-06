// Starts the system under test and returns { url, stop }. Everything that is
// specific to *how* the server is launched lives here, so it is easy to adjust.
//
//   TONEARM_BIN   path to a Tonearm binary (e.g. target/release/tonearm). Config is
//                 passed through TONEARM_* environment variables with a temp state dir.
//   TONEARM_WSL   optional distro name: run the (Linux) binary through `wsl -d <distro>`,
//                 for a Windows host that built the server in WSL.
//   TONEARM_FAKE_MPD  optional path to the `fake_mpd` example binary
//                 (cargo build --example fake_mpd -p tonearm). It is started next to the server
//                 and the server is pointed at its socket, so the player, the queue and the
//                 Activity log have something to talk to. Without it the server runs with no
//                 MPD (the "reconnecting to player" banner shows) and the tests that need a
//                 player skip themselves (hasPlayer is false).
//   E2E_CUEMIX_URL  optional: a running cuemix-web (http://host:port) the server connects to
//                 (room.spec.ts runs its live tests only when it is set).
//   startServer({ env, files }) adds TONEARM_* variables of its own and writes `files`
//                 ({ name: text }) into the state directory before the start (updates.spec.ts points
//                 TONEARM_UPDATE_API_URL at a fake GitHub and fakes the installer helper's
//                 status file). By default the update check goes
//                 to a closed local port, so no test ever asks the real GitHub.
//   TONEARM_DIST  used when TONEARM_BIN is not set: serve this built interface
//                 (crates/tonearm-ui/dist) with static-server.mjs instead. There is no
//                 /ws in that mode, so the connection tests are skipped.
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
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

async function waitPlayer(url) {
  for (let i = 0; i < 100; i++) {
    try {
      const h = await (await fetch(`${url}/api/health`)).json();
      if (h.mpd_connected === true) return;
    } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("the server did not reach the fake MPD in 10 s");
}

export async function startServer({ env = {}, files = {} } = {}) {
  const bin = process.env.TONEARM_BIN;
  if (!bin) {
    const dist = path.resolve(here, process.env.TONEARM_DIST ?? "../crates/tonearm-ui/dist");
    const { server, port } = await startStatic(dist);
    return { url: `http://127.0.0.1:${port}`, hasServer: false, hasPlayer: false, stop: async () => {
        server.closeAllConnections();
        server.close();
      },
    };
  }

  const port = await freePort();
  const wsl = process.env.TONEARM_WSL;
  const stateDir = wsl ? `/tmp/tonearm-e2e-${port}` : mkdtempSync(path.join(os.tmpdir(), "tonearm-e2e-"));
  for (const [name, text] of Object.entries(files)) {
    if (wsl) {
      // Through stdin: the text never goes through a shell.
      await new Promise((resolve, reject) => {
        const p = spawn("wsl", ["-d", wsl, "--exec", "sh", "-c", 'mkdir -p "$0" && cat > "$0/$1"', stateDir, name], { stdio: ["pipe", "inherit", "inherit"] });
        p.on("exit", (code) => (code === 0 ? resolve() : reject(new Error(`cannot write ${name}`))));
        p.stdin.end(text);
      });
    } else {
      // A new file only (never through an existing one), readable by this user alone.
      writeFileSync(path.join(stateDir, name), text, { flag: "wx", mode: 0o600 });
    }
  }
  const cfg = {
    TONEARM_BIND: `127.0.0.1:${port}`,
    TONEARM_STATE_DIR: stateDir,
    TONEARM_LOG_LEVEL: "warn",
    TONEARM_UPDATE_API_URL: "http://127.0.0.1:9/repos/lejeanf/tonearm/releases",
    ...(process.env.E2E_CUEMIX_URL ? { TONEARM_CUEMIX_URL: process.env.E2E_CUEMIX_URL } : {}),
    ...env,
  };
  const fake = process.env.TONEARM_FAKE_MPD;
  const sock = wsl ? `/tmp/tonearm-e2e-${port}.sock` : path.join(os.tmpdir(), `tonearm-e2e-${port}.sock`);
  let mpd = null;
  const startMpd = () => {
    if (!fake) return;
    const args = ["--socket", sock, "--preload", "8"];
    mpd = wsl ? spawn("wsl", ["-d", wsl, "--", fake, ...args], { stdio: "inherit" }) : spawn(fake, args, { stdio: "inherit" });
  };
  const stopMpd = async () => {
    mpd?.kill();
    mpd = null;
    if (wsl && fake) {
      // wsl.exe does not always pass the signal on: finish the job inside the distro.
      await new Promise((r) => spawn("wsl", ["-d", wsl, "--", "pkill", "-f", `--socket ${sock}`]).on("exit", r));
    }
  };
  startMpd();
  if (fake) cfg.TONEARM_MPD_SOCKET = sock;
  const child = wsl
    ? spawn("wsl", ["-d", wsl, "--", "env", ...Object.entries(cfg).map(([k, v]) => `${k}=${v}`), bin], { stdio: "inherit" })
    : spawn(bin, [], { stdio: "inherit", env: { ...process.env, ...cfg } });
  const url = `http://127.0.0.1:${port}`;
  await waitHealthy(url, child);
  if (fake) await waitPlayer(url);
  return {
    url,
    hasServer: true,
    hasPlayer: Boolean(fake),
    // Take the fake MPD away and bring a fresh one back (a restart of mpd).
    stopMpd,
    startMpd: async () => {
      startMpd();
      await waitPlayer(url);
    },
    stop: async () => {
      child.kill();
      await stopMpd();
      if (!wsl) rmSync(stateDir, { recursive: true, force: true });
    },
  };
}
