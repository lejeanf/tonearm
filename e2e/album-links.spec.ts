import { expect, test } from "@playwright/test";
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
