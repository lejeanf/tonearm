import { type Locator, type Page, expect, test } from "@playwright/test";
import { startServer } from "./start-server.mjs";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({ library: "untagged" });
});
test.afterAll(async () => {
  await target?.stop();
});

for (const [kind, album, track, artist] of [
  ["a tagged", "First Light", "Harbour", "The Example Band"],
  ["an untagged", "Home Recordings", "Launch Yourself", "Ada Mono"],
]) {
  test(`Now Playing leads to the album and the artist of ${kind} album`, async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD");
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${target.url}/#/music`);
    await page.getByRole("searchbox").fill(album);
    await page.locator('main a[href^="#/music/album/"]', { hasText: album }).first().click();
    const albumUrl = page.url();
    await page.locator("main button", { hasText: track }).first().click();
    const bar = page.getByRole("region", { name: "Now playing" });
    await expect(bar).toContainText(track);

    const dialog = page.getByRole("dialog", { name: "Player" });
    const open = async () => {
      await bar.locator(".np-open").click();
      await expect(dialog.locator(".p-title")).toHaveText(track);
    };
    await page.goto(`${target.url}/#/radios`);
    for (const link of [
      dialog.getByRole("link", { name: "Open album" }),
      dialog.locator(".p-sub").getByRole("link", { name: album }),
      dialog.getByRole("link", { name: "Show album" }),
    ]) {
      await open();
      await link.click();
      await expect(dialog).toHaveCount(0);
      await expect(page).toHaveURL(albumUrl);
    }
    await page.goBack();
    await expect(dialog).toBeVisible();
    await page.screenshot({ path: test.info().outputPath("player.png") });
    await dialog.getByRole("link", { name: artist, exact: true }).click();
    await expect(dialog).toHaveCount(0);
    await expect(page).toHaveURL(/#\/music\/artist\/\d+$/);
    await expect(page.locator("#page-title")).toHaveText(artist);
  });
}

for (const [via, link] of [
  ["Show album", (d: Locator) => d.getByRole("link", { name: "Show album" })],
  ["the cover", (d: Locator) => d.getByRole("link", { name: "Open album" })],
] as const) {
  test(`Back from an album opened with ${via} leads to its artist, then to the artists`, async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD");
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${target.url}/#/music`);
    await page.getByRole("searchbox").fill("First Light");
    await page.locator('main a[href^="#/music/album/"]', { hasText: "First Light" }).first().click();
    await page.locator("main button", { hasText: "Harbour" }).first().click();
    const bar = page.getByRole("region", { name: "Now playing" });
    await expect(bar).toContainText("Harbour");
    const dialog = page.getByRole("dialog", { name: "Player" });
    const back = page.locator("a.back");

    await page.goto(`${target.url}/#/radios`);
    await bar.locator(".np-open").click();
    await link(dialog).click();
    await expect(page).toHaveURL(/#\/music\/album\/\d+$/);
    await back.click();
    await expect(page).toHaveURL(/#\/music\/artist\/\d+$/);
    await expect(dialog).toHaveCount(0);
    await expect(page.locator("#page-title")).toHaveText("The Example Band");
    await back.click();
    await expect(page).toHaveURL(/#\/music\/artists$/);
    await expect(dialog).toHaveCount(0);
  });
}

test("Back from the artist opened in the player leads to the artists", async ({ page }) => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD");
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${target.url}/#/music`);
  await page.getByRole("searchbox").fill("First Light");
  await page.locator('main a[href^="#/music/album/"]', { hasText: "First Light" }).first().click();
  await page.locator("main button", { hasText: "Harbour" }).first().click();
  const bar = page.getByRole("region", { name: "Now playing" });
  await expect(bar).toContainText("Harbour");
  const dialog = page.getByRole("dialog", { name: "Player" });
  await page.goto(`${target.url}/#/radios`);
  await bar.locator(".np-open").click();
  await dialog.getByRole("link", { name: "The Example Band", exact: true }).click();
  await expect(page).toHaveURL(/#\/music\/artist\/\d+$/);
  await page.locator("a.back").click();
  await expect(page).toHaveURL(/#\/music\/artists$/);
  await expect(dialog).toHaveCount(0);
});

test.describe("the back arrow follows the pages, not the history", () => {
  test.skip(() => !target.hasPlayer, "needs the Tonearm server and the fake MPD");

  const ARTIST = /#\/music\/artist\/\d+$/;
  const ALBUM = /#\/music\/album\/\d+$/;
  const ARTISTS = /#\/music\/artists$/;

  async function openAlbum(page: Page) {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${target.url}/#/music/artists`);
    await page.locator("main a.row", { hasText: "The Example Band" }).click();
    await expect(page).toHaveURL(ARTIST);
    await page.locator("main a.tile", { hasText: "First Light" }).click();
    await expect(page).toHaveURL(ALBUM);
  }

  test("Show album of the album the player was opened from", async ({ page }) => {
    await openAlbum(page);
    await page.locator("main button", { hasText: "Harbour" }).first().click();
    const bar = page.getByRole("region", { name: "Now playing" });
    await expect(bar).toContainText("Harbour");
    await bar.locator(".np-open").click();
    const dialog = page.getByRole("dialog", { name: "Player" });
    await dialog.getByRole("link", { name: "Show album" }).click();
    await expect(page).toHaveURL(ALBUM);
    await expect(dialog).toHaveCount(0);
    await page.locator("a.back").click();
    await expect(page).toHaveURL(ARTIST);
    await expect(dialog).toHaveCount(0);
  });

  test("the artist link in the album header, then the arrow", async ({ page }) => {
    await openAlbum(page);
    await page.locator("main .htxt a.link", { hasText: "The Example Band" }).click();
    await expect(page).toHaveURL(ARTIST);
    await page.locator("a.back").click();
    await expect(page).toHaveURL(ARTISTS);
  });

  test("the browser's Back and Forward, then the arrow", async ({ page }) => {
    await openAlbum(page);
    await page.goBack();
    await expect(page).toHaveURL(ARTIST);
    await page.goForward();
    await expect(page).toHaveURL(ALBUM);
    await page.locator("a.back").click();
    await expect(page).toHaveURL(ARTIST);
    await page.locator("a.back").click();
    await expect(page).toHaveURL(ARTISTS);
    await expect(page.getByRole("dialog", { name: "Player" })).toHaveCount(0);
  });
});
