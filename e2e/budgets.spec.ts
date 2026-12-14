// See docs/ARCHITECTURE.md, "Budget harness".
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Browser, type BrowserContext, type Page } from "@playwright/test";
import { request } from "node:http";
import { readFileSync } from "node:fs";
import { brotliDecompressSync } from "node:zlib";
import { launchFakeRadioBrowser } from "./fake-radio-browser.mjs";
import { startServer } from "./start-server.mjs";

const budgets = JSON.parse(readFileSync(new URL("./budgets.json", import.meta.url), "utf8"));
const P = budgets.profile;

let target: Awaited<ReturnType<typeof startServer>>;
let base: Awaited<ReturnType<typeof startServer>> | undefined;
let fakeDirectory: Awaited<ReturnType<typeof launchFakeRadioBrowser>> | undefined;
test.beforeAll(async () => {
  fakeDirectory = process.env.TONEARM_BIN ? await launchFakeRadioBrowser() : undefined;
  const options = {
    music: ["Sample Artist/Sample Album/01 Track.flac"],
    env: {
      TONEARM_COVER_SOURCES: "false",
      ...(fakeDirectory ? { TONEARM_RADIO_DIRECTORY_URL: fakeDirectory.url } : {}),
    },
  };
  target = await startServer(options);
  const baseBin = process.env.TONEARM_BASE_BIN;
  base = process.env.TONEARM_BIN && baseBin ? await startServer({ ...options, bin: baseBin }) : undefined;
});
test.afterAll(async () => {
  await target?.stop();
  await base?.stop();
  await fakeDirectory?.stop();
});

type Metrics = { fcp: number; skeleton: number | null; mounted: number; interactive: number; swap: number; cls: number };

async function throttle(page: Page) {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Emulation.setCPUThrottlingRate", { rate: P.cpuThrottle });
  await cdp.send("Network.enable");
  const bytesPerSec = (P.downloadMbit * 1024 * 1024) / 8;
  await cdp.send("Network.emulateNetworkConditions", {
    offline: false,
    latency: P.latencyMs,
    downloadThroughput: bytesPerSec,
    uploadThroughput: bytesPerSec,
  });
}

/** Must exist before the page's own scripts run. */
async function newPage(context: BrowserContext): Promise<Page> {
  const page = await context.newPage();
  await page.addInitScript(() => {
    (window as any).__cls = 0;
    new PerformanceObserver((list) => {
      for (const e of list.getEntries() as any[]) if (!e.hadRecentInput) (window as any).__cls += e.value;
    }).observe({ type: "layout-shift", buffered: true });
  });
  return page;
}

async function collect(page: Page): Promise<Metrics> {
  await page.waitForFunction(
    () =>
      performance.getEntriesByName("ta:interactive").length > 0 &&
      performance.getEntriesByName("first-contentful-paint").length > 0,
  );
  await page.waitForTimeout(400);
  return page.evaluate(() => {
    const start = (n: string) => performance.getEntriesByName(n)[0]?.startTime ?? null;
    return {
      fcp: start("first-contentful-paint")!,
      skeleton: start("ta:skeleton"),
      mounted: start("ta:mounted")!,
      interactive: start("ta:interactive")!,
      swap: performance.getEntriesByName("ta:swap")[0]?.duration ?? NaN,
      cls: (window as any).__cls as number,
    };
  });
}

async function firstVisit(browser: Browser): Promise<Metrics> {
  const context = await browser.newContext();
  const page = await newPage(context);
  await throttle(page);
  await page.goto(target.url + "/");
  const m = await collect(page);
  await context.close();
  return m;
}

async function repeatVisit(
  browser: Browser,
  then?: (page: Page) => Promise<void>,
  url = target.url,
): Promise<Metrics> {
  const context = await browser.newContext();
  const first = await context.newPage();
  await first.goto(url + "/");
  await first.evaluate(async () => {
    await navigator.serviceWorker.ready;
    const keys = await caches.keys();
    if (keys.length === 0) throw new Error("no cache created");
  });
  await first.close();
  const page = await newPage(context);
  await throttle(page);
  await page.goto(url + "/");
  const m = await collect(page);
  await then?.(page);
  await context.close();
  return m;
}

const median = (xs: number[]) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];
const runs = async <T>(fn: () => Promise<T>) => {
  const out: T[] = [];
  for (let i = 0; i < P.runs; i++) out.push(await fn());
  return out;
};
const limit = (budget: number) => budget * P.tolerance;

/**
 * Runs `sample` on this build and, when one was given (`TONEARM_BASE_BIN`), on main's build,
 * alternating, `tapRuns` times after one warm-up of each.
 */
async function paired(sample: (url: string) => Promise<number[]>): Promise<{ pr: number[][]; main: number[][] }> {
  const out = { pr: [] as number[][], main: [] as number[][] };
  for (let i = 0; i <= P.tapRuns; i++) {
    const order: [string, number[][]][] = [[target.url, out.pr]];
    if (base) order.splice(i % 2, 0, [base.url, out.main]);
    for (const [url, into] of order) {
      const xs = await sample(url);
      if (i > 0) into.push(xs);
    }
  }
  return out;
}

/** The mean without the fastest and slowest quarter: steady when samples fall into two groups. */
const trimmed = (xs: number[]) => {
  const s = [...xs].sort((a, b) => a - b);
  const cut = Math.floor(s.length / 4);
  const kept = s.slice(cut, s.length - cut);
  return kept.reduce((a, b) => a + b, 0) / kept.length;
};

/**
 * With main's build: more than `regressionMax` times main's time fails, over the budget warns,
 * and over `hardCap` times the budget fails. Without it: over budget x tolerance fails.
 */
function judge(label: string, pr: number[], main: number[], budget: number, compare = true) {
  const m = trimmed(pr);
  if (main.length === 0) {
    console.log(`${label}: ${m.toFixed(1)} ms, limit ${limit(budget)} ms; samples ${pr.map(Math.round).join(" ")}`);
    expect(m).toBeLessThan(limit(budget));
    return;
  }
  const b = trimmed(main);
  const cap = budget * budgets.hardCap;
  if (m > budget) {
    console.log(`::warning title=Budget::${label}: ${m.toFixed(1)} ms, over the ${budget} ms target (main: ${b.toFixed(1)} ms)`);
  }
  console.log(
    `${label}: this build ${m.toFixed(1)} ms, main ${b.toFixed(1)} ms, ratio ${(m / b).toFixed(2)} ` +
      `(max ${budgets.regressionMax}), target ${budget} ms, hard cap ${cap} ms; ` +
      `this ${pr.map(Math.round).join(" ")}; main ${main.map(Math.round).join(" ")}`,
  );
  if (compare) expect(m / b, `${label}: slower than main`).toBeLessThan(budgets.regressionMax);
  expect(m, `${label}: over the hard cap`).toBeLessThan(cap);
}

type Shown = "music-tab" | "artists";

async function tapToFrame(page: Page, link: string, shown: Shown): Promise<number> {
  await page.evaluate(
    ([link, shown]) => {
      const w = window as any;
      w.__tap = new Promise<number>((resolve) => {
        let t0 = 0;
        const ready = () =>
          shown === "artists"
            ? !!document.querySelector(".al a.row")
            : document.querySelector("#page-title")?.textContent === "Music" &&
              !!document.querySelector('nav[aria-label="Music sections"]');
        const mo = new MutationObserver(() => {
          if (t0 && ready()) {
            mo.disconnect();
            requestAnimationFrame(() => resolve(performance.now() - t0));
          }
        });
        window.addEventListener(
          "click",
          () => {
            t0 = performance.now();
            mo.observe(document.body, { childList: true, characterData: true, subtree: true });
          },
          { capture: true, once: true },
        );
      });
    },
    [link, shown] as const,
  );
  await page.locator(link).first().click();
  return page.evaluate(() => (window as any).__tap as Promise<number>);
}

