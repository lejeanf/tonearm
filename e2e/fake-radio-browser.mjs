// A fake radio-browser.info for the Discover tests: the search, the address lookup and the
// three filter lists, in radio-browser's JSON shape. The server is pointed at it with
// TONEARM_RADIO_DIRECTORY_URL, so no test ever asks the real directory. The stations are
// invented; their stream addresses are never opened (only a pasted address that the directory
// does not know would be, and the tests do not paste one).
//
//   import { launchFakeRadioBrowser } from "./fake-radio-browser.mjs"  -> { url, stop }
//   node fake-radio-browser.mjs [port]                                   (prints "listening <port>")
import { spawn } from "node:child_process";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const station = (uuid, name, slug, tags, countrycode, country, language, codec, bitrate, clickcount) => ({
  stationuuid: uuid,
  name,
  url: `https://stream.example.com/${slug}`,
  url_resolved: `https://stream.example.com/${slug}`,
  homepage: `https://www.example.com/${slug}`,
  favicon: "",
  tags,
  countrycode,
  country,
  language,
  codec,
  bitrate,
  clickcount,
  lastcheckok: 1,
});

export const STATIONS = [
  station("u-glass", "Glass Wave", "glass-wave", "electronic,ambient", "NL", "Netherlands", "dutch", "AAC", 128, 900),
  station("u-harbour", "Harbour FM", "harbour-fm", "jazz,live", "NO", "Norway", "norwegian", "AAC", 128, 800),
  station("u-bbc1", "BBC Radio 1", "bbc-radio-1", "pop,dance", "GB", "The United Kingdom", "english", "AAC", 128, 700),
  station("u-bbcws", "BBC World Service", "bbc-world-service", "news,talk", "GB", "The United Kingdom", "english", "MP3", 96, 600),
];

const TAGS = [
  { name: "pop", stationcount: 900 },
  { name: "jazz", stationcount: 400 },
  { name: "electronic", stationcount: 300 },
];
const COUNTRIES = [
  { name: "Norway", iso_3166_1: "NO", stationcount: 300 },
  { name: "The United Kingdom", iso_3166_1: "GB", stationcount: 800 },
  { name: "Netherlands", iso_3166_1: "NL", stationcount: 200 },
];
const LANGUAGES = [
  { name: "english", stationcount: 5000 },
  { name: "dutch", stationcount: 700 },
  { name: "norwegian", stationcount: 500 },
];

function search(q) {
  const name = (q.get("name") ?? "").toLowerCase();
  const tag = (q.get("tag") ?? "").toLowerCase();
  const code = (q.get("countrycode") ?? "").toUpperCase();
  const language = (q.get("language") ?? "").toLowerCase();
  return STATIONS.filter(
    (s) =>
      s.name.toLowerCase().includes(name) &&
      (!tag || s.tags.split(",").includes(tag)) &&
      (!code || s.countrycode === code) &&
      (!language || s.language === language),
  ).slice(0, Number(q.get("limit") ?? 30));
}

export function startFakeRadioBrowser(port = 0, host = "127.0.0.1") {
  const server = http.createServer((req, res) => {
    const url = new URL(req.url ?? "/", `http://${req.headers.host}`);
    let body = null;
    switch (url.pathname) {
      case "/json/stations/search":
        body = search(url.searchParams);
        break;
      case "/json/stations/byurl":
        body = STATIONS.filter((s) => s.url_resolved === url.searchParams.get("url"));
        break;
      case "/json/tags":
        body = TAGS;
        break;
      case "/json/countries":
        body = COUNTRIES;
        break;
      case "/json/languages":
        body = LANGUAGES;
        break;
    }
    if (body === null) {
      res.writeHead(404, { "content-length": 0 });
      res.end();
      return;
    }
    const text = JSON.stringify(body);
    res.writeHead(200, { "content-type": "application/json", "content-length": Buffer.byteLength(text) });
    res.end(text);
  });
  return new Promise((resolve) => {
    server.listen(port, host, () => {
      const p = server.address().port;
      resolve({
        port: p,
        url: `http://${host}:${p}`,
        stop: () =>
          new Promise((r) => {
            server.closeAllConnections();
            server.close(() => r());
          }),
      });
    });
  });
}

/**
 * The fake where the server can reach it: here, or inside the WSL distro when the server is a
 * Linux binary run through `wsl -d <TONEARM_WSL>`.
 */
export async function launchFakeRadioBrowser() {
  const wsl = process.env.TONEARM_WSL;
  if (!wsl) return startFakeRadioBrowser();
  const here = path.dirname(fileURLToPath(import.meta.url));
  const script = path
    .join(here, "fake-radio-browser.mjs")
    .replace(/^([A-Za-z]):/, (_, d) => `/mnt/${d.toLowerCase()}`)
    .replace(/\\/g, "/");
  const child = spawn("wsl", ["-d", wsl, "--", "node", script, "0"], { stdio: ["ignore", "pipe", "inherit"] });
  const stop = async () => {
    child.kill();
    await new Promise((r) => spawn("wsl", ["-d", wsl, "--", "pkill", "-f", "fake-radio-browser.mjs"]).on("exit", r));
  };
  const port = await new Promise((resolve, reject) => {
    child.stdout.on("data", (d) => {
      const m = d.toString().match(/listening (\d+)/);
      if (m) resolve(Number(m[1]));
    });
    child.on("exit", () => reject(new Error("the fake radio-browser did not start")));
  });
  return { port, url: `http://127.0.0.1:${port}`, stop };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { port } = await startFakeRadioBrowser(Number(process.argv[2] ?? 0));
  console.log(`listening ${port}`);
}
