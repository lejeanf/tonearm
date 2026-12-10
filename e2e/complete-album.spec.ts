/**
 * Find the rest of an album, on a real server against the fake Lidarr and MusicBrainz
 * (fake-lidarr.mjs) and the fake MPD's `duplicates` library, where "Best Of" holds one track:
 * the album page offers to find the rest, the page lists the release's five tracks with the one
 * you have, and "Request the full album" sends the request. The fake knows "Best Of" by The
 * Example Band: one official release of five tracks, found only when searched by name. An album Lidarr cannot find offers
 * a search in Requests instead. Needs the Tonearm binary (TONEARM_BIN).
 */
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { launchFakeLidarr } from "./fake-lidarr.mjs";
import { startServer } from "./start-server.mjs";

let target: Awaited<ReturnType<typeof startServer>>;
let lidarr: Awaited<ReturnType<typeof launchFakeLidarr>>;
test.describe.configure({ mode: "serial" });
test.beforeAll(async () => {
  lidarr = await launchFakeLidarr();
  const settings = { "discover.similar": "off", "discover.related": "off" };
  target = await startServer({
    library: "duplicates",
    env: { TONEARM_MUSICBRAINZ_URL: lidarr.url },
    files: { "settings.json": JSON.stringify(settings) },
  });
});
test.afterAll(async () => {
  await target?.stop();
  await lidarr?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasServer, "needs the Tonearm server (TONEARM_BIN)");
});

async function connect(page: Page) {
  await page.goto(`${target.url}/#/settings/requests`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  const field = page.getByLabel("Address");
  await field.fill(lidarr.url);
  await field.press("Enter");
  if (await page.getByRole("button", { name: "Add key" }).isVisible()) {
    await page.getByRole("button", { name: "Add key" }).click();
    await page.getByLabel("Lidarr API key").fill("0123456789abcdef0123456789abcdef");
    await page.getByRole("button", { name: "Done" }).click();
  }
  await expect(page.getByRole("button", { name: "Test connection" })).toBeEnabled();
}

async function openAlbum(page: Page, album: string) {
  await page.goto(`${target.url}/#/music`);
  await page.getByRole("searchbox").fill(album);
  await page.locator('main a[href^="#/music/album/"]', { hasText: album }).first().click();
  await expect(page.getByRole("heading", { level: 2, name: album })).toBeVisible();
  return Number(new URL(page.url()).hash.split("/").pop());
}

async function axe(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

test("complete: a one-track album lists the release's tracks and requests the whole album", async ({ page }) => {
  await connect(page);
  await openAlbum(page, "Night Trains");
  await expect(page.getByRole("link", { name: "Find the rest" })).toHaveCount(0);
  await openAlbum(page, "Best Of");
  await expect(page.getByText("Only 1 track here")).toBeVisible();
  await page.getByRole("link", { name: "Find the rest" }).click();
  await expect(page).toHaveURL(/#\/music\/requests\/complete\/\d+$/);
  const tracks = page.getByRole("list", { name: "Tracks of the release" });
  await expect(tracks.getByRole("listitem")).toHaveCount(5);
  await expect(page.getByText("You have 1 of 5 tracks: 4 missing.")).toBeVisible();
  const mine = tracks.getByRole("listitem").filter({ hasText: "You have it" });
  await expect(mine).toHaveCount(1);
  await expect(mine).toContainText("Paper Moon (Remastered 2011)");
  await expect(page.getByText("Found by artist and title")).toBeVisible();
  await axe(page);
  await page.getByRole("button", { name: "Request the full album" }).click();
  await expect(page.getByRole("link", { name: /Requested/ })).toBeVisible();
  await page.getByRole("link", { name: /Requested/ }).click();
  const progress = page.getByRole("region", { name: "In progress" });
  await expect(progress.getByText("Best Of", { exact: false })).toBeVisible();
});

test("complete: an album Lidarr cannot find offers a search in Requests", async ({ page }) => {
  await connect(page);
  const id = await openAlbum(page, "Night Trains");
  await expect(page.getByRole("link", { name: "Find the rest" })).toHaveCount(0);
  await page.goto(`${target.url}/#/music/requests/complete/${id}`);
  await expect(page.getByText("Not sure which release this is")).toBeVisible();
  await expect(page.getByText("Lidarr found no release with this artist and title")).toBeVisible();
  await axe(page);
  await page.getByRole("button", { name: "Search Requests" }).click();
  await expect(page).toHaveURL(/#\/music\/requests$/);
  await expect(page.getByRole("searchbox").first()).toHaveValue("Sample Quartet Night Trains");
});
