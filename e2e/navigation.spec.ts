import { expect, test } from "@playwright/test";
import { SAMPLE, gotoReady, useServer } from "./helpers";

const target = useServer(SAMPLE);

test.describe("music navigation (sample data)", () => {
  test("segments, search to request, and back", async ({ page }) => {
    await gotoReady(page, `${target.url}/#/music`);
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
    await gotoReady(page, `${target.url}/#/settings`);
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
    await gotoReady(page, `${target.url}/#/music`);
    const field = page.getByRole("searchbox");
    await field.fill("harbour");
    const y = (await field.boundingBox())!.y;
    await page.getByRole("navigation", { name: /sections$/ }).getByRole("link", { name: "Requests" }).click();
    await expect(field).toHaveValue("harbour");
    expect((await field.boundingBox())!.y).toBe(y);
    await expect(field).toHaveAttribute("placeholder", /request/);
  });

  test("requests: without Lidarr there is an empty state that leads to its settings, and no sample data", async ({ page }) => {
    await gotoReady(page, `${target.url}/#/music/requests`);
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
    await gotoReady(page, `${target.url}/#/settings/updates`);
    const card = page.getByRole("region", { name: "Installed version" });
    await expect(card.getByRole("heading")).toHaveText(/^(Tonearm \d+\.\d+\.\d+|Development build)/);
    await expect(page.getByText("No releases yet")).toBeVisible();
    await expect(page.getByText("0.7.0")).toHaveCount(0);
    await expect(page.locator(".pill")).toHaveCount(0);
    for (const view of ["music", "music/playlists", "music/requests", "settings/library", "settings/cover-sources"]) {
      await page.goto(`${target.url}/#/${view}`);
      await expect(page.locator(".pill")).toHaveCount(0);
    }
  });

  test("queue: play from here moves tracks to the history", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await gotoReady(page, `${target.url}/#/queue`);
    await expect(page.locator("li.split")).toHaveCount(8);
    await page.locator("li.split > .row").nth(2).click();
    await expect(page.getByRole("button", { name: /^History · 2/ })).toBeVisible();
    await expect(page.locator("li.split")).toHaveCount(5);
  });

  test("the player opens over the page, shows the track and closes back to it", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await gotoReady(page, `${target.url}/#/music`);
    await page.goto(`${target.url}/#/queue`);
    await page.locator("li.split > .row").first().click();
    await page.goto(`${target.url}/#/music`);
    await page.locator("a.np-open").click();
    const dialog = page.getByRole("dialog", { name: "Player" });
    await expect(dialog).toBeVisible();
    await expect(dialog.locator(".p-title")).not.toBeEmpty();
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
    await gotoReady(page, `${target.url}/#/music`);
    await page.locator("a.np-open").click();
    await expect(page.getByRole("dialog", { name: "Player" })).toBeVisible();
    await page.getByRole("button", { name: "Close player" }).click();
    await expect(page.getByRole("searchbox")).toBeVisible();
  });

  test("a thin banner shows while the player is away and goes when it is back", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await gotoReady(page, `${target.url}/#/music`);
    await expect(page.locator(".np-banner")).toHaveCount(0);
    await target.stopMpd();
    await expect(page.locator(".np-banner")).toContainText(/Reconnecting to player/, { timeout: 10000 });
    await target.startMpd();
    await expect(page.locator(".np-banner")).toHaveCount(0, { timeout: 15000 });
  });

  test("a deep link has a Back button that goes to the parent page", async ({ page }) => {
    await gotoReady(page, `${target.url}/#/settings/playback`);
    await page.locator("a.back").click();
    await expect(page).toHaveURL(/#\/settings$/);
  });

  test("without a room, Settings shows the player's volume instead of the room's dials", async ({ page }) => {
    await gotoReady(page, `${target.url}/#/settings`);
    await expect(page.getByRole("slider", { name: "Volume" })).toBeVisible();
    await expect(page.getByRole("slider", { name: "Monitors" })).toHaveCount(0);
  });
});
