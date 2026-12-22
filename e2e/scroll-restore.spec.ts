import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

const ARTISTS = 500;
const LISTS = Object.fromEntries(Array.from({ length: 60 }, (_, i) => [`Mix ${String(i).padStart(2, "0")}`, ["a.flac"]]));
const OPTIONS = { library: `${ARTISTS * 3}x${ARTISTS * 6}`, env: { TONEARM_COVER_SOURCES: "false" }, playlists: LISTS };

test.use({ viewport: { width: 390, height: 500 } });

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer(OPTIONS);
});
test.afterAll(async () => {
  await target?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
});

const scrollTop = (page: Page) => page.evaluate(() => (document.querySelector(".shell") as HTMLElement).scrollTop);

const place = (page: Page) =>
  page.evaluate(() => {
    const s = document.querySelector(".shell") as HTMLElement;
    const under = document.querySelector(".msticky")?.getBoundingClientRect().bottom ?? 0;
    const link = [...document.querySelectorAll("#main a[href]")].find((a) => {
      const r = a.getBoundingClientRect();
      return r.height > 0 && r.top >= under && r.bottom <= innerHeight;
    });
    return { y: s.scrollTop, href: link?.getAttribute("href") ?? "", at: Math.round(link?.getBoundingClientRect().top ?? -1) };
  });

type Place = Awaited<ReturnType<typeof place>>;

async function expectPlace(page: Page, want: Place, what: string) {
  await expect
    .poll(async () => {
      const got = await place(page);
      return got.href === want.href && Math.abs(got.at - want.at) <= 2 ? "there" : JSON.stringify(got);
    }, { message: `${what}: back at ${JSON.stringify(want)}`, timeout: 6_000 })
    .toBe("there");
  await page.waitForTimeout(400);
  const still = await place(page);
  expect([still.href, Math.abs(still.at - want.at) <= 2], `${what}: stays there (${JSON.stringify(still)})`).toEqual([want.href, true]);
}

async function scrollDown(page: Page, to: number) {
  let y = 0;
  for (let i = 0; i < 100 && y < to; i++) {
    y = await page.evaluate((to) => {
      const s = document.querySelector(".shell") as HTMLElement;
      s.scrollTop = Math.min(to, s.scrollTop + 1500);
      return s.scrollTop;
    }, to);
    await page.waitForTimeout(40);
  }
  await page.waitForTimeout(300);
}

