// Minimal static file server for dist directories: brotli (precomputed once per
// file, like the real server's embedded assets), immutable caching for hashed
// files and no-cache for the entry points. Used for the spikes and as the
// fallback target of the budget harness when no Tonearm binary is given.
// It has no /ws endpoint: the app shows "Offline" against it.
//
//   node static-server.mjs <dir> [port]
import http from "node:http";
import { readFileSync, existsSync, statSync } from "node:fs";
import { brotliCompressSync, constants } from "node:zlib";
import path from "node:path";
import { fileURLToPath } from "node:url";

const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".wasm": "application/wasm",
  ".json": "application/json",
  ".webmanifest": "application/manifest+json",
  ".svg": "image/svg+xml",
  ".png": "image/png",
};
const COMPRESSIBLE = new Set([".html", ".js", ".css", ".wasm", ".json", ".webmanifest", ".svg"]);
const HASHED = /[-.][0-9a-f]{16}(_bg)?\.[a-z]+$/;

export function startStatic(dir, port = 0) {
  const cache = new Map();
  dir = path.resolve(dir);
  const load = (file) => {
    let hit = cache.get(file);
    if (!hit) {
      const raw = readFileSync(file);
      const ext = path.extname(file);
      const br = COMPRESSIBLE.has(ext)
        ? brotliCompressSync(raw, { params: { [constants.BROTLI_PARAM_QUALITY]: 9 } })
        : null;
      hit = { raw, br, ext };
      cache.set(file, hit);
    }
    return hit;
  };
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, "http://x");
    let rel = decodeURIComponent(url.pathname);
    if (rel.endsWith("/")) rel += "index.html";
    const file = path.join(dir, path.normalize(rel));
    if (!file.startsWith(dir) || !existsSync(file) || !statSync(file).isFile()) {
      res.writeHead(404).end("not found");
      return;
    }
    const { raw, br, ext } = load(file);
    const useBr = br && /\bbr\b/.test(req.headers["accept-encoding"] ?? "");
    const body = useBr ? br : raw;
    res.writeHead(200, {
      "content-type": TYPES[ext] ?? "application/octet-stream",
      "content-length": body.length,
      "cache-control": HASHED.test(rel) ? "public, max-age=31536000, immutable" : "no-cache",
      ...(br ? { vary: "Accept-Encoding" } : {}),
      ...(useBr ? { "content-encoding": "br" } : {}),
    });
    res.end(req.method === "HEAD" ? undefined : body);
  });
  return new Promise((resolve) =>
    server.listen(port, "127.0.0.1", () => resolve({ server, port: server.address().port })),
  );
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { port } = await startStatic(path.resolve(process.argv[2] ?? "."), Number(process.argv[3] ?? 0));
  console.log(`listening on http://127.0.0.1:${port}`);
}
