import http from "node:http";
import { fileURLToPath } from "node:url";
import { listen } from "./fake-server.mjs";

const NOTES = `### Added

- **Sleep timer.** Choose a time in **Settings > Playback** and the music fades out at its end.
  - It also stops a radio station.
- **Bigger covers** on the album page.

### Fixed

- **The queue keeps its place** after a song is removed. See [the guide](https://example.com/guide).
- A folder named \`<b>Live</b>\` is shown as it is written.
`;

export const RELEASES = [
  { version: "9.1.0-rc.1", prerelease: true, date: "2026-12-05", body: "A beta for the brave" },
  { version: "9.0.0", prerelease: false, date: "2026-12-01", body: NOTES },
  { version: "0.0.1", prerelease: false, date: "2026-01-02", body: "An old release" },
];

const assetNames = (v) => {
  const bin = `tonearm-v${v}-x86_64-unknown-linux-musl`;
  return [bin, `${bin}.minisig`, "SHA256SUMS", "SHA256SUMS.minisig"];
};

export function startFakeGitHub(port = 0, host = "127.0.0.1") {
  let listRequests = 0;
  const server = http.createServer((req, res) => {
    const base = `http://${req.headers.host}`;
    const url = new URL(req.url ?? "/", base);
    if (url.pathname === "/repos/lejeanf/tonearm/releases") {
      listRequests++;
      const list = RELEASES.map((r) => ({
        tag_name: `v${r.version}`,
        prerelease: r.prerelease,
        draft: false,
        published_at: `${r.date}T10:00:00Z`,
        body: r.body,
        assets: assetNames(r.version).map((name) => ({
          name,
          browser_download_url: `${base}/lejeanf/tonearm/releases/download/v${r.version}/${name}`,
        })),
      }));
      const body = JSON.stringify(list);
      res.writeHead(200, { "content-type": "application/json", "content-length": Buffer.byteLength(body) });
      res.end(body);
      return;
    }
    const dl = url.pathname.match(/^\/lejeanf\/tonearm\/releases\/download\/(.+)$/);
    if (dl) {
      res.writeHead(302, { location: `/assets/${dl[1]}`, "content-length": 0 });
      res.end();
      return;
    }
    if (url.pathname.startsWith("/assets/")) {
      const body = url.pathname.endsWith(".minisig")
        ? "untrusted comment: not a real signature\nnot-base64\ntrusted comment: tonearm x\nnot-base64\n"
        : `fake ${url.pathname}\n`;
      res.writeHead(200, { "content-type": "application/octet-stream", "content-length": Buffer.byteLength(body) });
      res.end(body);
      return;
    }
    res.writeHead(404, { "content-length": 0 });
    res.end();
  });
  return listen(server, port, host).then((bound) => ({ ...bound, listRequests: () => listRequests }));
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { port } = await startFakeGitHub(Number(process.argv[2] ?? 0));
  console.log(`listening ${port}`);
}
