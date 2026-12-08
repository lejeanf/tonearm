// Captures the screenshots used by README.md and docs/USER-GUIDE.md, from a real server on
// the fake MPD's demo library and fake outside services. Needs TONEARM_BIN and
// TONEARM_FAKE_MPD (see docs/DEVELOPMENT.md):
//
//   cd e2e && TONEARM_BIN=... TONEARM_FAKE_MPD=... node scripts/screenshots.mjs
//
// Output goes to docs/images/ (or OUT_DIR). Phone shots are 390x844 at 2x; the desktop shot
// is 1280x800 at 1x.
import { chromium } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { startFakeCuemix } from "../fake-cuemix.mjs";
import { startFakeGitHub } from "../fake-github.mjs";
import { launchFakeLidarr } from "../fake-lidarr.mjs";
import { startFakeRadioBrowser } from "../fake-radio-browser.mjs";
import { startServer } from "../start-server.mjs";

const OUT = process.env.OUT_DIR ?? join(dirname(fileURLToPath(import.meta.url)), "..", "..", "docs", "images");
mkdirSync(OUT, { recursive: true });

const BAND = "The Example Band/First Light";

/** A WAV whose loudness varies, so the waveform has a shape. */
function wav(seconds = 60, rate = 8000) {
  const n = seconds * rate;
  const b = Buffer.alloc(44 + n * 2);
  b.write("RIFF", 0);
  b.writeUInt32LE(36 + n * 2, 4);
  b.write("WAVEfmt ", 8);
  b.writeUInt32LE(16, 16);
  b.writeUInt16LE(1, 20);
  b.writeUInt16LE(1, 22);
  b.writeUInt32LE(rate, 24);
  b.writeUInt32LE(rate * 2, 28);
  b.writeUInt16LE(2, 32);
  b.writeUInt16LE(16, 34);
  b.write("data", 36);
  b.writeUInt32LE(n * 2, 40);
  for (let i = 0; i < n; i++) {
    const t = i / n;
    const swell = 0.25 + 0.75 * Math.abs(Math.sin(t * 11) * Math.sin(t * 3.1 + 0.7));
    b.writeInt16LE(Math.round(26000 * swell * Math.sin(i / 3)), 44 + i * 2);
  }
  return b;
}

const station = (id, name, country, codec, bitrate, tags) => ({
  id,
  name,
  streams: [`http://192.0.2.50/${id}`],
  country,
  codec,
  bitrate,
  tags,
});

const files = {
  "radios.json": JSON.stringify({
    version: 1,
    next_id: 4,
    stations: [
      station(1, "Glass Wave", "NL", "AAC", 128, ["electronic", "ambient"]),
      station(2, "Harbour FM", "NO", "AAC", 128, ["jazz", "live"]),
      station(3, "Night Desk", "FR", "MP3", 192, ["classical"]),
    ],
  }),
  "automations.json": JSON.stringify({
    version: 1,
    next_device: 2,
    next_rule: 2,
    devices: [{ id: 1, name: "Desk plug", addr: "192.0.2.10" }],
    rules: [
      {
        id: 1,
        name: "Morning music",
        enabled: true,
        trigger: { power_above: { device: 1, watts: 20, secs: 10 } },
        conditions: [{ between: { from: "07:00", to: "11:00" } }, "nothing_playing"],
        actions: ["monitors_on", { play_playlist: { name: "Morning", shuffle: true } }],
      },
    ],
    last_runs: [],
    last_ok: {},
  }),
  "settings.json": JSON.stringify({ "discover.similar": "off", "discover.related": "off" }),
  "update-status.json": JSON.stringify({ helper: 1, previous: "0.1.5", at: 0 }),
};

const cuemix = await startFakeCuemix();
cuemix.room.meters = "still";
const github = await startFakeGitHub();
const radios = await startFakeRadioBrowser();
const lidarr = await launchFakeLidarr();
const target = await startServer({
  library: "demo",
  music: ["Sample Quartet/Night Trains/01 Platform.flac", "Sample Quartet/Night Trains/02 Signal.flac"],
  audio: { [`${BAND}/01 Opening.flac`]: wav() },
  playlists: {
    Morning: [`${BAND}/01 Opening.flac`, `${BAND}/02 Harbour.flac`, `${BAND}/03 Paper Moon.flac`],
    Dinner: ["Sample Quartet/Night Trains/01 Platform.flac", "Sample Quartet/Night Trains/02 Signal.flac"],
  },
  env: {
    TONEARM_COVER_SOURCES: "false",
    TONEARM_CUEMIX_URL: cuemix.url,
    TONEARM_MUSICBRAINZ_URL: lidarr.url,
    TONEARM_RADIO_DIRECTORY_URL: radios.url ?? `http://127.0.0.1:${radios.port}`,
    TONEARM_UPDATE_API_URL: `${github.url}/repos/lejeanf/tonearm/releases`,
  },
  files,
});
const browser = await chromium.launch();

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

