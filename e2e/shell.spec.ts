import { expect, test, type Page } from "@playwright/test";
import { SAMPLE, collectProblems, gotoReady, ready, useServer } from "./helpers";

const target = useServer(SAMPLE);

test.describe("connection", () => {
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

test.describe("shell", () => {
  test("loads without console errors or CSP violations", async ({ page }) => {
    test.skip(!target.hasServer, "static mode has no /ws, which logs a connection error");
    const problems = collectProblems(page);
    await gotoReady(page, target.url + "/");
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
    await ready(page);
    await expect(page.locator("nav.tabs a")).toHaveCount(4);
    await context.close();
  });
});

test.describe("chunks", () => {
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
    const problems = collectProblems(page);
    await page.goto(target.url + "/#/music/artists");
    await marked(page, "ta:prefetched");
    expect(await chunks(page, "ta:interactive")).toEqual(["music"]);
    expect(await chunks(page, "ta:tabs")).toEqual(["music", "pages", "player", "podcasts", "radios", "settings"]);
    const prefetched = ["covers", "duplicates", "music", "pages", "player", "podcasts", "radios", "requests", "settings", "tidy"];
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
    await expect(page.locator("#main p.err-msg")).toHaveAttribute("role", "alert");
    await expect(page.getByRole("button", { name: "Reload" })).toBeVisible();
    await page.locator("nav.tabs a", { hasText: "Settings" }).click();
    await expect(page.locator("#page-title")).toHaveText("Settings");
  });
});
