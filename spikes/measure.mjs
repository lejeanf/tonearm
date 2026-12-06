// M0 timing spike. Serves one or two dist directories with brotli and measures them under
// the CI profile (headless Chromium, 4x CPU, 20 Mbit/s, 20 ms RTT), median of 5.
// Uses the Playwright install of ../e2e (run `npm --prefix e2e ci` first).
//
//   node spikes/measure.mjs            # shell (crates/tonearm-ui/dist) + spikes/leptos-bundle/dist
//   CPU=1 node spikes/measure.mjs      # same without CPU throttling, for scale
//   node spikes/measure.mjs leptos-bundle/dist-nolazy leptos-bundle/dist-lazy   # extra spike dists
import { chromium } from "../e2e/node_modules/@playwright/test/index.mjs";
import { startStatic } from "../e2e/static-server.mjs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const CPU = Number(process.env.CPU ?? 4);
const RUNS = 5;
const median = (xs) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];

async function throttle(page) {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Emulation.setCPUThrottlingRate", { rate: CPU });
  await cdp.send("Network.enable");
  const bps = (20 * 1024 * 1024) / 8;
  await cdp.send("Network.emulateNetworkConditions", { offline: false, latency: 20, downloadThroughput: bps, uploadThroughput: bps });
}

async function newPage(ctx) {
  const page = await ctx.newPage();
  await page.addInitScript(() => {
    window.__cls = 0;
    new PerformanceObserver((l) => l.getEntries().forEach((e) => e.hadRecentInput || (window.__cls += e.value))).observe({ type: "layout-shift", buffered: true });
  });
  return page;
}

const stats = (rows) => Object.fromEntries(Object.keys(rows[0]).map((k) => [k, +median(rows.map((r) => r[k])).toFixed(1)]));

async function shell(browser, url, repeat) {
  const rows = [];
  for (let i = 0; i < RUNS; i++) {
    const ctx = await browser.newContext();
    if (repeat) {
      const p0 = await ctx.newPage();
      await p0.goto(url);
      await p0.evaluate(() => navigator.serviceWorker.ready);
      await p0.close();
    }
    const page = await newPage(ctx);
    await throttle(page);
    await page.goto(url);
    await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length && performance.getEntriesByName("first-contentful-paint").length);
    await page.waitForTimeout(400);
    rows.push(await page.evaluate(() => {
      const t = (n) => performance.getEntriesByName(n)[0]?.startTime;
      return { fcp: t("first-contentful-paint"), skeleton: t("ta:skeleton"), swap_start: t("ta:swap-start"), mounted: t("ta:mounted"), interactive: t("ta:interactive"), swap_ms: performance.getEntriesByName("ta:swap")[0].duration, cls: window.__cls };
    }));
    await ctx.close();
  }
  return stats(rows);
}

async function spike(browser, url) {
  const rows = [];
  for (let i = 0; i < RUNS; i++) {
    const ctx = await browser.newContext();
    const page = await newPage(ctx);
    await throttle(page);
    await page.goto(url);
    await page.waitForSelector("#spike-result");
    const ready = await page.evaluate(() => performance.now());
    const res = JSON.parse(await page.textContent("#spike-result"));
    const fcp = await page.evaluate(() => performance.getEntriesByName("first-contentful-paint")[0]?.startTime ?? null);
    // A-Z jump: click each letter; the app records click -> re-rendered (after one reactive tick).
    const jumps = [];
    for (const b of await page.locator(".az button").all()) {
      await b.click();
      await page.waitForTimeout(30);
      jumps.push(await page.evaluate(() => window.__lastJump));
    }
    rows.push({ fcp, library_ready: ready, decode_ms: res.decode_ms, gen_ms: res.gen_ms, sort_index_ms: res.sort_index_ms, jump_median_ms: median(jumps), jump_max_ms: Math.max(...jumps) });
    await ctx.close();
  }
  return { ...stats(rows), json_bytes: undefined };
}

const browser = await chromium.launch();
const a = await startStatic(path.resolve(here, "../crates/tonearm-ui/dist"));
const b = await startStatic(path.resolve(here, "leptos-bundle/dist"));
console.log(`CPU throttle ${CPU}x, 20 Mbit/s, 20 ms RTT, median of ${RUNS}`);
console.log("shell first visit  ", JSON.stringify(await shell(browser, `http://127.0.0.1:${a.port}/`, false)));
console.log("shell repeat visit ", JSON.stringify(await shell(browser, `http://127.0.0.1:${a.port}/`, true)));
console.log("spike (3000 albums / 40000 tracks, first visit)", JSON.stringify(await spike(browser, `http://127.0.0.1:${b.port}/`)));
// Extra dist dirs (e.g. the lazy-loading experiment): node spikes/measure.mjs leptos-bundle/dist-lazy ...
for (const dir of process.argv.slice(2)) {
  const x = await startStatic(path.resolve(here, dir));
  console.log(`spike ${dir}`, JSON.stringify(await spike(browser, `http://127.0.0.1:${x.port}/`)));
  x.server.close();
}
await browser.close();
a.server.close();
b.server.close();