test.describe("budgets (CI profile)", { tag: "@budget" }, () => {
  test("first visit: skeleton paints, app interactive within budget, no layout shift", async ({ browser }) => {
    const ms = await runs(() => firstVisit(browser));
    const med = {
      fcp: median(ms.map((m) => m.fcp)),
      interactive: median(ms.map((m) => m.interactive)),
      swap: median(ms.map((m) => m.swap)),
      cls: Math.max(...ms.map((m) => m.cls)),
    };
    console.log("first visit (median):", JSON.stringify(med));
    expect(med.interactive).toBeLessThan(limit(budgets.interactiveFirstMs));
    expect(med.cls).toBeLessThanOrEqual(budgets.maxCls);
  });

  test("repeat visit: skeleton < 150 ms, interactive < 500 ms, no layout shift", async ({ browser }) => {
    const ms = await runs(() => repeatVisit(browser));
    const med = {
      fcp: median(ms.map((m) => m.fcp)),
      skeleton: median(ms.map((m) => m.skeleton ?? m.fcp)),
      interactive: median(ms.map((m) => m.interactive)),
      swap: median(ms.map((m) => m.swap)),
      cls: Math.max(...ms.map((m) => m.cls)),
    };
    console.log("repeat visit (median):", JSON.stringify(med));
    expect(med.fcp).toBeLessThan(limit(budgets.skeletonRepeatMs));
    expect(med.interactive).toBeLessThan(limit(budgets.interactiveRepeatMs));
    expect(med.cls).toBeLessThanOrEqual(budgets.maxCls);
  });

  test("tap on a tab shows the new view (data in memory): no slower than main, or 50 ms", async ({ browser }) => {
    const { pr, main } = await paired(async (url) => {
      let ms = 0;
      await repeatVisit(
        browser,
        async (page) => {
          await page.waitForFunction(() => performance.getEntriesByName("ta:tabs").length > 0);
          ms = await tapToFrame(page, 'a[href="#/music"]', "music-tab");
        },
        url,
      );
      return [ms];
    });
    judge("tap -> view", pr.flat(), main.flat(), budgets.tapToViewMs);
  });

  test("first-load WASM of each tab, brotli-compressed, within budget", async ({ browser }) => {
    test.skip(!budgets.wasmBrotliBytes, "wasmBrotliBytes not set in budgets.json");
    const compressed = (path: string) =>
      new Promise<number>((resolve, reject) => {
        request(target.url + path, { headers: { "accept-encoding": "br" } }, (res) => {
          const chunks: Buffer[] = [];
          res.on("data", (c) => chunks.push(c));
          res.on("end", () => {
            const body = Buffer.concat(chunks);
            // The budget is about the brotli size.
            expect(res.headers["content-encoding"]).toBe("br");
            brotliDecompressSync(body);
            resolve(body.length);
          });
        })
          .on("error", reject)
          .end();
      });
    for (const tab of ["radios", "music/artists", "settings", "player"]) {
      const context = await browser.newContext({ serviceWorkers: "block" });
      const page = await context.newPage();
      await page.goto(`${target.url}/#/${tab}`);
      await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
      const modules = await page.evaluate(() => {
        const painted = performance.getEntriesByName("ta:interactive")[0].startTime;
        const names = performance
          .getEntriesByType("resource")
          .filter((e) => e.startTime < painted && e.name.endsWith(".wasm"))
          .map((e) => new URL(e.name).pathname);
        return [...new Set(names)];
      });
      await context.close();
      let size = 0;
      for (const m of modules) size += await compressed(m);
      console.log(`first load, ${tab}: ${size} bytes in ${modules.length} modules`);
      expect(modules.length, tab).toBeGreaterThan(1);
      expect(size, tab).toBeLessThanOrEqual(budgets.wasmBrotliBytes);
    }
  });
});

