import { expect, test, type Browser, type BrowserContext, type Page } from "@playwright/test";
import { request } from "node:http";
import { readFileSync } from "node:fs";
import { brotliDecompressSync } from "node:zlib";
import { startServer } from "./start-server.mjs";
import { SAMPLE, gotoReady, libraryIn, useServer, type Server } from "./helpers";

const budgets = JSON.parse(readFileSync(new URL("./budgets.json", import.meta.url), "utf8"));
const P = budgets.profile;

const target = useServer(SAMPLE);
let base: Server | undefined;
test.beforeAll(async () => {
  const bin = process.env.TONEARM_BASE_BIN;
  base = process.env.TONEARM_BIN && bin ? await startServer({ ...SAMPLE, bin }) : undefined;
});
test.afterAll(async () => {
  await base?.stop();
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

const trimmed = (xs: number[]) => {
  const s = [...xs].sort((a, b) => a - b);
  const cut = Math.floor(s.length / 4);
  const kept = s.slice(cut, s.length - cut);
  return kept.reduce((a, b) => a + b, 0) / kept.length;
};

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
            expect(res.headers["content-encoding"]).toBe("br");
            brotliDecompressSync(body);
            resolve(body.length);
          });
        })
          .on("error", reject)
          .end();
      });
    for (const tab of ["radios", "music/artists", "settings", "player", "podcasts"]) {
      const context = await browser.newContext({ serviceWorkers: "block" });
      const page = await context.newPage();
      await gotoReady(page, `${target.url}/#/${tab}`);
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

test.describe("library (fake MPD, scale library)", { tag: "@budget" }, () => {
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
          await page.locator(".al a.row").nth(999).waitFor({ state: "attached" });
          const ms = await page.evaluate(
            () =>
              new Promise<number>((resolve) => {
                const input = document.querySelector('input[type="search"]') as HTMLInputElement;
                let t0 = 0;
                new MutationObserver((_, mo) => {
                  if (document.querySelector("#h-sb")) {
                    mo.disconnect();
                    requestAnimationFrame(() => setTimeout(() => resolve(performance.now() - t0)));
                  }
                }).observe(document.body, { childList: true, subtree: true });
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
});
