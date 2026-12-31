import http from "node:http";
import { listen } from "./fake-server.mjs";

export function launchFakeSlskd() {
  const state = { searches: [], downloads: [] };
  const server = http.createServer((req, res) => {
    const path = (req.url ?? "/").replace(/^\/api\/v0/, "");
    const known = {
      "/searches": state.searches,
      "/transfers/downloads": state.downloads,
    };
    const out = path.startsWith("/users/") ? { presence: "Online" } : known[path];
    res.writeHead(out ? 200 : 404, { "content-type": "application/json" });
    res.end(JSON.stringify(out ?? {}));
  });
  return listen(server).then(({ url, stop }) => ({
    url,
    stop,
    search: (searchText, { state: at = "Completed, TimedOut", files = 0, users = 0, hoursAgo = 2 } = {}) => {
      state.searches.push({
        id: `s${state.searches.length}`,
        searchText,
        state: at,
        fileCount: files,
        lockedFileCount: 0,
        responseCount: users,
        startedAt: new Date(Date.now() - hoursAgo * 3_600_000).toISOString(),
        responses: [],
      });
    },
    download: (username, directory, file) => {
      state.downloads.push({
        username,
        directories: [{ directory, files: [{ requestedAt: new Date().toISOString(), ...file }] }],
      });
    },
  }));
}
