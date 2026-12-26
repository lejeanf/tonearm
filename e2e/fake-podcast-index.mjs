import http from "node:http";
import { fileURLToPath } from "node:url";
import { launchFake, listen } from "./fake-server.mjs";

const feed = (id, title, author, language, category, episodes) => ({
  id,
  title,
  url: `https://feeds.example.com/${id}.xml`,
  author,
  artwork: "",
  language,
  categories: { 104: category },
  episodeCount: episodes,
  newestItemPubdate: 1700000000,
  dead: 0,
  medium: "podcast",
});

export const FEEDS = [
  feed(11, "Studio Notes", "Ada", "en", "Music", 212),
  feed(12, "Long Drive", "Bo", "fr", "Society", 40),
  feed(13, "Synth Hour", "Cy", "en", "Music", 90),
];

const seen = [];

export function startFakePodcastIndex(port = 0, host = "127.0.0.1") {
  const server = http.createServer((req, res) => {
    const url = new URL(req.url ?? "/", `http://${req.headers.host}`);
    let body = null;
    if (url.pathname === "/__seen") {
      body = seen;
    } else if (!req.headers["x-auth-key"] || !req.headers["x-auth-date"] || !req.headers.authorization) {
      res.writeHead(401, { "content-length": 0 });
      res.end();
      return;
    } else if (url.pathname === "/search/byterm") {
      seen.push(req.url);
      const q = (url.searchParams.get("q") ?? "").toLowerCase();
      body = { status: "true", feeds: FEEDS.filter((f) => f.title.toLowerCase().includes(q)) };
    } else if (url.pathname === "/podcasts/trending" || url.pathname === "/recent/feeds") {
      seen.push(req.url);
      const lang = url.searchParams.get("lang");
      const cat = url.searchParams.get("cat");
      body = {
        status: "true",
        feeds: FEEDS.filter((f) => (!lang || f.language === lang) && (!cat || Object.values(f.categories).includes(cat))),
      };
    } else if (url.pathname === "/categories/list") {
      seen.push(req.url);
      body = { status: "true", feeds: [{ id: 1, name: "Music" }, { id: 2, name: "Society" }] };
    } else if (url.pathname === "/podcasts/byfeedid") {
      seen.push(req.url);
      const found = FEEDS.find((f) => String(f.id) === url.searchParams.get("id"));
      body = { status: "true", feed: found ?? [] };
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
  return listen(server, port, host);
}

export const launchFakePodcastIndex = () => launchFake(fileURLToPath(import.meta.url), startFakePodcastIndex);

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { port } = await startFakePodcastIndex(Number(process.argv[2] ?? 0));
  console.log(`listening ${port}`);
}
