// A fake Lidarr (API v1, the few calls Tonearm makes) for the Requests tests: one artist that
// Lidarr already holds, eight albums and two singles, and "The Example Band" (also in the demo
// library) with a fresh and an upcoming release for Discover; "Sample Quartet" is in the demo
// library but not in Lidarr, and Lidarr's lookup knows it (artists added are kept in `posted`). Nothing is ever downloaded: a requested
// album is monitored and searched for, and stays "requested". `slowSearch(ms)` makes searches
// and lookups take that long, like a Lidarr asking its metadata server about a new term.
// The indexers offer three releases of "Studio Album 2", all rejected; one that is grabbed sits
// stalled in the queue until it is removed. `holdSearch(true)` keeps search commands running.
// It also plays MusicBrainz (`/ws/2/`, the server's `TONEARM_MUSICBRAINZ_URL`): Example Artist
// has a duo and an alias, and the label "Sunday Tapes" releases the duo, Sample Quartet
// ("Night Trains", in the demo library) and Example Artist ("Studio Album 1").
// "Best Of" by The Example Band (one track of it is in the `duplicates` library) has one
// official release of five tracks, for "Find the rest of an album".
import http from "node:http";

export const ARTIST = "11111111-aaaa-4bbb-8ccc-000000000001";
export const BAND = "11111111-aaaa-4bbb-8ccc-000000000002";
const QUARTET = "11111111-aaaa-4bbb-8ccc-000000000003";
const DUO = "33333333-aaaa-4bbb-8ccc-000000000001";
const ALIAS = "33333333-aaaa-4bbb-8ccc-000000000002";
export const LABEL = "44444444-aaaa-4bbb-8ccc-000000000001";
export const BEST_OF = "22222222-aaaa-4bbb-8ccc-000000000034";
const rel = (type, direction, id, name) => ({ type, direction, "target-type": "artist", artist: { id, name } });
const group = (id, title, type, date) => ({ id, title, "primary-type": type, "first-release-date": date });
const release = (rg, ...artists) => ({
  "label-info": [{ label: { id: LABEL, name: "Sunday Tapes" } }],
  "release-group": rg,
  "artist-credit": artists.map(([id, name]) => ({ artist: { id, name } })),
});

// MusicBrainz's answers, or null.
function musicbrainz(p, q) {
  if (p === `/ws/2/artist/${ARTIST}`) {
    return {
      relations: [rel("member of band", "forward", DUO, "Example Duo"), rel("is person", "forward", ALIAS, "Ex Ample")],
    };
  }
  if (p.startsWith("/ws/2/artist/")) return { relations: [] };
  if (p === "/ws/2/label/" || p === "/ws/2/label") {
    const asked = (q.get("query") ?? "").toLowerCase();
    // MusicBrainz having a bad moment.
    if (asked.includes("outage")) return null;
    return { labels: asked.includes("sunday") ? [{ id: LABEL, name: "Sunday Tapes", score: 100 }] : [] };
  }
  if (p === "/ws/2/release" && q.get("release-group") === BEST_OF) {
    const titles = ["Opening", "Harbour", "Paper Moon (Remastered 2011)", "Long Way Round", "Closing"];
    return {
      releases: [
        {
          status: "Official",
          media: [{ position: 1, tracks: titles.map((title, i) => ({ position: i + 1, title, length: 200000 + i * 1000 })) }],
        },
      ],
    };
  }
  if (p === "/ws/2/release" && q.get("label") === LABEL) {
    return {
      "release-count": 4,
      releases: [
        release(group(mbid(41), "Duo EP", "EP", "2024-02-01"), [DUO, "Example Duo"]),
        release(group(mbid(42), "Duo Album", "Album", "2022"), [DUO, "Example Duo"]),
        release(group(mbid(43), "Night Trains", "Album", "2015"), [QUARTET, "Sample Quartet"]),
        release(group(mbid(1), "Studio Album 1", "Album", "2011-05-03"), [ARTIST, "Example Artist"]),
      ],
    };
  }
  return null;
}

const day = (n) => new Date(Date.now() + n * 86400000).toISOString().slice(0, 10) + "T00:00:00Z";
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

const band = {
  id: 8,
  artistName: "The Example Band",
  disambiguation: "",
  foreignArtistId: BAND,
  monitored: true,
  monitorNewItems: "none",
  images: [],
};