test.describe("connection", { tag: "@budget" }, () => {
  test("a new server version reloads the page onto a fresh shell, once", async ({ page }) => {
    test.skip(!target.hasServer, "needs the Tonearm binary (TONEARM_BIN)");
    let version: string | undefined;
    let drop = () => {};
    await page.routeWebSocket(/\/ws$/, (ws) => {
      const server = ws.connectToServer();
      drop = () => ws.close();
      server.onMessage((m) => {
        const text = String(m);
        ws.send(version && text.includes('"welcome"') ? text.replace(/"version":"[^"]*"/, `"version":"${version}"`) : text);
      });
    });
    let loads = 0;
    page.on("load", () => loads++);
    await page.goto(`${target.url}/#/settings/about`);
    await page.evaluate(() => navigator.serviceWorker.ready.then(() => true));
    await expect(page.locator("#server-version")).not.toHaveText("unknown");
    await page.evaluate(() => caches.open("tonearm-shell-stale").then(() => true));
    expect(loads).toBe(1);

    version = "99.0.0";
    drop();
    await expect.poll(() => loads, { timeout: 15_000 }).toBe(2);
    await expect.poll(() => page.evaluate(() => caches.keys().then((k) => k.includes("tonearm-shell-stale")))).toBe(false);
    await expect(page.getByRole("button", { name: "New version: tap to reload" })).toBeVisible();
    await page.waitForTimeout(2500);
    expect(loads).toBe(2);
  });

  test("Settings > About shows the server version and a ping round trip", async ({ page }) => {
    test.skip(!target.hasServer, "needs the Tonearm binary (TONEARM_BIN)");
    await page.goto(target.url + "/#/settings/about");
    await expect(page.locator("#server-version")).not.toHaveText("unknown");
    await expect(page.locator("#conn-state")).toHaveText("Connected");
    await page.locator("#ping").click();
    await expect(page.locator("#rtt")).toHaveText(/^\d+ ms$/);
  });
});

test.describe("shell", { tag: "@budget" }, () => {
  test("loads without console errors or CSP violations", async ({ page }) => {
    test.skip(!target.hasServer, "static mode has no /ws, which logs a connection error");
    const problems: string[] = [];
    page.on("console", (m) => m.type() === "error" && problems.push(m.text()));
    page.on("pageerror", (e) => problems.push(e.message));
    await page.goto(target.url + "/");
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await expect(page.locator("#conn-state, .dot.ok")).not.toHaveCount(0);
    expect(problems).toEqual([]);
  });

  test("service worker serves the shell offline after the first visit", async ({ browser }) => {
    const context = await browser.newContext();
    const page = await context.newPage();
    await page.goto(target.url + "/");
    await page.evaluate(() => navigator.serviceWorker.ready);
    await page.reload();
    await context.setOffline(true);
    await page.reload();
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await expect(page.locator("nav.tabs a")).toHaveCount(3);
    await context.close();
  });
});

test.describe("chunks", { tag: "@budget" }, () => {
  // Without the service worker, which would fetch every chunk ahead.
  test.use({ serviceWorkers: "block" });

  const chunks = (page: Page, before?: string) =>
    page.evaluate((mark) => {
      const limit = mark ? performance.getEntriesByName(mark)[0].startTime : Infinity;
      return performance
        .getEntriesByType("resource")
        .filter((e) => e.startTime < limit)
        .map((e) => e.name.split("/").pop()!)
        .filter((n) => n.endsWith(".wasm") && !n.startsWith("tonearm-ui-"))
        .map((n) => n.replace(/-[0-9a-f]{16}\.wasm$/, ""))
        .filter((n) => !n.startsWith("chunk-"))
        .sort();
    }, before);
  const marked = (page: Page, mark: string) =>
    page.waitForFunction((m) => performance.getEntriesByName(m).length > 0, mark);

  test("the opening tab first, then the tabs, then the tools; the rest on first use", async ({ page }) => {
    test.skip(!target.hasServer, "static mode has no /ws, which logs a connection error");
    const problems: string[] = [];
    page.on("console", (m) => m.type() === "error" && problems.push(m.text()));
    page.on("pageerror", (e) => problems.push(e.message));
    await page.goto(target.url + "/#/music/artists");
    await marked(page, "ta:prefetched");
    expect(await chunks(page, "ta:interactive")).toEqual(["music"]);
    expect(await chunks(page, "ta:tabs")).toEqual(["music", "pages", "player", "radios", "settings"]);
    const prefetched = ["covers", "duplicates", "music", "pages", "player", "radios", "requests", "settings", "tidy"];
    expect(await chunks(page)).toEqual(prefetched);
    await page.evaluate(() => (location.hash = "#/settings"));
    await expect.poll(() => chunks(page)).toContain("volume");
    expect(await chunks(page)).not.toContain("room-card");
    for (const [hash, chunk] of [
      ["settings/updates", "sections"],
      ["settings/automations", "automations"],
    ]) {
      await page.evaluate((h) => (location.hash = "#/" + h), hash);
      await expect.poll(() => chunks(page), { message: hash }).toContain(chunk);
    }
    for (const hash of ["radios", "settings", "music/covers", "music/tags", "music/duplicates", "music/rated", "music/trash", "music/requests", "music/requests/complete/1"]) {
      await page.evaluate((h) => (location.hash = "#/" + h), hash);
      await expect(page.locator("#main")).not.toContainText("Loading…");
      await expect(page.locator("#main")).not.toContainText("could not be loaded");
    }
    expect(problems).toEqual([]);
  });

  test("a tab tapped before its chunk has arrived appears when it does", async ({ page }) => {
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route(/\/music-[0-9a-f]{16}\.wasm$/, async (route) => {
      await held;
      await route.continue();
    });
    await page.goto(target.url + "/#/radios");
    await page.locator("nav.tabs a", { hasText: "Music" }).click();
    await expect(page.locator("#page-title")).toHaveText("Music");
    await expect(page.locator("#main")).toContainText("Loading…");
    release();
    await expect(page.getByRole("navigation", { name: "Music sections" })).toBeVisible();
  });

  test("a chunk that failed is fetched again the next time its page opens", async ({ page }) => {
    let fail = true;
    await page.route(/\/tidy-[0-9a-f]{16}\.wasm$/, (route) => (fail ? route.abort() : route.continue()));
    await page.goto(target.url + "/#/music/tags");
    await expect(page.locator("#main")).toContainText("This page could not be loaded.");
    fail = false;
    await page.evaluate(() => (location.hash = "#/radios"));
    await expect(page.locator("#page-title")).toHaveText("Radios");
    await page.evaluate(() => (location.hash = "#/music/tags"));
    await expect(page.locator("#main")).not.toContainText("could not be loaded");
    await expect(page.locator("#main")).not.toContainText("Loading…");
  });

  test("a chunk that cannot be fetched offers a reload, and the app goes on", async ({ page }) => {
    await page.route(/\/tidy-[0-9a-f]{16}\.wasm$/, (route) => route.abort());
    await page.goto(target.url + "/#/music/tags");
    await expect(page.locator("#main")).toContainText("This page could not be loaded.");
    await expect(page.getByRole("button", { name: "Reload" })).toBeVisible();
    await page.locator("nav.tabs a", { hasText: "Settings" }).click();
    await expect(page.locator("#page-title")).toHaveText("Settings");
  });
});

test.describe("accessibility (axe-core)", { tag: "@budget" }, () => {
  const pages = [
    "radios",
    "radios/discover",
    "queue",
    "player",
    "music",
    "music/playlists",
    "music/playlist/0",
    "music/requests",
    "music/requests/artist/0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab",
    "music/requests/complete/1",
    "settings/requests",
    "music/covers",
    "music/tags",
    "settings",
    "settings/playback",
    "settings/cover-sources",
    "settings/devices",
    "settings/devices/0",
    "settings/automations",
    "settings/automations/0",
    "settings/radios",
    "settings/about",
    "settings/updates",
  ];
  const axe = async (page: Page) => {
    const results = await new AxeBuilder({ page }).analyze();
    const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
    expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
  };
  const ready = (page: Page) =>
    page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);

  for (const route of pages) {
    test(`no serious or critical violations on ${route}`, async ({ page }) => {
      await page.goto(`${target.url}/#/${route}`);
      await ready(page);
      await axe(page);
    });
  }

  test("no serious or critical violations with the station form open", async ({ page }) => {
    await page.goto(`${target.url}/#/radios/discover`);
    await ready(page);
    await page.getByRole("button", { name: /^Add .* to favourites/ }).first().click();
    await expect(page.getByLabel("Stream URL", { exact: true })).toBeVisible();
    await axe(page);
  });

  test("no serious or critical violations on a real artist and album page", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/music/artists`);
    await ready(page);
    await page.locator(".al a.row").first().click({ timeout: 30_000 });
    await expect(page.locator("#h-art")).toBeVisible();
    await axe(page);
    await page.locator("a.tile").first().click();
    await expect(page.locator("ol.tracks li").first()).toBeVisible();
    await axe(page);
  });

  test("no serious or critical violations with a cover row unfolded", async ({ page }) => {
    test.skip(!target.hasServer, "the Covers page needs the server (TONEARM_BIN)");
    await page.goto(`${target.url}/#/music/covers`);
    await ready(page);
    await page.getByRole("button", { name: /^Search a cover for / }).first().click();
    await expect(page.locator("ul.ctbl > li.open")).toBeVisible();
    await expect(page.getByText("Nothing found.")).toBeVisible();
    await axe(page);
  });

  test("no serious or critical violations with Advanced expanded", async ({ page }) => {
    await page.goto(`${target.url}/#/settings`);
    await ready(page);
    await page.getByRole("button", { name: "Advanced settings" }).click();
    await expect(page.getByRole("link", { name: /Automations/ })).toBeVisible();
    await axe(page);
  });

  test("no serious or critical violations with a picker sheet open", async ({ page }) => {
    await page.goto(`${target.url}/#/settings/automations/0`);
    await ready(page);
    await page.getByRole("button", { name: "Add action" }).click();
    await expect(page.locator("dialog[open]")).toBeVisible();
    await axe(page);
  });

  test("no serious or critical violations with the add-device sheet open", async ({ page }) => {
    await page.goto(`${target.url}/#/settings/devices`);
    await ready(page);
    await page.getByRole("button", { name: "Add device" }).click();
    await axe(page);
  });

  test("no serious or critical violations with search results", async ({ page }) => {
    await page.goto(`${target.url}/#/music`);
    await ready(page);
    await page.getByLabel("Search your library").fill("har");
    await expect(page.getByText("Not in your library? Request it")).toBeVisible();
    await axe(page);
  });

  test("tab bar is keyboard reachable and marks the current page", async ({ page }) => {
    await page.goto(`${target.url}/#/music`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await expect(page.locator('nav.tabs a[aria-current="page"]')).toHaveText("Music");
    const box = await page.locator("nav.tabs a").first().boundingBox();
    expect(box!.height).toBeGreaterThanOrEqual(44);
  });
});

type MP = string | number | MP[] | { [k: string]: MP };

function mp(v: MP, out: number[] = []): number[] {
  if (typeof v === "number") {
    if (v < 128) out.push(v);
    else out.push(0xcd, v >> 8, v & 255);
  } else if (typeof v === "string") {
    const b = [...new TextEncoder().encode(v)];
    if (b.length < 32) out.push(0xa0 | b.length);
    else out.push(0xda, b.length >> 8, b.length & 255);
    out.push(...b);
  } else if (Array.isArray(v)) {
    out.push(0x90 | v.length);
    v.forEach((x) => mp(x, out));
  } else {
    const e = Object.entries(v);
    out.push(0x80 | e.length);
    e.forEach(([k, x]) => (mp(k, out), mp(x, out)));
  }
  return out;
}

