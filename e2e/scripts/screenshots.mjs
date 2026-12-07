// Captures the screenshots used by README.md and docs/USER-GUIDE.md.
//
//   cd e2e && node scripts/screenshots.mjs            (uses http://localhost:18080)
//   BASE_URL=http://127.0.0.1:8080 node scripts/screenshots.mjs
//
// The app must be running with its sample data (the orange "Preview" pill). The Discover shots
// need a server started with TONEARM_RADIO_DIRECTORY_URL pointing at fake-radio-browser.mjs
// (node e2e/fake-radio-browser.mjs 18081). Output goes to
// docs/images/. Phone shots are 390x844 at 2x; the desktop shot is 1280x800 at 1x.
import { chromium } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const BASE = process.env.BASE_URL ?? "http://localhost:18080";
const OUT = process.env.OUT_DIR ?? join(dirname(fileURLToPath(import.meta.url)), "..", "..", "docs", "images");
mkdirSync(OUT, { recursive: true });

const browser = await chromium.launch();

async function open(ctx, hash) {
  const page = await ctx.newPage();
  await page.goto(`${BASE}/#${hash}`);
  // The app has mounted (not just the skeleton) once it marks itself interactive.
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(500);
  return page;
}

async function shot(page, name) {
  await page.waitForTimeout(400);
  await page.screenshot({ path: join(OUT, `${name}.png`) });
  console.log("wrote", name);
}

const phone = await browser.newContext({
  viewport: { width: 390, height: 844 },
  deviceScaleFactor: 2,
  isMobile: true,
  hasTouch: true,
  reducedMotion: "reduce",
});
const desktop = await browser.newContext({
  viewport: { width: 1280, height: 800 },
  deviceScaleFactor: 1,
  reducedMotion: "reduce",
});

// Each phone shot gets a fresh page so one state never leaks into the next.
const simple = [
  ["radios-favourites", "/radios"],
  ["music-artists", "/music/artists"],
  ["music-album", "/music/album/1"],
  ["music-playlists", "/music/playlists"],
  ["music-requests", "/music/requests"],
  ["queue", "/queue"],
  ["settings", "/settings"],
  ["settings-updates", "/settings/updates"],
];
for (const [name, hash] of simple) {
  const p = await open(phone, hash);
  await shot(p, name);
  await p.close();
}

// Discover, then the add-to-favourites sheet.
{
  const p = await open(phone, "/radios/discover");
  await shot(p, "radios-discover");
  await p.getByRole("button", { name: /^Add .* to favourites$/ }).first().click();
  await shot(p, "radios-add-sheet");
  await p.close();
}

// Artist request: pick albums.
{
  const p = await open(phone, "/music/requests/artist/2");
  await p.getByRole("button", { name: "Studio albums" }).click();
  await shot(p, "request-albums");
  await p.close();
}

// Cover finder sheet.
{
  const p = await open(phone, "/music/covers");
  await p.locator("main button", { hasText: /Find cover for|Night Trains/ }).first().click();
  await shot(p, "cover-finder");
  await p.close();
}

// Automation editor.
{
  const p = await open(phone, "/settings/automations/1");
  await shot(p, "automation-editor");
  await p.close();
}

// Full player, opened from the mini player.
{
  const p = await open(phone, "/music/artists");
  await p.locator("a.np-open").click();
  await p.waitForFunction(() => location.hash === "#/player");
  await shot(p, "player");
  await p.close();
}

// One desktop view.
// REVIEW=1 adds the other desktop pages (for design reviews; not used in the docs).
const desktopShots = [["desktop-music", "/music/artists"]];
if (process.env.REVIEW) {
  desktopShots.push(["desktop-radios", "/radios"], ["desktop-settings", "/settings"], ["desktop-queue", "/queue"]);
}
for (const [name, hash] of desktopShots) {
  const p = await open(desktop, hash);
  await shot(p, name);
  await p.close();
}

await browser.close();