async function open(ctx, hash) {
  const page = await ctx.newPage();
  page.setDefaultTimeout(15_000);
  await page.goto(`${target.url}/#${hash}`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(800);
  return page;
}

const failed = [];

/** One screenshot on a fresh page, so one state never leaks into the next. */
async function shot(name, hash, prepare, ctx = phone) {
  let page;
  try {
    page = await open(ctx, hash);
    await prepare?.(page);
    await page.waitForTimeout(600);
    await page.screenshot({ path: join(OUT, `${name}.png`) });
    console.log("wrote", name);
  } catch (e) {
    failed.push(name);
    console.error("FAILED", name, e.message.split("\n").slice(0, 4).join(" | "));
  } finally {
    await page?.close();
  }
}

try {
  // Connect the fake Lidarr once, the way a user would.
  {
    const p = await open(phone, "/settings/requests");
    const field = p.getByLabel("Address");
    await field.fill(lidarr.url);
    await field.press("Enter");
    await p.getByRole("button", { name: "Add key" }).click();
    await p.getByLabel("Lidarr API key").fill("0123456789abcdef0123456789abcdef");
    await p.getByRole("button", { name: "Done" }).click();
    await p.waitForTimeout(2000);
    await p.close();
  }
  // Something playing, a little way in.
  {
    const p = await open(phone, "/radios");
    await p.locator(".np-open").click();
    const player = p.getByRole("dialog", { name: "Player" });
    await player.getByRole("button", { name: "Play", exact: true }).click();
    await p.waitForTimeout(4000);
    await player.getByRole("button", { name: "Pause", exact: true }).click();
    await p.close();
  }

  await shot("radios-favourites", "/radios");
  await shot("radios-discover", "/radios/discover");
  await shot("radios-add-sheet", "/radios/discover", (p) =>
    p.getByRole("button", { name: /^Add .* to favourites$/ }).first().click(),
  );
  await shot("music-artists", "/music/artists");
  await shot("music-album", "/music/artists", async (p) => {
    await p.locator("main").getByRole("link", { name: /The Example Band/ }).first().click();
    await p.locator("main").getByRole("link", { name: /First Light/ }).first().click();
    await p.locator("main").getByText("Paper Moon").waitFor();
  });
  await shot("music-playlists", "/music/playlists");
  await shot("music-requests", "/music/requests", (p) => p.getByText("Fresh Release").waitFor());
  await shot("request-albums", "/music/requests", async (p) => {
    await p.getByRole("searchbox").first().fill("example");
    await p.getByRole("region", { name: "Artists" }).getByRole("link").first().click();
    await p.getByRole("button", { name: "Studio albums" }).click();
  });
  await shot("queue", "/queue");
  await shot("player", "/radios", (p) => p.locator(".np-open").click());
  await shot("settings", "/settings");
  await shot("settings-updates", "/settings/updates", async (p) => {
    await p.getByRole("button", { name: /Check now/ }).click();
    await p.locator("li.ver .vn").first().waitFor();
  });
  await shot("cover-finder", "/music/covers", async (p) => {
    const row = p.getByRole("button", { name: "Search: Night Trains" });
    if (!(await row.isVisible())) {
      await p.getByRole("button", { name: /^Not looked for yet · / }).click();
    }
    await row.click();
  });
  await shot("automation-editor", "/settings/automations/1");
  await shot("tags-and-names", "/music/tags", (p) => p.getByText("Night Trains").first().waitFor());
  await shot("desktop-music", "/music/artists", undefined, desktop);
} finally {
  await browser.close();
  await target.stop();
  await lidarr.stop();
  await radios.stop?.();
  await github.stop();
  await cuemix.stop();
}
if (failed.length) {
  console.error("not captured:", failed.join(", "));
  process.exit(1);
}
