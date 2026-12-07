// A fake Lidarr (API v1, the few calls Tonearm makes) for the Requests tests: one artist that
// Lidarr already holds, eight albums and two singles. Nothing is ever downloaded: a requested
// album is monitored and searched for, and stays "requested".
import http from "node:http";

export const ARTIST = "11111111-aaaa-4bbb-8ccc-000000000001";
const mbid = (n) => `22222222-aaaa-4bbb-8ccc-${String(n).padStart(12, "0")}`;

const artist = (id) => ({
  id,
  artistName: "Example Artist",
  disambiguation: "",
  foreignArtistId: ARTIST,
  monitored: true,
  monitorNewItems: "none",
  images: [],
});

export function launchFakeLidarr() {
  const albums = [];
  for (let i = 1; i <= 10; i++) {
    albums.push({
      id: 20 + i,
      mbid: mbid(i),
      title: i <= 8 ? `Studio Album ${i}` : `Single ${i - 8}`,
      type: i <= 8 ? "Album" : "Single",
      date: `${2010 + i}-05-03T00:00:00Z`,
      monitored: false,
      lastSearchTime: null,
    });
  }
  const json = (a, listed) => ({
    id: listed ? a.id : 0,
    title: a.title,
    foreignAlbumId: a.mbid,
    albumType: a.type,
    secondaryTypes: [],
    releaseDate: a.date,
    monitored: a.monitored,
    artistId: listed ? 7 : 0,
    artist: artist(listed ? 7 : 0),
    lastSearchTime: a.lastSearchTime,
    statistics: { trackFileCount: 0, trackCount: 10, totalTrackCount: 10, sizeOnDisk: 0, percentOfTracks: 0 },
    images: [],
  });
  const state = { forbidden: false };
  const answer = (method, url, body) => {
    const u = new URL(url, "http://x");
    const p = u.pathname.replace(/^\/api\/v1/, "");
    const q = u.searchParams;
    if (method === "GET" && p === "/system/status") return { version: "3.0.0" };
    if (method === "GET" && p === "/search") {
      return [{ artist: artist(7) }, ...albums.map((a) => ({ album: json(a, false) }))];
    }
    if (method === "GET" && p === "/artist") return [artist(7)];
    if (method === "GET" && p === "/artist/7") return artist(7);
    if (method === "GET" && p === "/album/lookup") {
      const term = q.get("term") ?? "";
      return albums.filter((a) => term.includes(a.mbid)).map((a) => json(a, false));
    }
    if (method === "GET" && p === "/album") {
      const ids = q.getAll("albumIds").map(Number);
      const one = q.get("foreignAlbumId");
      return albums
        .filter((a) => (one ? a.mbid === one : ids.length ? ids.includes(a.id) : true))
        .map((a) => json(a, true));
    }
    if (method === "PUT" && p === "/album/monitor") {
      for (const a of albums) if ((body.albumIds ?? []).includes(a.id)) a.monitored = true;
      return [];
    }
    if (method === "POST" && p === "/command") {
      for (const a of albums) if ((body.albumIds ?? []).includes(a.id)) a.lastSearchTime = new Date().toISOString();
      return { id: 1 };
    }
    if (method === "GET" && p === "/queue") return { page: 1, pageSize: 200, totalRecords: 0, records: [] };
    if (method === "GET" && p === "/rootfolder") return [{ id: 1, path: "/music" }];
    if (method === "GET" && (p === "/qualityprofile" || p === "/metadataprofile")) return [{ id: 1, name: "Standard" }];
    return null;
  };
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => (raw += c));
    req.on("end", () => {
      let body = {};
      try {
        body = raw ? JSON.parse(raw) : {};
      } catch {}
      if (state.forbidden) {
        res.writeHead(403, { "content-type": "text/plain" });
        res.end("Forbidden");
        return;
      }
      const out = answer(req.method ?? "GET", req.url ?? "/", body);
      res.writeHead(out === null ? 404 : 200, { "content-type": "application/json" });
      res.end(JSON.stringify(out ?? {}));
    });
  });
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      resolve({
        url: `http://127.0.0.1:${port}`,
        albums,
        forbid: (on = true) => {
          state.forbidden = on;
        },
        stop: async () => {
          server.closeAllConnections();
          server.close();
        },
      });
    });
  });
}
