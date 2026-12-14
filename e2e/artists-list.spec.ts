import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

const ARTISTS = 500;

const LIBRARY = { library: `${ARTISTS * 3}x${ARTISTS * 6}`, env: { TONEARM_COVER_SOURCES: "false" } };

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer(LIBRARY);
});
test.afterAll(async () => {
  await target?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
});

async function openArtists(page: Page, url = target.url) {
  await page.goto(`${url}/#/music`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  await expect(page.locator(".al a.row").first()).toBeVisible();
}

async function catalogReplaced(page: Page) {
  const marks = () => page.evaluate(() => performance.getEntriesByName("ta:library").length);
  await expect
    .poll(marks, { timeout: 20_000, message: "the server republished the index (cover check) while the list was open" })
    .toBeGreaterThanOrEqual(2);
  console.log("catalogs loaded while the list was open:", await marks());
}

async function scrollToEnd(page: Page) {
  let last = -1;
  for (let i = 0; i < 200; i++) {
    const top = await page.evaluate(() => {
      const s = document.querySelector(".shell") as HTMLElement;
      s.scrollTop = s.scrollHeight;
      return s.scrollTop;
    });
    if (top === last) return;
    last = top;
    await page.waitForTimeout(100);
  }
  throw new Error("the list kept growing");
}

const rows = (page: Page) =>
  page.evaluate(() => {
    const ids = [...document.querySelectorAll(".al a.row")].map((r) => r.id);
    return { rows: ids.length, distinct: new Set(ids).size, last: ids[ids.length - 1] };
  });

test.describe("artists list end", () => {
  test("the list stops at its last artist and says so, also after the library changes", async ({ page }) => {
    const fresh = await startServer(LIBRARY);
    try {
      await openArtists(page, fresh.url);
      await catalogReplaced(page);
      await scrollToEnd(page);
    const seen = await rows(page);
    console.log("rows after scrolling to the end:", JSON.stringify(seen));
    expect(seen.distinct).toBe(ARTISTS);
    expect(seen.rows).toBe(ARTISTS);
    const end = page.getByText(`End of list (${ARTISTS} artists)`);
    await expect(end).toBeInViewport();
    const lastRow = page.locator(".al a.row").last();
    await expect(lastRow).toBeInViewport();
    expect(await lastRow.evaluate((r, e) => r.getBoundingClientRect().bottom <= e!.getBoundingClientRect().top + 1, await end.elementHandle())).toBe(true);
    } finally {
      await fresh.stop();
    }
  });

  test("a library change while scrolled deep keeps the place in the list", async ({ page }) => {
    const fresh = await startServer(LIBRARY);
    try {
      await openArtists(page, fresh.url);
      const marks = () => page.evaluate(() => performance.getEntriesByName("ta:library").length);
      let y = 0;
      while (y < 15_000) {
        y = await page.evaluate(() => {
          const s = document.querySelector(".shell") as HTMLElement;
          s.scrollTop += 3000;
          return s.scrollTop;
        });
        await page.waitForTimeout(40);
      }
      const place = () =>
        page.evaluate(() => {
          const s = document.querySelector(".shell") as HTMLElement;
          const top = document.querySelector(".msticky")!.getBoundingClientRect().bottom;
          const all = [...document.querySelectorAll(".al a.row")];
          const row = all.find((r) => r.getBoundingClientRect().bottom > top);
          return { y: s.scrollTop, row: row?.id ?? "", index: row ? all.indexOf(row) : -1, rows: all.length, height: s.scrollHeight };
        });
      const before = await place();
      const seen = await marks();
      console.log("scrolled deep before the republish:", JSON.stringify(before), "catalogs so far:", seen);
      expect(seen, "the scroll finished before the server republished the index").toBe(1);
      await expect.poll(marks, { timeout: 20_000, message: "the server republished the index" }).toBeGreaterThanOrEqual(2);
      await page.waitForTimeout(600);
      const after = await place();
      console.log("after the republish:", JSON.stringify(after));
      expect(Math.abs(after.y - before.y), "scroll position kept across the redraw").toBeLessThanOrEqual(60);
      expect(after.row, "same first artist on screen").toBe(before.row);
    } finally {
      await fresh.stop();
    }
  });

  test("a rail drag held while the library changes keeps the rail still", async ({ page }) => {
    const fresh = await startServer(LIBRARY);
    try {
      await openArtists(page, fresh.url);
      const marks = () => page.evaluate(() => performance.getEntriesByName("ta:library").length);
      const r = (await page.locator(".rail").boundingBox())!;
      const at = (i: number) => r.y + (r.height * (i + 0.5)) / 27;
      await page.mouse.move(r.x + r.width / 2, at(3));
      await page.mouse.down();
      expect(await marks(), "the press came before the server republished the index").toBe(1);
      await expect.poll(marks, { timeout: 20_000, message: "the server republished the index" }).toBeGreaterThanOrEqual(2);
      await page.waitForTimeout(300);
      await page.evaluate(() => {
        const w = window as any;
        const rail = document.querySelector(".rail")!;
        w.__letters = new Set<string>();
        w.__boxes = [] as number[][];
        w.__sampling = true;
        new MutationObserver(() => {
          const lit = rail.querySelector(".at");
          if (lit) w.__letters.add(lit.textContent);
        }).observe(rail, { attributes: true, subtree: true });
        const sample = () => {
          const b = rail.getBoundingClientRect();
          w.__boxes.push([b.top, b.height]);
          if (w.__sampling) requestAnimationFrame(sample);
        };
        requestAnimationFrame(sample);
      });
      for (let i = 4; i <= 8; i++) {
        await page.mouse.move(r.x + r.width / 2, at(i));
        await page.waitForTimeout(80);
      }
      const [letters, boxes]: [string[], number[][]] = await page.evaluate(() => {
        (window as any).__sampling = false;
        return [[...(window as any).__letters], (window as any).__boxes];
      });
      await page.mouse.up();
      console.log("held through the republish, then lit", letters.join(""), "boxes", boxes.length);
      const moved = boxes.filter(([t, h]) => Math.abs(t - r.y) > 1 || Math.abs(h - r.height) > 1);
      expect(moved, "rail kept its box while the library changed").toEqual([]);
      expect([..."EFGHI"].filter((l) => !letters.includes(l)), "letters the drag never lit").toEqual([]);
    } finally {
      await fresh.stop();
    }
  });

  test("Back to top brings back the search field and the problem chips", async ({ page }) => {
    await openArtists(page);
    await scrollToEnd(page);
    await expect(page.getByRole("link", { name: /^Tags & names/ })).not.toBeInViewport();
    const atEnd = await page.evaluate(() => {
      const r = (s: string) => document.querySelector(s)!.getBoundingClientRect();
      return { rail: r(".rail"), head: r(".msticky"), end: r(".lend") };
    });
    console.log("rail at the end:", JSON.stringify(atEnd));
    expect(atEnd.rail.top).toBeGreaterThanOrEqual(atEnd.head.bottom - 3);
    expect(atEnd.rail.bottom).toBeLessThanOrEqual(atEnd.end.top + 1);
    await page.getByRole("button", { name: "Back to top" }).click();
    await expect.poll(() => page.evaluate(() => (document.querySelector(".shell") as HTMLElement).scrollTop)).toBe(0);
    await expect(page.getByRole("searchbox").first()).toBeInViewport();
    await expect(page.getByRole("link", { name: /^Tags & names/ })).toBeInViewport();
    await expect(page.locator(".al a.row").first()).toBeInViewport();
  });
});

const sizes = [
  { name: "375 px", viewport: { width: 375, height: 812 } },
  { name: "desktop", viewport: { width: 1280, height: 800 } },
];

const boxes = (page: Page) =>
  page.evaluate(() => {
    const box = (s: string) => {
      const r = document.querySelector(s)!.getBoundingClientRect();
      return { top: r.top, bottom: r.bottom };
    };
    return { rail: box(".rail"), head: box(".msticky"), list: box(".al"), player: box(".np") };
  });

for (const size of sizes) {
  test.describe(`A-Z rail at ${size.name}`, () => {
    test.use({ viewport: size.viewport });

    test("the rail spans from the first visible row to the player, at every scroll position", async ({ page }) => {
      await openArtists(page);
      await expect.poll(async () => (await boxes(page)).rail.bottom, { timeout: 5_000 }).toBeGreaterThan(0);
      await page.waitForTimeout(1500);
      const heights: number[] = [];
      for (const y of [0, 2400, 60, 2400, 0]) {
        await page.evaluate((y) => {
          (document.querySelector(".shell") as HTMLElement).scrollTop = y;
        }, y);
        await expect
          .poll(
            async () => {
              const b = await boxes(page);
              const visible = Math.max(b.head.bottom, b.list.top);
              const gap = b.player.top - b.rail.bottom;
              return Math.abs(b.rail.top - visible) <= 3 && gap >= 0 && gap <= 16;
            },
            { timeout: 1_000, message: `rail fits the visible list at scrollTop ${y}` },
          )
          .toBe(true);
        const b = await boxes(page);
        console.log(size.name, `scrollTop ${y}:`, JSON.stringify(b));
        heights.push(b.rail.bottom - b.rail.top);
      }
      expect(heights[1]).toBeGreaterThan(heights[0]);
    });
  });
}

for (const viewport of [{ width: 390, height: 844 }, { width: 1280, height: 800 }]) {
  test.describe(`A-Z rail drag at ${viewport.width} px`, () => {
    test.use({ viewport });

    test("a drag from the top of the list lights every letter it passes, and the rail stays put", async ({ page, context }) => {
      const cdp = await context.newCDPSession(page);
      await openArtists(page);
      await page.locator(".al a.row").nth(ARTISTS - 1).waitFor({ state: "attached" });
      await page.waitForTimeout(400);
      expect(await page.evaluate(() => (document.querySelector(".shell") as HTMLElement).scrollTop), "the drag starts at the top of the list").toBe(0);
      await cdp.send("Emulation.setCPUThrottlingRate", { rate: 4 });
      await page.evaluate(() => {
        const w = window as any;
        const rail = document.querySelector(".rail")!;
        w.__letters = new Set<string>();
        w.__boxes = [] as number[][];
        w.__sampling = true;
        new MutationObserver(() => {
          const at = rail.querySelector(".at");
          if (at) w.__letters.add(at.textContent);
        }).observe(rail, { attributes: true, subtree: true });
        const sample = () => {
          const b = rail.getBoundingClientRect();
          w.__boxes.push([b.top, b.height, Math.round(performance.now()), rail.querySelector(".at")?.textContent ?? "-", (document.querySelector(".shell") as HTMLElement).scrollTop]);
          if (w.__sampling) requestAnimationFrame(sample);
        };
        requestAnimationFrame(sample);
      });
      const r = (await page.locator(".rail").boundingBox())!;
      const at = (i: number) => r.y + (r.height * (i + 0.5)) / 27;
      await page.mouse.move(r.x + r.width / 2, at(0));
      await page.mouse.down();
      for (let i = 1; i <= 13; i++) {
        await page.mouse.move(r.x + r.width / 2, at(i));
        if (i === 6) await page.evaluate(() => window.dispatchEvent(new Event("resize")));
        await page.waitForTimeout(60);
      }
      const [letters, boxes, scrolled]: [string[], number[][], number] = await page.evaluate(() => {
        (window as any).__sampling = false;
        return [
          [...(window as any).__letters],
          (window as any).__boxes,
          (document.querySelector(".shell") as HTMLElement).scrollTop,
        ];
      });
      await page.mouse.up();
      await cdp.send("Emulation.setCPUThrottlingRate", { rate: 1 });
      console.log("drag lit", letters.join(""), "scrolled to", scrolled, "rail boxes seen", boxes.length);
      expect(scrolled, "the drag scrolled the list").toBeGreaterThan(0);
      const moved = boxes.filter(([t, h]) => Math.abs(t - r.y) > 1 || Math.abs(h - r.height) > 1);
      expect(moved, `rail box changed during the drag (start ${r.y}, ${r.height}; samples top, height, ms, held, scrollTop)`).toEqual([]);
      expect([..."ABCDEFGHIJKLMN"].filter((l) => !letters.includes(l)), "letters the drag never lit").toEqual([]);
      await expect
        .poll(() => page.evaluate(() => {
          const rail = document.querySelector(".rail")!.getBoundingClientRect();
          const head = document.querySelector(".msticky")!.getBoundingClientRect();
          return Math.abs(rail.top - head.bottom) <= 3;
        }), { timeout: 1500, message: "rail refits to the scrolled list after the drag" })
        .toBe(true);
    });
  });
}

test.describe("A-Z highlight after a long jump", () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test("the lit letters start at the first artist on screen after one jump", async ({ page }) => {
    await openArtists(page);
    await scrollToEnd(page);
    await page.waitForTimeout(300);
    const state = () =>
      page.evaluate(() => {
        const rail = document.querySelector(".rail")!;
        const top = rail.getBoundingClientRect().top + 4;
        const first = [...document.querySelectorAll(".al a.row")].find((r) => r.getBoundingClientRect().bottom > top);
        const name = (first?.textContent ?? "").slice((first?.querySelector(".av")?.textContent ?? "").length).trim();
        const on = [...rail.children].filter((l) => l.classList.contains("on")).map((l) => l.textContent);
        return { first: name, letter: name.charAt(0).toUpperCase(), lit: on[0] ?? "", on: on.join("") };
      });
    for (const f of [0.5, 0.15, 1, 0.7, 0]) {
      const y = await page.evaluate((f) => {
        const s = document.querySelector(".shell") as HTMLElement;
        s.scrollTop = Math.round((s.scrollHeight - s.clientHeight) * f);
        return s.scrollTop;
      }, f);
      await expect
        .poll(async () => {
          const st = await state();
          return st.lit === st.letter ? "ok" : JSON.stringify(st);
        }, { timeout: 1500, message: `highlight follows the first visible artist after jumping to ${y}` })
        .toBe("ok");
      console.log("jump to", y, JSON.stringify(await state()));
    }
  });
});

