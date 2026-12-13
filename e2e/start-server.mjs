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
//   TONEARM_LIBRARY  optional: the fake MPD's library, `scale` (default: 3,000 albums and
//                 40,000 tracks, the size the budgets are set for), `demo` or `ALBUMSxTRACKS`.
//   E2E_CUEMIX_URL  optional: a running cuemix-web (http://host:port) the server connects to
//                 (room.spec.ts runs its live tests only when it is set).
//   startServer({ music: ["Artist/Album/01.flac", ...], env: {...}, library }): a temporary
//                 music root (TONEARM_MUSIC_ROOT) with these empty files, extra TONEARM_*
//                 settings, and the fake MPD's library (overrides TONEARM_LIBRARY).
//                 The returned `musicFile(rel)` says whether a file exists under that root,
//                 `trashed(rel)` whether it is in the trash (`_Tonearm_Trash/<id>/rel`), and
//                 `moveMusic(from, to)` renames a file under that root.
//   startServer({ audio: { "Artist/Album/01.flac": buffer } })  files with these bytes under the
//                 music root (waveform.spec.ts).
//   startServer({ playlists: { name: [uri, ...] } })  stored playlists the fake MPD starts with.
//   startServer({ bin })  another server binary than TONEARM_BIN (the budgets compare with
//                 main's build this way).
//   startServer({ files })  also writes `files` ({ name: text }) into the state directory
//                 before the start (updates.spec.ts points TONEARM_UPDATE_API_URL at a fake
//                 GitHub and fakes the installer helper's status file). By default the update
//                 check goes to a closed local port, so no test ever asks the real GitHub; the
//                 same goes for the station directory (TONEARM_RADIO_DIRECTORY_URL, which
//                 budgets.spec.ts points at fake-radio-browser.mjs).
//   TONEARM_DIST  used when TONEARM_BIN is not set: serve this built interface
//                 (crates/tonearm-ui/dist) with static-server.mjs instead. There is no
//                 /ws in that mode, so the connection tests are skipped.
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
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

function wslTempDir(distro, prefix) {
  const r = spawnSync("wsl", ["-d", distro, "--", "mktemp", "-d", `/tmp/${prefix}.XXXXXXXXXX`], { encoding: "utf8" });
  const dir = (r.stdout ?? "").trim();
  if (r.status !== 0 || !dir.startsWith("/tmp/")) throw new Error(`mktemp -d failed in WSL: ${r.stderr ?? ""}`);
  return dir;
}