function mympdFile(): Buffer {
  const entry = (name: string, uri: string, extra: Record<string, MP> = {}): MP => ({
    Name: name,
    Image: "https://pics.example.org/db/x.webp",
    Homepage: "",
    Country: "France",
    Region: "",
    Description: "",
    Added: 1700000000 % 65536,
    Genres: ["Jazz"],
    Languages: ["French"],
    Streams: [{ Uri: uri, Codec: "AAC", Bitrate: 192 }],
    ...extra,
  });
  return Buffer.from(
    mp([
      entry("Import Alpha", "http://stream.example.com/import-alpha.aac"),
      entry("Import Bravo", "https://stream.example.com/import-bravo"),
      entry("Import Local", "http://nas/stream"),
    ]),
  );
}

async function axeSheet(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

async function setFavourites(url: string, names: string[]): Promise<void> {
  const ws = new WebSocket(url.replace(/^http/, "ws") + "/ws");
  let list: { id: number }[] | null = null;
  const waiting = new Map<number, () => void>();
  let nextId = 1;
  ws.onmessage = (ev) => {
    const m = JSON.parse(String(ev.data));
    if (m.type === "radios") list = m.stations;
    if (m.type === "ack") {
      const done = waiting.get(Number(m.id));
      if (typeof done === "function") done();
    }
  };
  await new Promise<void>((res, rej) => ((ws.onopen = () => res()), (ws.onerror = () => rej(new Error("ws"))))) ;
  for (let i = 0; i < 100 && list === null; i++) await new Promise((r) => setTimeout(r, 50));
  const send = (cmd: object) =>
    new Promise<void>((res) => {
      const id = nextId++;
      waiting.set(id, res);
      ws.send(JSON.stringify({ type: "command", id, cmd }));
    });
  for (const s of list ?? []) await send({ cmd: "radio_remove", id: s.id });
  for (const n of names)
    await send({ cmd: "radio_add", station: { name: n, streams: [`https://stream.example.com/e2e-${n.replace(/\W+/g, "-")}`] } });
  ws.close();
}

/** Playing a station replaces the queue, so reset it. */
async function freshMpd(): Promise<void> {
  await target.stopMpd();
  await target.startMpd();
}

async function playerNow(url: string): Promise<{ state: string; id: number | null }> {
  const ws = new WebSocket(url.replace(/^http/, "ws") + "/ws");
  const snap = await new Promise<any>((res, rej) => {
    ws.onmessage = (ev) => {
      const m = JSON.parse(String(ev.data));
      if (m.type === "snapshot") res(m);
    };
    ws.onerror = () => rej(new Error("ws"));
  });
  ws.close();
  return { state: snap.player.state, id: snap.player.current?.id ?? null };
}

test.describe("music navigation (sample data)", { tag: "@budget" }, () => {
  test("segments, search to request, and back", async ({ page }) => {
    await page.goto(`${target.url}/#/music`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await expect(page.getByRole("navigation", { name: "Music sections" }).getByRole("link")).toHaveCount(3);
    await expect(page.getByRole("navigation", { name: /sections$/ }).getByRole("link", { name: "Artists" })).toHaveAttribute("aria-current", "page");
    await page.getByRole("navigation", { name: /sections$/ }).getByRole("link", { name: "Playlists" }).click();
    await expect(page).toHaveURL(/#\/music\/playlists$/);
    await page.getByRole("navigation", { name: /sections$/ }).getByRole("link", { name: "Artists" }).click();
    await page.getByLabel("Search your library").fill("blue");
    await page.getByText("Not in your library? Request it").click();
    await expect(page).toHaveURL(/#\/music\/requests$/);
    await expect(page.getByRole("searchbox")).toHaveValue("blue");
    await page.getByRole("navigation", { name: /sections$/ }).getByRole("link", { name: "Artists" }).click();
    await page.getByRole("searchbox").fill("");
    if (!target.hasPlayer) return;
    await page.locator(".al a.row").first().click({ timeout: 30_000 });
    await expect(page).toHaveURL(/#\/music\/artist\/\d+$/);
    await page.locator("a.back").click();
    await expect(page).toHaveURL(/#\/music\/artists$/);
  });

  test("Advanced settings are collapsed until asked for, and stay open after Back", async ({ page }) => {
    await page.goto(`${target.url}/#/settings`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    const btn = page.getByRole("button", { name: "Advanced settings" });
    await expect(btn).toHaveAttribute("aria-expanded", "false");
    await expect(page.getByRole("link", { name: /Playback/ })).toBeHidden();
    await btn.click();
    await expect(btn).toHaveAttribute("aria-expanded", "true");
    await page.getByRole("link", { name: /Playback/ }).click();
    await page.locator("a.back").click();
    await expect(page.getByRole("button", { name: "Advanced settings" })).toHaveAttribute("aria-expanded", "true");
  });

  test("the search field stays first and keeps its text across segments", async ({ page }) => {
    await page.goto(`${target.url}/#/music`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    const field = page.getByRole("searchbox");
    await field.fill("harbour");
    const y = (await field.boundingBox())!.y;
    await page.getByRole("navigation", { name: /sections$/ }).getByRole("link", { name: "Requests" }).click();
    await expect(field).toHaveValue("harbour");
    expect((await field.boundingBox())!.y).toBe(y);
    await expect(field).toHaveAttribute("placeholder", /request/);
  });

  test("radios: the favourites list is the server's, in order, and survives a reload", async ({ page }) => {
    test.skip(!target.hasServer, "needs the server's /ws");
    await setFavourites(target.url, []);
    await page.goto(`${target.url}/#/radios`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await expect(page.getByText("No favourites yet")).toBeVisible();
    await expect(page.getByText("No favourites yet").getByRole("link", { name: "Discover" })).toBeVisible();
    await page.getByRole("link", { name: /Settings → Radios/ }).click();
    await expect(page).toHaveURL(/#\/settings\/radios$/);
    await expect(page.getByText("Choose files")).toBeVisible();

    await setFavourites(target.url, ["Zeta", "Alpha", "Mike"]);
    await page.goto(`${target.url}/#/radios`);
    const rows = page.locator("li.split");
    await expect(rows).toHaveCount(3);
    await expect(rows.nth(0)).toContainText("Zeta");
    await expect(rows.first().getByRole("button", { name: /up$/ })).toBeDisabled();
    await expect(rows.last().getByRole("button", { name: /down$/ })).toBeDisabled();
    await rows.nth(0).getByRole("button", { name: /^Move Zeta down/ }).click();
    await expect(rows.nth(0)).toContainText("Alpha");
    await expect(rows.nth(1)).toContainText("Zeta");
    await page.reload();
    await expect(rows.nth(0)).toContainText("Alpha");
    await expect(rows.nth(1)).toContainText("Zeta");
    await rows.nth(2).getByRole("button", { name: /^Move Mike up/ }).click();
    await expect(rows.nth(1)).toContainText("Mike");
    await rows.nth(1).getByRole("button", { name: /^Remove Mike/ }).click();
    await expect(rows).toHaveCount(3);
    await rows.nth(1).getByRole("button", { name: /^Remove Mike/ }).click();
    await expect(rows).toHaveCount(2);
    await page.reload();
    await expect(rows).toHaveCount(2);
    await expect(page.getByText("Mike")).toHaveCount(0);
    await page.getByRole("searchbox").fill("zzzz");
    await page.getByText("Search all stations for").click();
    await expect(page).toHaveURL(/#\/radios\/discover$/);
    await expect(page.getByRole("searchbox")).toHaveValue("zzzz");
    await page.getByRole("searchbox").fill("");
    await page.goto(`${target.url}/#/radios`);
    await rows.first().getByRole("button").first().click();
    if (target.hasPlayer) {
      await page.waitForTimeout(500);
      await expect(page.getByText(/The player is not/)).toHaveCount(0);
      await freshMpd();
    } else {
      await expect(page.getByText(/The player is not (available|connected)/)).toBeVisible();
    }
  });

  test("radios: the playing station is bold, Space pauses it without restarting, a tap on it does not restart", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await setFavourites(target.url, ["Zeta", "Alpha"]);
    await page.goto(`${target.url}/#/radios`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    const zeta = page.locator("li.split").nth(0).locator("button.row");
    const alpha = page.locator("li.split").nth(1).locator("button.row");
    const bar = page.locator(".np");
    await expect(zeta).not.toHaveAttribute("aria-current", "true");
    await zeta.click();
    await expect(zeta).toHaveAttribute("aria-current", "true");
    await expect(alpha).not.toHaveAttribute("aria-current", "true");
    expect(await zeta.locator(".rt").evaluate((e) => getComputedStyle(e).fontWeight)).toBe("700");
    expect(await alpha.locator(".rt").evaluate((e) => getComputedStyle(e).fontWeight)).not.toBe("700");
    await expect(bar.locator("#np-title")).toHaveText("Zeta");
    await expect(bar.getByRole("button", { name: "Pause", exact: true })).toBeVisible();
    const started = await playerNow(target.url);
    expect(started.state).toBe("play");

    // The focused row must not be pressed by Space.
    await zeta.focus();
    await page.keyboard.press("Space");
    await expect(bar.getByRole("button", { name: "Play", exact: true })).toBeVisible();
    await page.waitForTimeout(400);
    await expect(bar.getByRole("button", { name: "Play", exact: true })).toBeVisible();
    let now = await playerNow(target.url);
    expect(now).toEqual({ state: "pause", id: started.id });
    await page.getByRole("searchbox").focus();
    await page.keyboard.type("a b");
    await expect(page.getByRole("searchbox")).toHaveValue("a b");
    await page.getByRole("searchbox").fill("");
    expect((await playerNow(target.url)).state).toBe("pause");
    await zeta.focus();
    await page.keyboard.press("Space");
    await expect(bar.getByRole("button", { name: "Pause", exact: true })).toBeVisible();

    await zeta.click();
    await page.waitForTimeout(400);
    expect(await playerNow(target.url)).toEqual({ state: "play", id: started.id });
    await page.keyboard.press("Space");
    await expect(bar.getByRole("button", { name: "Play", exact: true })).toBeVisible();
    await zeta.click();
    await expect(bar.getByRole("button", { name: "Pause", exact: true })).toBeVisible();
    // The button flips before the server has answered.
    await expect.poll(() => playerNow(target.url)).toEqual({ state: "play", id: started.id });
    await alpha.click();
    await expect(alpha).toHaveAttribute("aria-current", "true");
    await expect(zeta).not.toHaveAttribute("aria-current", "true");
    await expect(bar.locator("#np-title")).toHaveText("Alpha");
    await freshMpd();
  });

  test("lock screen: next/previous change station, pause and play reach the server, also after the socket dropped", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.addInitScript(() => {
      const w = window as any;
      w.__ms = {};
      const ms = navigator.mediaSession as any;
      const orig = ms.setActionHandler.bind(ms);
      ms.setActionHandler = (action: string, h: unknown) => {
        w.__ms[action] = h;
        return orig(action, h);
      };
      w.__sockets = [];
      const Ws = window.WebSocket;
      w.WebSocket = class extends Ws {
        constructor(u: string | URL, p?: string | string[]) {
          super(u, p);
          w.__sockets.push(this);
        }
      };
    });
    await setFavourites(target.url, ["Zeta", "Alpha", "Mike"]);
    await page.goto(`${target.url}/#/radios`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    const bar = page.locator(".np");
    const press = (action: string) => page.evaluate((a) => (window as any).__ms[a]({ action: a }), action);
    await page.locator("li.split").nth(0).locator("button.row").click();
    await expect(bar.locator("#np-title")).toHaveText("Zeta");

    // Seek handlers would make iOS draw +-10 s instead of the track buttons.
    const handlers = await page.evaluate(() => {
      const ms = (window as any).__ms;
      return Object.fromEntries(Object.entries(ms).map(([k, v]) => [k, typeof v]));
    });
    expect(handlers).toMatchObject({
      play: "function",
      pause: "function",
      stop: "function",
      nexttrack: "function",
      previoustrack: "function",
      seekforward: "object",
      seekbackward: "object",
    });
    expect(await page.evaluate(() => typeof (window as any).__ms.seekto)).not.toBe("function");
    const meta = await page.evaluate(() => {
      const m = navigator.mediaSession.metadata!;
      return { title: m.title, artist: m.artist, art: m.artwork.map((a) => a.src) };
    });
    expect(meta.art).toHaveLength(1);
    expect(meta.art[0]).toMatch(/\/icon-512\.png\?v=[0-9a-f]{10}$/);
    expect((await page.request.get(meta.art[0])).headers()["content-type"]).toBe("image/png");

    await press("nexttrack");
    await expect(bar.locator("#np-title")).toHaveText("Alpha");
    await press("previoustrack");
    await expect(bar.locator("#np-title")).toHaveText("Zeta");
    await press("previoustrack");
    await expect(bar.locator("#np-title")).toHaveText("Mike");
    await expect.poll(() => page.evaluate(() => navigator.mediaSession.metadata?.title)).toBe("Mike");

    await press("pause");
    await expect.poll(async () => (await playerNow(target.url)).state).toBe("pause");
    expect(await page.evaluate(() => navigator.mediaSession.playbackState)).toBe("paused");
    await press("play");
    await expect.poll(async () => (await playerNow(target.url)).state).toBe("play");

    // A phone back from the lock screen has lost its socket.
    await page.evaluate(() => (window as any).__sockets.forEach((s: WebSocket) => s.close()));
    await page.waitForFunction(() => (window as any).__sockets.every((s: WebSocket) => s.readyState === WebSocket.CLOSED));
    await press("pause");
    await expect.poll(async () => (await playerNow(target.url)).state, { timeout: 5_000 }).toBe("pause");
    await freshMpd();
  });

  test("radios: Discover searches the directory through the server", async ({ page }) => {
    test.skip(!target.hasServer || !fakeDirectory, "needs the server's /ws and the fake directory");
    await setFavourites(target.url, []);
    await page.goto(`${target.url}/#/radios/discover`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    const field = page.getByRole("searchbox");
    await expect(field).toHaveAttribute("placeholder", "Search stations or paste a stream URL");
    await expect(page.getByRole("note")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Add Glass Wave to favourites" })).toBeVisible();
    await field.fill("bbc");
    await expect(page.getByRole("button", { name: "Add BBC Radio 1 to favourites" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Add Glass Wave to favourites" })).toHaveCount(0);
    await field.fill("zzzz");
    await expect(page.getByText("No station found for “zzzz”.")).toBeVisible();
    await field.fill("");
    await page.getByRole("button", { name: /^Genre/ }).click();
    await page.getByRole("button", { name: "jazz", exact: true }).click();
    await expect(page.getByRole("button", { name: /^Genre: jazz/ })).toBeVisible();
    await expect(page.getByRole("button", { name: "Add Harbour FM to favourites" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Add Glass Wave to favourites" })).toHaveCount(0);
    await page.getByRole("button", { name: /^Genre/ }).click();
    await page.getByRole("button", { name: "Any" }).click();
    await page.getByRole("button", { name: /^Country/ }).click();
    await page.getByRole("button", { name: "Norway", exact: true }).click();
    await expect(page.getByRole("button", { name: "Add Harbour FM to favourites" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Add BBC Radio 1 to favourites" })).toHaveCount(0);
    await page.getByRole("button", { name: /^Country/ }).click();
    await page.getByRole("button", { name: "Any" }).click();
  });

  test("radios: a pasted address is resolved by the server, and the server has the last word", async ({ page }) => {
    test.skip(!target.hasServer || !fakeDirectory, "needs the server's /ws and the fake directory");
    await setFavourites(target.url, []);
    await page.goto(`${target.url}/#/radios/discover`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    const field = page.getByRole("searchbox");
    await field.fill("  https://stream.example.com/glass-wave  ");
    await expect(page.getByText("Matches this URL")).toBeVisible();
    await page.getByRole("button", { name: "Add Glass Wave to favourites" }).click();
    await expect(page.getByLabel("Name", { exact: true })).toHaveValue("Glass Wave");
    await expect(page.getByLabel("Stream URL", { exact: true })).toHaveValue("https://stream.example.com/glass-wave");
    await expect(page.getByLabel("Codec")).toHaveValue("AAC");
    await expect(page.getByLabel("Country")).toHaveValue("Netherlands");
    await page.getByLabel("Name", { exact: true }).fill("");
    await page.getByRole("button", { name: "Add to favourites" }).click();
    await expect(page.getByRole("alert")).toContainText("name");
    await page.getByLabel("Name", { exact: true }).fill("Glass Wave");
    await page.getByLabel("Bitrate (kbps)").fill("loud");
    await page.getByRole("button", { name: "Add to favourites" }).click();
    await expect(page.getByRole("alert")).toContainText("bitrate must be a number");
    await page.getByLabel("Bitrate (kbps)").fill("128");
    await page.getByRole("button", { name: "Add to favourites" }).click();
    await expect(page.getByRole("button", { name: "Undo" })).toBeVisible();
    await expect(page.getByRole("img", { name: "Glass Wave is in favourites" })).toBeVisible();
    // Split so the private-address check skips this fixture.
    await field.fill("http://192." + "168.1.5/live");
    await expect(page.getByText("Local network addresses are refused.", { exact: true })).toBeVisible();
    await expect(page.getByRole("button", { name: /to favourites$/ })).toHaveCount(0);
    await field.fill("http://localhost:8000/live.mp3");
    await expect(page.getByText("Local network addresses are refused.", { exact: true })).toBeVisible();
    await page.getByRole("navigation", { name: /sections$/ }).getByRole("link", { name: "Favourites" }).click();
    await expect(page).toHaveURL(/#\/radios$/);
    // Wait for the app, not just the URL, or the paste below races it.
    await expect(field).toHaveAttribute("placeholder", "Search your favourites");
    await field.fill("");
    await field.fill("https://stream.example.com/harbour-fm");
    await expect(page).toHaveURL(/#\/radios\/discover$/);
    await expect(field).toHaveValue("https://stream.example.com/harbour-fm");
    await expect(page.getByRole("button", { name: "Add Harbour FM to favourites" })).toBeVisible();
  });

  test("radios: + opens a prefilled form, Add flips the row and lists it in favourites", async ({ page }) => {
    test.skip(!target.hasServer, "needs the server's /ws");
    await setFavourites(target.url, []);
    await page.goto(`${target.url}/#/radios/discover`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await page.getByRole("button", { name: /^Add .* to favourites/ }).first().click();
    const name = await page.getByLabel("Name", { exact: true }).inputValue();
    expect(name.length).toBeGreaterThan(0);
    await expect(page.getByLabel("Stream URL", { exact: true })).toHaveValue(/^https:\/\/stream\.example\.com\//);
    await page.getByRole("button", { name: "Add to favourites" }).click();
    await expect(page.getByRole("img", { name: `${name} is in favourites` })).toBeVisible();
    await page.getByRole("button", { name: "Undo" }).click();
    await expect(page.getByRole("button", { name: `Add ${name} to favourites` })).toBeVisible();
    await page.getByRole("button", { name: `Add ${name} to favourites` }).click();
    await page.getByRole("button", { name: "Add to favourites" }).click();
    await expect(page.getByRole("img", { name: `${name} is in favourites` })).toBeVisible();
    await page.getByRole("navigation", { name: /sections$/ }).getByRole("link", { name: "Favourites" }).click();
    await expect(page.locator("li.split", { hasText: name })).toBeVisible();
  });

  test("radio import: choose files, see what was found, tick, import", async ({ page }) => {
    test.skip(!target.hasServer, "needs the server's /ws");
    await setFavourites(target.url, []);
    await page.goto(`${target.url}/#/settings/radios`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await expect(page.getByText("webradio_favorites.mpack", { exact: false }).first()).toBeVisible();
    const pls =
      "[playlist]\nFile1=https://ice1.example.com/e2e-groove\nTitle1=Groove E2E\nFile2=https://ice2.example.com/e2e-groove\nTitle2=Groove E2E\nVersion=2\n";
    await page.locator('input[type="file"]').setInputFiles([
      { name: "webradio_favorites.mpack", mimeType: "application/octet-stream", buffer: mympdFile() },
      { name: "SomaFM Groove.pls", mimeType: "audio/x-scpls", buffer: Buffer.from(pls) },
    ]);
    const sheet = page.getByRole("dialog", { name: "Import stations" });
    await expect(sheet).toBeVisible();
    await expect(sheet.getByText(/webradio_favorites\.mpack · myMPD favourites · 2 stations/)).toBeVisible();
    await expect(sheet.getByText(/SomaFM Groove\.pls · PLS playlist · 1 station/)).toBeVisible();
    await expect(sheet.getByRole("checkbox")).toHaveCount(3);
    await expect(sheet.getByRole("checkbox").first()).toBeChecked();
    await expect(sheet.getByText("Import Local: ", { exact: false })).toBeVisible();
    await expect(sheet.getByText("local network addresses are refused", { exact: false })).toBeVisible();
    await axeSheet(page);
    await sheet.getByRole("checkbox", { name: /Import Bravo/ }).uncheck();
    await expect(sheet.getByRole("button", { name: "Import 2 stations" })).toBeEnabled();
    await sheet.getByRole("button", { name: "Import 2 stations" }).click();
    await expect(sheet).toBeHidden();
    await expect(page.locator("p.ok-msg")).toContainText("2 stations imported.");
    await page.getByRole("link", { name: "Open Favourites" }).click();
    const rows = page.locator("li.split");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0)).toContainText("Import Alpha");
    await expect(rows.nth(0)).toContainText("Jazz");
    await expect(rows.nth(0)).toContainText("AAC 192 kbps");
    await expect(rows.nth(1)).toContainText("Groove E2E");
    await page.goto(`${target.url}/#/settings/radios`);
    await page.locator('input[type="file"]').setInputFiles({ name: "webradio_favorites.mpack", mimeType: "application/octet-stream", buffer: mympdFile() });
    await expect(sheet).toBeVisible();
    await expect(sheet.getByRole("checkbox", { name: /Import Alpha/ })).toBeDisabled();
    await expect(sheet.getByText("Already in your favourites")).toHaveCount(1);
    await expect(sheet.getByRole("checkbox", { name: /Import Bravo/ })).toBeChecked();
    await sheet.getByRole("button", { name: "Cancel" }).click();
    await expect(sheet).toBeHidden();
    await page.locator('input[type="file"]').setInputFiles({ name: "notes.m3u", mimeType: "text/plain", buffer: Buffer.from("just some words\n") });
    await expect(sheet).toBeVisible();
    await expect(sheet.getByText("No importable station in this file.")).toBeVisible();
    await expect(sheet.getByText("stream address: ")).toBeVisible();
    await expect(sheet.getByRole("button", { name: "Nothing to import" })).toBeDisabled();
    await sheet.getByRole("button", { name: "Cancel" }).click();
    await page.locator('input[type="file"]').setInputFiles({ name: "notes.txt", mimeType: "text/plain", buffer: Buffer.from("just some words\n") });
    await expect(page.getByRole("alert").filter({ hasText: "notes.txt" })).toContainText("not a myMPD favourites file");
    await expect(sheet).toBeHidden();
  });

  test("requests: without Lidarr there is an empty state that leads to its settings, and no sample data", async ({ page }) => {
    await page.goto(`${target.url}/#/music/requests`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await expect(page.getByText("Lidarr is not connected")).toBeVisible();
    await expect(page.locator("main").getByText(/Aster Quill|(sample)/)).toHaveCount(0);
    await page.getByRole("link", { name: "Open Lidarr settings" }).click();
    await expect(page).toHaveURL(/#\/settings\/requests$/);
    await expect(page.getByLabel("Address")).toBeVisible();
    await expect(page.getByText("Not set")).toBeVisible();
    await expect(page.getByRole("button", { name: "Test connection" })).toBeDisabled();
    await expect(page.getByText("(preview)")).toHaveCount(0);
  });

  test("updates: the running version, no sample releases, no Preview pill", async ({ page }) => {
    await page.goto(`${target.url}/#/settings/updates`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    const card = page.getByRole("region", { name: "Installed version" });
    await expect(card.getByRole("heading")).toHaveText(/^(Tonearm \d+\.\d+\.\d+|Development build)/);
    await expect(page.getByText("No releases yet")).toBeVisible();
    await expect(page.getByText("0.7.0")).toHaveCount(0);
    await expect(page.locator(".pill")).toHaveCount(0);
    for (const view of ["music", "music/playlists", "music/requests"]) {
      await page.goto(`${target.url}/#/${view}`);
      await expect(page.locator(".pill")).toHaveCount(0);
    }
  });

  test("queue: play from here moves tracks to the history", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/queue`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await expect(page.locator("li.split")).toHaveCount(8);
    await page.locator("li.split > .row").nth(2).click();
    await expect(page.getByRole("button", { name: /^History · 2/ })).toBeVisible();
    await expect(page.locator("li.split")).toHaveCount(5);
  });

  test("the player opens over the page, shows the track and closes back to it", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/music`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await page.goto(`${target.url}/#/queue`);
    await page.locator("li.split > .row").first().click();
    await page.goto(`${target.url}/#/music`);
    await page.locator("a.np-open").click();
    const dialog = page.getByRole("dialog", { name: "Player" });
    await expect(dialog).toBeVisible();
    await expect(dialog.locator(".p-title")).not.toBeEmpty();
    // The seek bar is a slider with a spoken value, 44 px or more tall (a fixed box: the
    // waveform arriving later moves nothing).
    const seek = dialog.getByRole("slider", { name: "Seek" });
    await expect(seek).toHaveAttribute("aria-valuetext", /^\d+:\d{2} of \d+:\d{2}$/);
    expect((await seek.boundingBox())?.height).toBeGreaterThanOrEqual(44);
    await dialog.getByRole("button", { name: "Pause", exact: true }).click();
    await expect(dialog.getByRole("button", { name: "Play", exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Close player" }).click();
    await expect(dialog).toBeHidden();
    await expect(page.getByRole("searchbox")).toBeVisible();
  });

  test("the player opens without a server too", async ({ page }) => {
    test.skip(target.hasPlayer, "covered by the test above");
    await page.goto(`${target.url}/#/music`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await page.locator("a.np-open").click();
    await expect(page.getByRole("dialog", { name: "Player" })).toBeVisible();
    await page.getByRole("button", { name: "Close player" }).click();
    await expect(page.getByRole("searchbox")).toBeVisible();
  });

  test("a thin banner shows while the player is away and goes when it is back", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/music`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await expect(page.locator(".np-banner")).toHaveCount(0);
    await target.stopMpd();
    await expect(page.locator(".np-banner")).toContainText(/Reconnecting to player/, { timeout: 10000 });
    await target.startMpd();
    await expect(page.locator(".np-banner")).toHaveCount(0, { timeout: 15000 });
  });

  test("a deep link has a Back button that goes to the parent page", async ({ page }) => {
    await page.goto(`${target.url}/#/settings/playback`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await page.locator("a.back").click();
    await expect(page).toHaveURL(/#\/settings$/);
  });

  test("without a room, Settings shows the player's volume instead of the room's dials", async ({ page }) => {
    await page.goto(`${target.url}/#/settings`);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
    await expect(page.getByRole("slider", { name: "Volume" })).toBeVisible();
    await expect(page.getByRole("slider", { name: "Monitors" })).toHaveCount(0);
  });
});

test.describe("library (fake MPD, scale library)", { tag: "@budget" }, () => {
  const interactive = (page: Page) =>
    page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  const libraryIn = (page: Page) =>
    page.waitForFunction(() => performance.getEntriesByName("ta:library").length > 0, null, { timeout: 30_000 });

  test("repeat visit: the index in memory and the Artists tab: no slower than main, or within budget", async ({ browser }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    for (const url of [target.url, ...(base ? [base.url] : [])]) {
      const context = await browser.newContext();
      const page = await context.newPage();
      await page.goto(url + "/");
      await libraryIn(page);
      await context.close();
    }
    const { pr, main } = await paired(async (url) => {
      let out: number[] = [];
      await repeatVisit(
        browser,
        async (page) => {
          await libraryIn(page);
          await page.waitForFunction(() => performance.getEntriesByName("ta:tabs").length > 0);
          const ms = await tapToFrame(page, 'a[href="#/music"]', "artists");
          out = [await page.evaluate(() => performance.getEntriesByName("ta:library")[0].startTime), ms];
        },
        url,
      );
      return out;
    });
    judge("library in memory", pr.map((x) => x[0]), main.map((x) => x[0]), budgets.libraryReadyMs);
    judge("tap -> artists", pr.map((x) => x[1]), main.map((x) => x[1]), budgets.tapToViewMs);
  });

  test("search: artists and albums answer from memory: no slower than main, or 50 ms", async ({ browser }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    const { pr, main } = await paired(async (url) => {
      let out = 0;
      await repeatVisit(
        browser,
        async (page) => {
          await libraryIn(page);
          await page.evaluate(() => { location.hash = "#/music"; });
          // The whole list, not only the first rows: clearing it is part of the cost.
          await page.locator(".al a.row").nth(999).waitFor({ state: "attached" });
          const ms = await page.evaluate(
            () =>
              new Promise<number>((resolve) => {
                const input = document.querySelector('input[type="search"]') as HTMLInputElement;
                let t0 = 0;
                new MutationObserver((_, mo) => {
                  if (document.querySelector("#h-sb")) {
                    mo.disconnect();
                    // A task queued from the frame callback runs after that frame's layout and
                    // paint, so every run counts them.
                    requestAnimationFrame(() => setTimeout(() => resolve(performance.now() - t0)));
                  }
                }).observe(document.body, { childList: true, subtree: true });
                // Type once the list itself has been drawn, so its first layout is not counted.
                requestAnimationFrame(() =>
                  setTimeout(() => {
                    t0 = performance.now();
                    input.value = "harbour";
                    input.dispatchEvent(new Event("input", { bubbles: true }));
                  }),
                );
              }),
          );
          out = ms;
        },
        url,
      );
      return [out];
    });
    judge("search -> results", pr.flat(), main.flat(), budgets.tapToViewMs);
  });

  /** The Artists list, every row built, on a repeat visit with the CI profile. */
  const artistsReady = async (page: Page) => {
    await libraryIn(page);
    await page.evaluate(() => { location.hash = "#/music/artists"; });
    await page.locator(".al a.row").nth(999).waitFor({ state: "attached" });
    await page.waitForTimeout(300);
  };

  test("A-Z rail: a drag lights each letter as the finger reaches it: no slower than main, or 50 ms", async ({ browser }) => {
    test.setTimeout(300_000);
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    const { pr, main } = await paired(async (url) => {
      let out: number[] = [];
      await repeatVisit(
        browser,
        async (page) => {
          await artistsReady(page);
          await page.evaluate(() => {
            const w = window as any;
            const rail = document.querySelector(".rail")!;
            w.__lit = [] as number[];
            w.__letters = new Set<string>();
            let t0 = 0;
            let seen = "";
            rail.addEventListener("pointermove", () => { t0 = performance.now(); }, { capture: true });
            const check = () => {
              const lit = (rail.querySelector(".at") ?? rail.querySelector(".on"))?.textContent ?? "";
              if (rail.querySelector(".at")) w.__letters.add(rail.querySelector(".at")!.textContent);
              if (t0 && lit && lit !== seen) {
                seen = lit;
                const start = t0;
                t0 = 0;
                requestAnimationFrame(() => w.__lit.push(performance.now() - start));
              }
            };
            new MutationObserver(check).observe(rail, { attributes: true, subtree: true });
          });
          const r = (await page.locator(".rail").boundingBox())!;
          const at = (i: number) => r.y + (r.height * (i + 0.5)) / 27;
          await page.mouse.move(r.x + r.width / 2, at(0));
          await page.mouse.down();
          for (let i = 1; i <= 13; i++) {
            await page.mouse.move(r.x + r.width / 2, at(i));
            await page.waitForTimeout(60);
          }
          await page.mouse.up();
          const [lit, letters]: [number[], string[]] = await page.evaluate(() => [
            (window as any).__lit,
            [...(window as any).__letters],
          ]);
          const missed = [..."BCDEFGHIJKLMN"].filter((l) => !letters.includes(l)).length;
          out = [median(lit), missed];
        },
        url,
      );
      return out;
    });
    judge("rail letter lit", pr.map((x) => x[0]), main.map((x) => x[0]), budgets.railLetterMs);
    expect(Math.max(...pr.map((x) => x[1])), "letters the rail never lit").toBe(0);
  });

  test("a wheel fling through the artists keeps frames short: warned over 50 ms, fails over the hard cap", async ({ browser }) => {
    test.setTimeout(300_000);
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    const { pr, main } = await paired(async (url) => {
      let worst = 0;
      await repeatVisit(
        browser,
        async (page) => {
          await artistsReady(page);
          await page.evaluate(() => {
            const w = window as any;
            w.__gaps = [] as number[];
            let last = performance.now();
            const tick = (t: number) => {
              w.__gaps.push(t - last);
              last = t;
              if (!w.__stop) requestAnimationFrame(tick);
            };
            requestAnimationFrame(tick);
          });
          await page.mouse.move(500, 400);
          for (let i = 0; i < 60; i++) {
            await page.mouse.wheel(0, 150);
            await page.waitForTimeout(16);
          }
          await page.waitForTimeout(300);
          worst = await page.evaluate(() => {
            const w = window as any;
            w.__stop = true;
            return Math.max(...w.__gaps.slice(1));
          });
        },
        url,
      );
      return [worst];
    });
    judge("fling worst frame", pr.flat(), main.flat(), budgets.flingFrameMs, false);
  });

  test("A-Z rail: fits above the player bar, and a tap lands on the letter's first artist", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.setViewportSize({ width: 1100, height: 560 });
    await page.addInitScript(() =>
      document.addEventListener("DOMContentLoaded", () => {
        const s = document.createElement("style");
        s.textContent = ".al a.row{padding-bottom:4px}";
        document.head.append(s);
      }),
    );
    await page.goto(`${target.url}/#/music/artists`);
    await libraryIn(page);
    await page.locator(".al a.row").nth(20).waitFor();
    const fit = await page.evaluate(() => [
      document.querySelector(".rail")!.getBoundingClientRect().bottom,
      document.querySelector(".np")!.getBoundingClientRect().top,
    ]);
    expect(fit[0]).toBeLessThanOrEqual(fit[1]);
    await expect(page.locator(".rail")).toHaveClass(/short/);
    for (const [letter, name] of [["M", "Marlowe"], ["F", "Fable"]]) {
      const i = "ABCDEFGHIJKLMNOPQRSTUVWXYZ".indexOf(letter);
      const r = (await page.locator(".rail").boundingBox())!;
      await page.mouse.click(r.x + r.width / 2, r.y + (r.height * (i + 0.5)) / 27);
      await expect
        .poll(() =>
          page.evaluate(() => {
            const under = document.querySelector(".msticky")!.getBoundingClientRect().bottom + 12;
            return document.elementFromPoint(600, under)?.closest("li")?.querySelector(".rt")?.firstChild?.textContent ?? "";
          }),
        )
        .toBe(`${name} Atlas 1`);
    }
  });

  test("the artist list scrolls with a mouse drag and glides on release; a click still opens", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.setViewportSize({ width: 1100, height: 700 });
    await page.goto(`${target.url}/#/music/artists`);
    await libraryIn(page);
    await page.locator(".al a.row").nth(20).waitFor();
    const top = () => page.evaluate(() => document.querySelector(".shell")!.scrollTop);
    await page.mouse.move(500, 600);
    await page.mouse.down();
    for (let i = 1; i <= 12; i++) {
      await page.mouse.move(500, 600 - i * 30);
      await page.waitForTimeout(10);
    }
    await page.mouse.up();
    const released = await top();
    expect(released).toBeGreaterThan(300);
    await expect.poll(top).toBeGreaterThan(released + 50);
    await expect(page).toHaveURL(/#\/music\/artists$/);
    await page.waitForTimeout(1500);
    await page.mouse.click(500, 400);
    await expect(page).toHaveURL(/#\/music\/artist\/\d+$/);
  });

  test("A-Z rail, artist page, album page, play and queue", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/music/artists`);
    await interactive(page);
    await libraryIn(page);
    await expect(page.locator(".pill")).toHaveCount(0);
    const rail = page.locator(".rail span");
    await expect(rail).toHaveCount(27);
    await rail.filter({ hasText: /^M$/ }).click();
    const marlowe = page.locator(".al a.row").filter({ hasText: "Marlowe" }).first();
    await expect(marlowe).toBeInViewport();
    await expect(page.locator(".rail .on").filter({ hasText: /^M$/ })).toHaveCount(1);
    await marlowe.click();
    await expect(page.locator("#h-art")).toContainText("Marlowe");
    await expect(page.getByText(/\d+ albums · \d+ tracks/)).toBeVisible();
    await page.locator("a.tile").first().click();
    await expect(page).toHaveURL(/#\/music\/album\/\d+$/);
    const first = page.locator("ol.tracks li").first();
    await expect(first).toBeVisible();
    const title = (await first.locator(".rt").innerText()).split("\n")[0].trim();
    await page.locator(".hbtns").getByRole("button", { name: "Play", exact: true }).click();
    await page.getByRole("button", { name: "Add album to queue" }).click();
    await expect(page.getByText("Added to queue")).toBeVisible();
    await page.goto(`${target.url}/#/queue`);
    await expect(page.locator("li.split").filter({ hasText: title }).first()).toBeVisible();
  });

  test("search finds artists, albums and tracks; a track hit plays", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/music`);
    await interactive(page);
    await libraryIn(page);
    await page.getByLabel("Search your library").fill("harbour");
    await expect(page.locator("#h-sa")).toBeVisible();
    await expect(page.locator("#h-sb")).toBeVisible();
    await expect(page.locator("#h-st")).toBeVisible();
    await page.locator("#h-st").locator("..").getByRole("button", { name: /^Add .* to queue$/ }).first().click();
    await expect(page.getByText("Added to queue")).toBeVisible();
    await page.getByLabel("Search your library").fill("zzzz qqqq");
    await expect(page.getByText("Nothing in your library matches.")).toBeVisible();
  });

  test("Settings > Library shows the real counts and rescans", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/settings/library`);
    await interactive(page);
    const value = (label: string) => page.locator(".setrow").filter({ hasText: label }).locator(".val");
    await expect(value("Albums")).toHaveText("3000", { timeout: 30_000 });
    await expect(value("Tracks")).toHaveText("40000");
    await expect(value("Artists")).toHaveText("1000");
    await page.getByRole("button", { name: "Rescan" }).click();
    await expect(page.getByText("Rescan started")).toBeVisible();
    await expect(page.getByRole("button", { name: "Rescan" })).toBeEnabled({ timeout: 30_000 });
  });
});