// `folders`: artists with a folder under the root. `naming`: Lidarr's naming settings.
export function launchFakeLidarr({ folders = [], naming } = {}) {
  const posted = [];
  const extra = [band, ...folders.map((f, i) => ({ ...artist(60 + i), artistName: f, path: `/music/${f}` }))];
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
  albums.push(
    { id: 31, mbid: mbid(31), title: "Fresh Release", type: "Album", date: day(-20), owner: band },
    { id: 32, mbid: mbid(32), title: "Coming Later", type: "EP", date: day(40), owner: band },
    { id: 33, mbid: mbid(33), title: "First Light", type: "Album", date: day(-10), owner: band },
    { id: 34, mbid: BEST_OF, title: "Best Of", type: "Album", date: "2011-01-01T00:00:00Z", owner: band, found: true },
  );
  for (const a of albums) Object.assign(a, { monitored: false, lastSearchTime: null });
  const json = (a, listed) => ({
    id: listed ? a.id : 0,
    title: a.title,
    foreignAlbumId: a.mbid,
    albumType: a.type,
    secondaryTypes: [],
    releaseDate: a.date,
    monitored: a.monitored,
    artistId: a.owner ? a.owner.id : listed ? 7 : 0,
    artist: a.owner ?? artist(listed ? 7 : 0),
    lastSearchTime: a.lastSearchTime,
    statistics: { trackFileCount: 0, trackCount: 10, totalTrackCount: 10, sizeOnDisk: 0, percentOfTracks: 0 },
    images: [],
  });
  const state = { forbidden: false, slowMs: 0, holdSearch: false };
  const commands = [];
  const grabbed = [];
  const blocklisted = [];
  let queue = [];
  const offer = (n, title, quality, seeders, rejection) => ({
    guid: `guid-${n}`,
    indexerId: 3,
    indexer: "Example Indexer",
    title,
    quality: { quality: { id: n, name: quality } },
    size: 90_000_000 * n,
    seeders,
    protocol: "TorrentDownloadProtocol",
    rejected: true,
    rejections: [rejection],
  });
  const offers = [
    offer(1, "Example Artist - Studio Album 2 [MP3]", "MP3-320", 12, "MP3-320 is not wanted in profile"),
    offer(2, "Example Artist - Studio Album 2 [V0]", "MP3-VBR-V0", 4, "MP3-VBR-V0 is not wanted in profile"),
    offer(3, "Example Artist - Discography", "FLAC", 2, "Wrong track count"),
  ];
  const answer = (method, url, body) => {
    const u = new URL(url, "http://x");
    const p = u.pathname.replace(/^\/api\/v1/, "");
    const q = u.searchParams;
    if (u.pathname.startsWith("/ws/2/")) return musicbrainz(u.pathname, q);
    if (method === "GET" && p === "/system/status") return { version: "3.0.0" };
    if (method === "GET" && p === "/search") {
      const term = (q.get("term") ?? "").toLowerCase();
      const hits = albums.filter((a) => !a.owner || (a.found && term.includes(a.title.toLowerCase())));
      return [{ artist: artist(7) }, ...hits.map((a) => ({ album: json(a, false) }))];
    }
    if (method === "GET" && p === "/artist") return [artist(7), ...extra];
    if (method === "GET" && p === "/artist/lookup") {
      return (q.get("term") ?? "").includes("Sample Quartet")
        ? [{ artistName: "Sample Quartet", foreignArtistId: QUARTET, images: [] }]
        : [];
    }
    if (method === "POST" && p === "/artist") {
      posted.push(body);
      extra.push({ id: 40 + posted.length, ...body });
      return { id: 40 + posted.length };
    }
    if (method === "GET" && p === "/artist/7") return artist(7);
    if (method === "GET" && p === "/album/lookup") {
      const term = q.get("term") ?? "";
      return albums.filter((a) => term.includes(a.mbid)).map((a) => json(a, false));
    }
    if (method === "GET" && p === "/calendar") return albums.filter((a) => !a.found).map((a) => json(a, true));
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
      commands.push(body);
      for (const a of albums) if ((body.albumIds ?? []).includes(a.id)) a.lastSearchTime = new Date().toISOString();
      return { id: commands.length };
    }
    if (method === "GET" && p.startsWith("/command/")) return { status: state.holdSearch ? "started" : "completed" };
    if (method === "GET" && /^\/album\/\d+$/.test(p)) {
      const one = albums.find((a) => a.id === Number(p.slice("/album/".length)));
      return one ? json(one, true) : null;
    }
    if (method === "GET" && p === "/release") return q.get("albumId") === "22" ? offers : [];
    if (method === "POST" && p === "/release") {
      grabbed.push(body);
      queue = [
        {
          id: 500 + grabbed.length,
          albumId: body.albumId,
          size: 1000,
          sizeleft: 1000,
          status: "warning",
          trackedDownloadStatus: "ok",
          trackedDownloadState: "downloading",
          errorMessage: "The download is stalled with no connections",
        },
      ];
      return {};
    }
    if (method === "DELETE" && p.startsWith("/queue/")) {
      blocklisted.push({ id: Number(p.slice("/queue/".length)), blocklist: q.get("blocklist") });
      queue = [];
      return {};
    }
    if (method === "GET" && p === "/queue") return { page: 1, pageSize: 200, totalRecords: queue.length, records: queue };
    if (naming && method === "GET" && p === "/config/naming") return naming;
    if (naming && method === "PUT" && p.startsWith("/config/naming/")) return Object.assign(naming, body);
    if (naming && method === "GET" && p === "/config/metadataprovider") return { writeAudioTags: "no" };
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
      const path = new URL(req.url ?? "/", "http://x").pathname;
      const slow = path === "/api/v1/search" || path.endsWith("/lookup") ? state.slowMs : 0;
      setTimeout(() => {
        res.writeHead(out === null ? 404 : 200, { "content-type": "application/json" });
        res.end(JSON.stringify(out ?? {}));
      }, slow);
    });
  });
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      resolve({
        url: `http://127.0.0.1:${port}`,
        albums,
        posted,
        forbid: (on = true) => {
          state.forbidden = on;
        },
        commands,
        grabbed,
        blocklisted,
        holdSearch: (on) => {
          state.holdSearch = on;
        },
        slowSearch: (ms) => {
          state.slowMs = ms;
        },
        stop: async () => {
          server.closeAllConnections();
          server.close();
        },
      });
    });
  });
}
