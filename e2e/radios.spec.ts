import { expect, test, type Page } from "@playwright/test";
import { expectNoSeriousAxe, freshMpd, gotoReady, mympdFile, playerNow, setFavourites, useDirectoryServer } from "./helpers";

const LISTS = {
  tags: [{ value: "jazz", label: "jazz", count: 4 }],
  countries: [{ value: "NO", label: "Norway", count: 3 }],
  languages: [],
};

const target = useDirectoryServer();

test.describe("music navigation (sample data)", () => {
  test("radios: the favourites list is the server's, in order, and survives a reload", async ({ page }) => {
    test.skip(!target.hasServer, "needs the server's /ws");
    await setFavourites(target.url, []);
    await gotoReady(page, `${target.url}/#/radios`);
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
      await freshMpd(target);
    } else {
      await expect(page.getByText(/The player is not (available|connected)/)).toBeVisible();
    }
  });

  test("radios: the playing station is bold, Space pauses it without restarting, a tap on it does not restart", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await setFavourites(target.url, ["Zeta", "Alpha"]);
    await gotoReady(page, `${target.url}/#/radios`);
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
    await expect.poll(() => playerNow(target.url)).toEqual({ state: "play", id: started.id });
    await alpha.click();
    await expect(alpha).toHaveAttribute("aria-current", "true");
    await expect(zeta).not.toHaveAttribute("aria-current", "true");
    await expect(bar.locator("#np-title")).toHaveText("Alpha");
    await freshMpd(target);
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
    await gotoReady(page, `${target.url}/#/radios`);
    const bar = page.locator(".np");
    const press = (action: string) => page.evaluate((a) => (window as any).__ms[a]({ action: a }), action);
    await page.locator("li.split").nth(0).locator("button.row").click();
    await expect(bar.locator("#np-title")).toHaveText("Zeta");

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

    await page.evaluate(() => (window as any).__sockets.forEach((s: WebSocket) => s.close()));
    await page.waitForFunction(() => (window as any).__sockets.every((s: WebSocket) => s.readyState === WebSocket.CLOSED));
    await press("pause");
    await expect.poll(async () => (await playerNow(target.url)).state, { timeout: 5_000 }).toBe("pause");
    await freshMpd(target);
  });

  test("radios: Discover searches the directory through the server", async ({ page }) => {
    test.skip(!target.hasServer, "needs the server's /ws and the fake directory");
    await setFavourites(target.url, []);
    await gotoReady(page, `${target.url}/#/radios/discover`);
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
    test.skip(!target.hasServer, "needs the server's /ws and the fake directory");
    await setFavourites(target.url, []);
    await gotoReady(page, `${target.url}/#/radios/discover`);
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
    await field.fill("http://192." + "168.1.5/live");
    await expect(page.getByText("Local network addresses are refused.", { exact: true })).toBeVisible();
    await expect(page.getByRole("button", { name: /to favourites$/ })).toHaveCount(0);
    await field.fill("http://localhost:8000/live.mp3");
    await expect(page.getByText("Local network addresses are refused.", { exact: true })).toBeVisible();
    await page.getByRole("navigation", { name: /sections$/ }).getByRole("link", { name: "Favourites" }).click();
    await expect(page).toHaveURL(/#\/radios$/);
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
    await gotoReady(page, `${target.url}/#/radios/discover`);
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
    await gotoReady(page, `${target.url}/#/settings/radios`);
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
    await expectNoSeriousAxe(page);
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
});

test.describe(() => {
  test.use({ serviceWorkers: "block", viewport: { width: 390, height: 844 } });

  async function discover(page: Page, filters: (route: Route) => unknown) {
    await page.route("**/api/radio/filters", filters);
    await page.route("**/api/radio/search**", (r) => r.fulfill({ json: { hits: [], from_url: false } }));
    await gotoReady(page, `${target.url}/#/radios/discover`);
  }

  test("radios: a filter sheet opened before the lists arrive fills in", async ({ page }) => {
    let answer = () => {};
    const held = new Promise<void>((r) => (answer = r));
    await discover(page, async (r) => {
      await held;
      await r.fulfill({ json: LISTS });
    });
    await page.getByRole("button", { name: /^Country/ }).click();
    const sheet = page.getByRole("dialog", { name: "Country" });
    await expect(sheet.getByRole("status")).toHaveText("Loading…");
    answer();
    await expect(sheet.getByRole("button", { name: "Norway" })).toBeVisible();
  });

  test("radios: a directory that fails shows an error with Try again", async ({ page }) => {
    let down = true;
    await discover(page, (r) =>
      down ? r.fulfill({ status: 502, body: "the station directory did not answer" }) : r.fulfill({ json: LISTS }),
    );
    await page.getByRole("button", { name: /^Genre/ }).click();
    const sheet = page.getByRole("dialog", { name: "Genre" });
    await expect(sheet.getByRole("alert")).toContainText("did not answer");
    down = false;
    await sheet.getByRole("button", { name: "Try again" }).click();
    await expect(sheet.getByRole("button", { name: "jazz" })).toBeVisible();
  });

  test("radios: an empty filter list says so", async ({ page }) => {
    await discover(page, (r) => r.fulfill({ json: LISTS }));
    await page.getByRole("button", { name: /^Language/ }).click();
    const sheet = page.getByRole("dialog", { name: "Language" });
    await expect(sheet.getByRole("alert")).toContainText("listed no languages");
  });
});