async function open(page: Page, hash: string, row: string, url = target.url) {
  await page.goto(`${url}/#/${hash}`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  await expect(page.locator(row).first()).toBeAttached({ timeout: 30_000 });
}

const follow = (page: Page, href: string) => page.locator(`#main a[href="${href}"]`).last().dispatchEvent("click");

const marks = (page: Page) => page.evaluate(() => performance.getEntriesByName("ta:library").length);

const openArtists = (page: Page, url = target.url) => open(page, "music", ".al a.row", url);

const opened = async (page: Page, title: RegExp) => {
  await expect(page).toHaveURL(title);
  await expect.poll(() => scrollTop(page), { message: "a page opened from a link starts at the top" }).toBe(0);
};

test.describe("scroll position on Back", () => {
  test("artists, an artist, an album and back twice", async ({ page }) => {
    await openArtists(page);
    await scrollDown(page, 15_000);
    const list = await place(page);
    expect(list.y, "deep in the list").toBeGreaterThan(14_000);
    await follow(page, list.href);
    await opened(page, /#\/music\/artist\/\d+$/);
    await expect(page.locator("a.tile").first()).toBeVisible();
    await scrollDown(page, 120);
    const artist = await place(page);
    expect(artist.y, "the artist page scrolls").toBeGreaterThan(50);
    await follow(page, artist.href);
    await opened(page, /#\/music\/album\/\d+$/);
    await page.goBack();
    await expect(page).toHaveURL(/#\/music\/artist\/\d+$/);
    await expectPlace(page, artist, "artist page after the browser's Back");
    await page.locator("a.back").click();
    await expect(page).toHaveURL(/#\/music(\/artists)?$/);
    await expectPlace(page, list, "artists list after the arrow");
  });

  test("a tab or link opens at the top", async ({ page }) => {
    await openArtists(page);
    await scrollDown(page, 9_000);
    const list = await place(page);
    await follow(page, list.href);
    await opened(page, /#\/music\/artist\/\d+$/);
    await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Music" }).click();
    await opened(page, /#\/music$/);
    await page.waitForTimeout(600);
    expect(await scrollTop(page), "stays at the top").toBe(0);
    await page.goBack();
    await expect(page).toHaveURL(/#\/music\/artist\/\d+$/);
    await page.goBack();
    await expectPlace(page, list, "the first visit to the list");
  });

  test("a library change while away does not move the list", async ({ page }) => {
    const fresh = await startServer(OPTIONS);
    try {
      await openArtists(page, fresh.url);
      await scrollDown(page, 12_000);
      const list = await place(page);
      await follow(page, list.href);
      await opened(page, /#\/music\/artist\/\d+$/);
      expect(await marks(page), "left before the server republished the index").toBe(1);
      await expect.poll(() => marks(page), { timeout: 30_000, message: "the server republished the index" }).toBeGreaterThanOrEqual(2);
      await page.goBack();
      await expectPlace(page, list, "artists list with the new library");
    } finally {
      await fresh.stop();
    }
  });

  test("a row added above while away keeps the same rows on screen", async ({ page, context }) => {
    await open(page, "music/playlists", "#main a.row");
    await scrollDown(page, 1_200);
    const lists = await place(page);
    await follow(page, lists.href);
    await opened(page, /#\/music\/playlist\/\d+$/);
    const other = await context.newPage();
    await open(other, "music/playlists", "#main a.row");
    const before = await other.locator("#main a.row").count();
    await other.getByRole("button", { name: "New playlist" }).click();
    await other.getByRole("textbox", { name: /name/i }).fill("Aaa first");
    await other.getByRole("button", { name: "Create" }).click();
    await expect(other.locator("#main a.row")).toHaveCount(before + 1);
    await other.close();
    await page.goBack();
    await expectPlace(page, lists, "playlists with one more above");
    expect(await scrollTop(page), "the offset moved with the rows").toBeGreaterThan(lists.y + 20);
  });

  test("search results", async ({ page }) => {
    await openArtists(page);
    await page.getByRole("searchbox").fill("an");
    await expect(page.getByRole("heading", { name: "Tracks" })).toBeVisible();
    await scrollDown(page, 1_200);
    const found = await place(page);
    expect(found.y, "scrolled down to the track results").toBeGreaterThan(1_000);
    await page.locator("a.np-open").click();
    await expect(page.getByRole("dialog", { name: "Player" })).toBeVisible();
    await page.evaluate(() => {
      const w = window as any;
      w.__lowest = Infinity;
      document.addEventListener("scroll", () => (w.__lowest = Math.min(w.__lowest, document.querySelector(".shell")!.scrollTop)), true);
    });
    await page.goBack();
    await expect(page.getByRole("dialog", { name: "Player" })).toBeHidden();
    await expect(page.getByRole("heading", { name: "Tracks" })).toBeVisible();
    await page.waitForTimeout(500);
    const lowest = await page.evaluate(() => Math.min((window as any).__lowest, document.querySelector(".shell")!.scrollTop));
    expect(lowest, "search results never jump while the player closes").toBe(found.y);
    await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Settings" }).click();
    await opened(page, /#\/settings$/);
    await page.goBack();
    await expectPlace(page, found, "search results");
  });

  test("playlists", async ({ page }) => {
    await open(page, "music/playlists", "#main a.row");
    await expect(page.locator("#main a.row")).not.toHaveCount(0);
    await scrollDown(page, 1_200);
    const lists = await place(page);
    expect(lists.y, "scrolled").toBeGreaterThan(1_000);
    await follow(page, lists.href);
    await opened(page, /#\/music\/playlist\/\d+$/);
    await page.goBack();
    await expectPlace(page, lists, "playlists after the browser's Back");
  });

  const inputs: [string, (page: Page) => Promise<unknown>][] = [
    ["a click or tap", (page) => page.mouse.click(200, 30)],
    ["the wheel", async (page) => {
      await page.mouse.move(200, 300);
      await page.mouse.wheel(0, -100);
    }],
    ["a touch", (page) => page.evaluate(() => document.body.dispatchEvent(new Event("touchstart", { bubbles: true })))],
    ["a key", (page) => page.keyboard.press("Shift")],
  ];

  async function backBeforeTheTracks(page: Page) {
    await openArtists(page);
    await page.getByRole("searchbox").fill("an");
    await expect(page.getByRole("heading", { name: "Tracks" })).toBeVisible();
    await scrollDown(page, 1_200);
    await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Settings" }).click();
    await opened(page, /#\/settings$/);
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route("**/api/library/search*", async (route) => {
      await held;
      await route.continue();
    });
    const asked = page.waitForRequest("**/api/library/search*");
    await page.goBack();
    await asked;
    await page.waitForTimeout(300);
    return async () => {
      release();
      await expect(page.getByRole("heading", { name: "Tracks" })).toBeVisible();
      await page.waitForTimeout(500);
      return scrollTop(page);
    };
  }

  test("search results that arrive late are still returned to", async ({ page }) => {
    const arrive = await backBeforeTheTracks(page);
    expect(await arrive()).toBe(1_200);
  });

  for (const [name, input] of inputs) {
    test(`${name} ends the return to the old place`, async ({ page }) => {
      const arrive = await backBeforeTheTracks(page);
      await input(page);
      await page.waitForTimeout(200);
      const mine = await scrollTop(page);
      expect(mine, "still short of the old place").toBeLessThan(600);
      expect(await arrive(), "the page stays where the person has it").toBe(mine);
    });
  }

  test("a return that is complete costs nothing while the page sits still", async ({ page }) => {
    await openArtists(page);
    await scrollDown(page, 9_000);
    const list = await place(page);
    await follow(page, list.href);
    await opened(page, /#\/music\/artist\/\d+$/);
    await page.goBack();
    await expectPlace(page, list, "artists list");
    await page.waitForTimeout(600);
    const touched = await page.evaluate(async () => {
      const shell = document.querySelector(".shell")!;
      const real = Object.getOwnPropertyDescriptor(Element.prototype, "scrollTop")!;
      let n = 0;
      Object.defineProperty(shell, "scrollTop", {
        configurable: true,
        get: () => (n++, real.get!.call(shell)),
        set: (v: number) => (n++, real.set!.call(shell, v)),
      });
      await new Promise((r) => setTimeout(r, 2_000));
      return n;
    });
    console.log("scrollTop reads and writes in 2 s after the return:", touched);
    expect(touched, "nothing runs once the place is reached").toBeLessThan(5);
  });
});
