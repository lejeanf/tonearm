// See docs/ARCHITECTURE.md, "Service worker".
const BUILD = "__BUILD__";
const CACHE = "tonearm-shell-" + BUILD;
const ASSETS = "__ASSETS__";

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      // "reload" skips the HTTP cache so a half-updated proxy cannot poison the precache.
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
    // Any answer is shown (a 421 from the host guard must not be masked); only errors fall back.
    return res;
  } catch (_) {
    clearTimeout(timer);
  }
  return (await caches.match("/index.html", { cacheName: CACHE })) || fetch(req);
}