const insets = [
  { name: "phone, no inset", viewport: { width: 390, height: 844 }, top: 0, bottom: 0, standalone: false },
  { name: "iPhone 14, browser", viewport: { width: 390, height: 844 }, top: 47, bottom: 34, standalone: false },
  { name: "iPhone 14, Home Screen app (standalone)", viewport: { width: 390, height: 844 }, top: 47, bottom: 34, standalone: true },
  { name: "iPhone 14, Home Screen app, WebKit's layout viewport a status bar short", viewport: { width: 390, height: 844 }, top: 47, bottom: 34, standalone: true, short: 47 },
  { name: "desktop", viewport: { width: 1280, height: 800 }, top: 0, bottom: 0, standalone: false },
  { name: "desktop, standalone", viewport: { width: 1280, height: 800 }, top: 0, bottom: 0, standalone: true },
];

for (const c of insets) {
  test.describe(`bottom bars, ${c.name}`, () => {
    test.use({ viewport: c.viewport });

    test("the bars sit on the viewport's bottom edge, above the safe area", async ({ page, context }) => {
      const cdp = await context.newCDPSession(page);
      await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { top: c.top, bottom: c.bottom } });
      await openArtists(page);
      if (c.standalone) {
        const switched = await page.evaluate(() => {
          let n = 0;
          const walk = (rules: CSSRuleList) => {
            for (const r of Array.from(rules)) {
              if (r instanceof CSSMediaRule && /display-mode:\s*standalone/.test(r.media.mediaText)) {
                r.media.mediaText = r.media.mediaText.replace(/\(display-mode:\s*standalone\)/, "(min-width: 0px)");
                n++;
              }
            }
          };
          for (const sheet of Array.from(document.styleSheets)) walk(sheet.cssRules);
          return n;
        });
        console.log(c.name, "standalone rules found:", switched);
        expect(switched, "standalone rules found").toBeGreaterThan(0);
      }
      if (c.short) {
        await page.evaluate((short) => {
          const b = document.body.style;
          b.transform = "translateZ(0)";
          b.height = `calc(100lvh - ${short}px)`;
          b.overflow = "hidden";
        }, c.short);
      }
      const m = await page.evaluate(() => {
        const r = (s: string) => document.querySelector(s)!.getBoundingClientRect();
        const shown = (e: Element) => {
          let top = 0;
          let bottom = window.innerHeight;
          const cut = (a: Element) => {
            const b = a.getBoundingClientRect();
            top = Math.max(top, b.top);
            bottom = Math.min(bottom, b.bottom);
          };
          for (let a = e.parentElement; a && !a.classList.contains("shell"); a = a.parentElement) {
            if (getComputedStyle(a).overflow !== "visible") cut(a);
          }
          if (getComputedStyle(document.body).transform !== "none") cut(document.body);
          return { top, bottom };
        };
        const parts = [...document.querySelectorAll(".tabs .tab .ic, .tabs .tab span")].map((e) => {
          const b = e.getBoundingClientRect();
          const clip = shown(e);
          return { what: e.tagName.toLowerCase() === "span" ? e.textContent : "icon", top: b.top, bottom: b.bottom, left: b.left, right: b.right, clipTop: clip.top, clipBottom: clip.bottom };
        });
        const tabs = document.querySelector(".tabs")!;
        const wide = getComputedStyle(tabs).flexDirection === "column";
        return {
          vh: window.innerHeight,
          wide,
          tabs: { top: r(".tabs").top, bottom: r(".tabs").bottom, pad: parseFloat(getComputedStyle(tabs).paddingBottom) },
          np: { top: r(".np").top, bottom: r(".np").bottom },
          shell: { top: r(".shell").top, bottom: r(".shell").bottom },
          parts,
          vw: window.innerWidth,
          floor: document.body.getBoundingClientRect().bottom,
        };
      });
      console.log(c.name, JSON.stringify(m));
      expect(m.parts.length, "tab icons and labels found").toBe(6);
      for (const p of m.parts) {
        expect(p.left, `${p.what} inside the screen`).toBeGreaterThanOrEqual(0);
        expect(p.right, `${p.what} inside the screen`).toBeLessThanOrEqual(m.vw);
        expect(p.top, `${p.what} not clipped`).toBeGreaterThanOrEqual(p.clipTop);
        expect(p.bottom, `${p.what} not clipped`).toBeLessThanOrEqual(p.clipBottom);
        expect(p.bottom, `${p.what} ends above the bottom inset`).toBeLessThanOrEqual(m.vh - c.bottom);
      }
      if (c.short) {
        expect(m.tabs.bottom, "the tab bar ends on the short layout viewport's bottom").toBe(m.floor);
        expect(m.np.bottom).toBe(m.tabs.top);
        return;
      }
      expect(m.shell.bottom).toBe(m.vh);
      if (m.wide) {
        expect(m.np.bottom).toBe(m.vh);
        expect(m.tabs.top).toBe(0);
        expect(m.tabs.bottom).toBe(m.vh);
      } else {
        expect(m.tabs.bottom).toBe(m.vh);
        if (!c.standalone) expect(m.tabs.pad).toBe(c.bottom);
        expect(m.np.bottom).toBe(m.tabs.top);
      }
    });
  });
}
