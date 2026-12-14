import { spawn } from "node:child_process";
import path from "node:path";

export function listen(server, port = 0, host = "127.0.0.1") {
  return new Promise((resolve) => {
    server.listen(port, host, () => {
      const bound = server.address().port;
      resolve({
        port: bound,
        url: `http://${host}:${bound}`,
        stop: () =>
          new Promise((done) => {
            server.closeAllConnections();
            server.close(() => done());
          }),
      });
    });
  });
}

export async function launchFake(script, start) {
  const wsl = process.env.TONEARM_WSL;
  if (!wsl) return start();
  const name = path.basename(script);
  const inWsl = script.replace(/^([A-Za-z]):/, (_, d) => `/mnt/${d.toLowerCase()}`).replace(/\\/g, "/");
  const child = spawn("wsl", ["-d", wsl, "--", "node", inWsl, "0"], { stdio: ["ignore", "pipe", "inherit"] });
  const stop = async () => {
    child.kill();
    await new Promise((r) => spawn("wsl", ["-d", wsl, "--", "pkill", "-f", name]).on("exit", r));
  };
  const port = await new Promise((resolve, reject) => {
    child.stdout.on("data", (d) => {
      const m = d.toString().match(/listening (\d+)/);
      if (m) resolve(Number(m[1]));
    });
    child.on("exit", () => reject(new Error(`${name} did not start`)));
  });
  return { port, url: `http://127.0.0.1:${port}`, stop };
}
