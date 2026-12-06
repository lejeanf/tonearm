// Tonearm service worker. Generated into dist/sw.js by scripts/gen-sw.sh, which
// fills in BUILD (a hash of every shipped file) and ASSETS (the hashed files).
// The bytes of sw.js therefore change whenever any asset changes, which is what
// makes the browser install the new worker.
//
// Strategy: precache the whole shell under a cache named after the build. Hashed
// assets (JS, WASM, CSS, icons) are answered cache-first. Navigations (index.html)
// are network-first with a short timeout, falling back to the precached copy when
// offline or slow, so a rebuild shows on the very next reload instead of the one
// after. A changed sw.js installs, skips waiting, claims the open pages and deletes
// the old cache on activate. If the network index.html is newer than this worker's
// build, the hashed files it references are fetched from the network on demand.
// /api/* and /ws are never touched.
const BUILD = "__BUILD__";
const CACHE = "tonearm-shell-" + BUILD;
const ASSETS = "__ASSETS__";

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      // cache: "reload" skips the HTTP cache so a half-updated proxy cannot
      // poison the precache with a stale file.
      .then((cache) => cache.addAll(ASSETS.map((url) => new Request(url, { cache: "reload" }))))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(
          keys.filter((k) => k.startsWith("tonearm-shell-") && k !== CACHE).map((k) => caches.delete(k)),
        ),
      )
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const req = event.request;
  if (req.method !== "GET") return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;
  // Never cached or answered from the shell: /api, /api/* and /ws (a bare "/api" included).
  if (url.pathname === "/api" || url.pathname.startsWith("/api/") || url.pathname === "/ws") return;

  if (req.mode === "navigate") {
    event.respondWith(navigate(req));
    return;
  }
  // ignoreSearch: icon links carry a ?v=<hash> that is not part of the cached name.
  event.respondWith(
    caches.match(req, { cacheName: CACHE, ignoreSearch: true }).then((hit) => hit || fetch(req)),
  );
});

const NAV_TIMEOUT_MS = 1500;

async function navigate(req) {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), NAV_TIMEOUT_MS);
  try {
    const res = await fetch(req, { signal: ctl.signal });
    clearTimeout(timer);
    // Any answer is shown as is (a 421 from the host guard must not be masked by the cache);
    // only a network error or the timeout falls back to the cached shell.
    return res;
  } catch (_) {
    clearTimeout(timer);
  }
  return (await caches.match("/index.html", { cacheName: CACHE })) || fetch(req);
}
