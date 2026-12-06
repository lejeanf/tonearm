// A rebuild must be visible on the very next reload, and the favicon must not be stuck in
// the browser's cache. Serves a throwaway copy of dist/ (read from disk per request) so the
// test can swap index.html and sw.js while the page is open.
import { expect, test } from "@playwright/test";
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync, existsSync } from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const dist = path.resolve(here, process.env.TONEARM_DIST ?? "../crates/tonearm-ui/dist");
const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".wasm": "application/wasm",
  ".webmanifest": "application/manifest+json",
  ".svg": "image/svg+xml",
  ".png": "image/png",
};

let dir: string;
let server: http.Server;
let url: string;

test.beforeAll(async () => {
  dir = mkdtempSync(path.join(os.tmpdir(), "tonearm-update-"));
  cpSync(dist, dir, { recursive: true });
  server = http.createServer((req, res) => {
    const p = new URL(req.url ?? "/", "http://x").pathname;
    const file = path.join(dir, p === "/" ? "index.html" : p);
    if (!file.startsWith(dir) || !existsSync(file)) {
      res.writeHead(404).end();
      return;
    }
    res.writeHead(200, { "content-type": TYPES[path.extname(file)] ?? "application/octet-stream", "cache-control": "no-cache" });
    res.end(readFileSync(file));
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  url = `http://127.0.0.1:${(server.address() as { port: number }).port}`;
});

test.afterAll(() => {
  server.closeAllConnections();
  server.close();
  rmSync(dir, { recursive: true, force: true });
});

test("favicon and touch icon URLs change with their content", async ({ page }) => {
  await page.goto(url);
  const icon = await page.locator('link[rel="icon"]').getAttribute("href");
  expect(icon).toMatch(/^\/icon-[0-9a-f]{16}\.svg$/);
  expect(await page.locator('link[rel="apple-touch-icon"]').getAttribute("href")).toMatch(/\?v=[0-9a-f]{10}$/);
  const manifest = await (await page.request.get(`${url}/manifest.webmanifest`)).text();
  expect(manifest).toContain(icon!);
  expect(manifest).toMatch(/icon-192\.png\?v=[0-9a-f]{10}/);
  await expect(page.locator('link[rel="icon"][href="/icon.svg"]')).toHaveCount(0);
});

test("a rebuild shows on the next reload, and the shell still loads offline", async ({ page, context }) => {
  await page.goto(url);
  await page.evaluate(() => navigator.serviceWorker.ready.then(() => true));
  await page.reload();
  await page.waitForFunction(() => !!navigator.serviceWorker.controller);
  await expect(page.locator('meta[name="x-update-test"]')).toHaveCount(0);

  // "Rebuild": new index.html and a new worker (the build hash changes with any asset).
  const index = readFileSync(path.join(dir, "index.html"), "utf8");
  writeFileSync(path.join(dir, "index.html"), index.replace("</head>", '<meta name="x-update-test" content="v2"></head>'));
  const sw = readFileSync(path.join(dir, "sw.js"), "utf8");
  writeFileSync(path.join(dir, "sw.js"), sw.replace(/const BUILD = "[^"]*"/, 'const BUILD = "bumped"'));

  await page.reload();
  await expect(page.locator('meta[name="x-update-test"]')).toHaveCount(1);
  // The new worker takes over and the old cache goes.
  await expect.poll(() => page.evaluate(async () => (await caches.keys()).join(","))).toBe("tonearm-shell-bumped");

  await context.setOffline(true);
  await page.reload();
  await expect(page.locator("header.top")).toHaveCount(1);
  await context.setOffline(false);
});
