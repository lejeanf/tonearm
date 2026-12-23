import { expect, test } from "@playwright/test";
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { startStatic } from "./static-server.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const dist = path.resolve(here, process.env.TONEARM_DIST ?? process.env.TONEARM_UI_DIST ?? "../crates/tonearm-ui/dist");
let dir: string;
let site: Awaited<ReturnType<typeof startStatic>>;

test.beforeAll(async () => {
  dir = mkdtempSync(path.join(os.tmpdir(), "tonearm-update-"));
  cpSync(dist, dir, { recursive: true });
  site = await startStatic(dir, { cache: false });
});

test.afterAll(async () => {
  await site?.stop();
  if (dir) rmSync(dir, { recursive: true, force: true });
});

test("favicon and touch icon URLs change with their content", async ({ page }) => {
  await page.goto(site.url);
  const icon = await page.locator('link[rel="icon"]').getAttribute("href");
  expect(icon).toMatch(/^\/icon-[0-9a-f]{16}\.svg$/);
  expect(await page.locator('link[rel="apple-touch-icon"]').getAttribute("href")).toMatch(/\?v=[0-9a-f]{10}$/);
  const manifest = await (await page.request.get(`${site.url}/manifest.webmanifest`)).text();
  expect(manifest).toContain(icon!);
  expect(manifest).toMatch(/icon-192\.png\?v=[0-9a-f]{10}/);
  await expect(page.locator('link[rel="icon"][href="/icon.svg"]')).toHaveCount(0);
});

test("a rebuild shows on the next reload, and the shell still loads offline", async ({ page, context }) => {
  await page.goto(site.url);
  await page.evaluate(() => navigator.serviceWorker.ready.then(() => true));
  await page.reload();
  await page.waitForFunction(() => !!navigator.serviceWorker.controller);
  await expect(page.locator('meta[name="x-update-test"]')).toHaveCount(0);

  const index = readFileSync(path.join(dir, "index.html"), "utf8");
  writeFileSync(path.join(dir, "index.html"), index.replace("</head>", '<meta name="x-update-test" content="v2"></head>'));
  const sw = readFileSync(path.join(dir, "sw.js"), "utf8");
  writeFileSync(path.join(dir, "sw.js"), sw.replace(/const BUILD = "[^"]*"/, 'const BUILD = "bumped"'));

  await page.reload();
  await expect(page.locator('meta[name="x-update-test"]')).toHaveCount(1);
  await expect.poll(() => page.evaluate(async () => (await caches.keys()).join(","))).toBe("tonearm-shell-bumped");

  await context.setOffline(true);
  await page.reload();
  await expect(page.locator("header.top")).toHaveCount(1);
  await context.setOffline(false);
});