export async function startServer({ music = [], audio = {}, env = {}, library, files = {}, playlists = {}, bin = process.env.TONEARM_BIN } = {}) {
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
  const stateDir = wsl ? wslTempDir(wsl, "tonearm-e2e") : mkdtempSync(path.join(os.tmpdir(), "tonearm-e2e-"));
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
    // A closed local port, so no test asks the real directory.
    TONEARM_RADIO_DIRECTORY_URL: "http://127.0.0.1:9",
    ...(process.env.E2E_CUEMIX_URL ? { TONEARM_CUEMIX_URL: process.env.E2E_CUEMIX_URL } : {}),
    ...env,
  };
  let musicRoot = null;
  if (music.length > 0 || Object.keys(audio).length > 0) {
    musicRoot = wsl ? wslTempDir(wsl, "tonearm-e2e-music") : mkdtempSync(path.join(os.tmpdir(), "tonearm-e2e-music-"));
    for (const rel of music) {
      if (wsl) {
        const file = path.posix.join(musicRoot, rel);
        spawnSync("wsl", ["-d", wsl, "--", "mkdir", "-p", path.posix.dirname(file)]);
        spawnSync("wsl", ["-d", wsl, "--", "touch", file]);
      } else {
        const file = path.join(musicRoot, rel);
        mkdirSync(path.dirname(file), { recursive: true });
        writeFileSync(file, "");
      }
    }
    for (const [rel, data] of Object.entries(audio)) {
      if (wsl) {
        const file = path.posix.join(musicRoot, rel);
        spawnSync("wsl", ["-d", wsl, "--exec", "sh", "-c", 'mkdir -p "$(dirname "$0")" && cat > "$0"', file], { input: data });
      } else {
        const file = path.join(musicRoot, rel);
        mkdirSync(path.dirname(file), { recursive: true });
        writeFileSync(file, data);
      }
    }
    cfg.TONEARM_MUSIC_ROOT = musicRoot;
  }
  const musicFile = (rel) =>
    wsl
      ? spawnSync("wsl", ["-d", wsl, "--", "test", "-f", path.posix.join(musicRoot, rel)]).status === 0
      : existsSync(path.join(musicRoot, rel));
  const trashed = (rel) => {
    const trash = wsl ? path.posix.join(musicRoot, "_Tonearm_Trash") : path.join(musicRoot, "_Tonearm_Trash");
    if (wsl) {
      const script = 'for d in "$1"/*/; do [ -f "$d$2" ] && exit 0; done; exit 1';
      return spawnSync("wsl", ["-d", wsl, "--", "sh", "-c", script, "sh", trash, rel]).status === 0;
    }
    if (!existsSync(trash)) return false;
    return readdirSync(trash).some((id) => existsSync(path.join(trash, id, rel)));
  };
  const fake = process.env.TONEARM_FAKE_MPD;
  // Inside the private state directory, so no other user can take the name first.
  const sock = wsl ? path.posix.join(stateDir, "mpd.sock") : path.join(stateDir, "mpd.sock");
  let mpd = null;
  const startMpd = () => {
    if (!fake) return;
    const args = ["--socket", sock, "--preload", "8", "--library", library ?? process.env.TONEARM_LIBRARY ?? "scale"];
    for (const [name, uris] of Object.entries(playlists)) args.push("--playlist", `${name}=${uris.join("|")}`);
    mpd = wsl ? spawn("wsl", ["-d", wsl, "--", fake, ...args], { stdio: "inherit" }) : spawn(fake, args, { stdio: "inherit" });
  };
  const stopMpd = async () => {
    mpd?.kill();
    mpd = null;
    if (wsl && fake) {
      // wsl.exe does not always pass the signal on.
      await new Promise((r) => spawn("wsl", ["-d", wsl, "--", "pkill", "-f", `--socket ${sock}`]).on("exit", r));
    }
  };
  startMpd();
  if (fake) cfg.TONEARM_MPD_SOCKET = sock;
  const url = `http://127.0.0.1:${port}`;
  let child;
  const startTonearm = async () => {
    child = wsl
      ? spawn("wsl", ["-d", wsl, "--", "env", ...Object.entries(cfg).map(([k, v]) => `${k}=${v}`), bin], { stdio: "inherit" })
      : spawn(bin, [], { stdio: "inherit", env: { ...process.env, ...cfg } });
    await waitHealthy(url, child);
    if (fake) await waitPlayer(url);
  };
  const stopTonearm = async () => {
    // Wait (2 s at most) so the server is not writing into the state directory being removed.
    const exited = child.exitCode !== null ? Promise.resolve() : new Promise((r) => child.once("exit", r));
    child.kill();
    await Promise.race([exited, new Promise((r) => setTimeout(r, 2000))]);
  };
  await startTonearm();
  return {
    url,
    hasServer: true,
    hasPlayer: Boolean(fake),
    musicFile,
    trashed,
    moveMusic: (from, to) => {
      if (wsl) {
        const done = spawnSync("wsl", ["-d", wsl, "--", "mv", path.posix.join(musicRoot, from), path.posix.join(musicRoot, to)]);
        if (done.status !== 0) throw new Error(`cannot move ${from}`);
      } else {
        renameSync(path.join(musicRoot, from), path.join(musicRoot, to));
      }
    },
    stopMpd,
    startMpd: async () => {
      startMpd();
      await waitPlayer(url);
    },
    // Same state directory and address, like a service restart.
    restart: async () => {
      await stopTonearm();
      // wsl.exe can be gone before the server is: wait until the port stops answering.
      for (let i = 0; i < 100 && (await fetch(`${url}/api/health`).then(() => true, () => false)); i++) {
        await new Promise((r) => setTimeout(r, 100));
      }
      await startTonearm();
    },
    stop: async () => {
      await stopTonearm();
      await stopMpd();
      for (const dir of [stateDir, musicRoot].filter(Boolean)) {
        if (wsl) spawnSync("wsl", ["-d", wsl, "--", "rm", "-rf", "--", dir]);
        // The server may still be closing files: retry instead of failing with ENOTEMPTY.
        else rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
      }
    },
  };
}
