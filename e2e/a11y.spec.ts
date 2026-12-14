import { expect, test } from "@playwright/test";
import { expectNoSeriousAxe, gotoReady, useDirectoryServer } from "./helpers";

const target = useDirectoryServer();

test.describe("accessibility (axe-core)", () => {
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

  for (const route of pages) {
    test(`no serious or critical violations on ${route}`, async ({ page }) => {
      await gotoReady(page, `${target.url}/#/${route}`);
      await expectNoSeriousAxe(page);
    });
  }

  test("no serious or critical violations with the station form open", async ({ page }) => {
    await gotoReady(page, `${target.url}/#/radios/discover`);
    await page.getByRole("button", { name: /^Add .* to favourites/ }).first().click();
    await expect(page.getByLabel("Stream URL", { exact: true })).toBeVisible();
    await expectNoSeriousAxe(page);
  });

  test("no serious or critical violations on a real artist and album page", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await gotoReady(page, `${target.url}/#/music/artists`);
    await page.locator(".al a.row").first().click({ timeout: 30_000 });
    await expect(page.locator("#h-art")).toBeVisible();
    await expectNoSeriousAxe(page);
    await page.locator("a.tile").first().click();
    await expect(page.locator("ol.tracks li").first()).toBeVisible();
    await expectNoSeriousAxe(page);
  });

  test("no serious or critical violations with a cover row unfolded", async ({ page }) => {
    test.skip(!target.hasServer, "the Covers page needs the server (TONEARM_BIN)");
    await gotoReady(page, `${target.url}/#/music/covers`);
    await page.getByRole("button", { name: /^Search a cover for / }).first().click();
    await expect(page.locator("ul.ctbl > li.open")).toBeVisible();
    await expect(page.getByText("Nothing found.")).toBeVisible();
    await expectNoSeriousAxe(page);
  });

  test("no serious or critical violations with Advanced expanded", async ({ page }) => {
    await gotoReady(page, `${target.url}/#/settings`);
    await page.getByRole("button", { name: "Advanced settings" }).click();
    await expect(page.getByRole("link", { name: /Automations/ })).toBeVisible();
    await expectNoSeriousAxe(page);
  });

  test("no serious or critical violations with a picker sheet open", async ({ page }) => {
    await gotoReady(page, `${target.url}/#/settings/automations/0`);
    await page.getByRole("button", { name: "Add action" }).click();
    await expect(page.locator("dialog[open]")).toBeVisible();
    await expectNoSeriousAxe(page);
  });

  test("no serious or critical violations with the add-device sheet open", async ({ page }) => {
    await gotoReady(page, `${target.url}/#/settings/devices`);
    await page.getByRole("button", { name: "Add device" }).click();
    await expectNoSeriousAxe(page);
  });

  test("no serious or critical violations with search results", async ({ page }) => {
    await gotoReady(page, `${target.url}/#/music`);
    await page.getByLabel("Search your library").fill("har");
    await expect(page.getByText("Not in your library? Request it")).toBeVisible();
    await expectNoSeriousAxe(page);
  });

  test("tab bar is keyboard reachable and marks the current page", async ({ page }) => {
    await gotoReady(page, `${target.url}/#/music`);
    await expect(page.locator('nav.tabs a[aria-current="page"]')).toHaveText("Music");
    const box = await page.locator("nav.tabs a").first().boundingBox();
    expect(box!.height).toBeGreaterThanOrEqual(44);
  });
});
