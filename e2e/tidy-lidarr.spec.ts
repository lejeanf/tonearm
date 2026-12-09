/**
 * Renaming with Lidarr, on a real server against a fake Lidarr: renaming waits until Lidarr
 * names files the same way, and an artist folder it manages that has an album which cannot be
 * renamed yet is left alone while everything else is renamed.
 *
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
 */
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { launchFakeLidarr } from "./fake-lidarr.mjs";
import { startServer } from "./start-server.mjs";

const HELD = "Old Name/Winter Songs/01 Frost.flac";
const BLOCKED = "Old Name/Loose Tracks/Thaw.flac";
const FREE = "Sample Quartet/Night Trains/01 Platform.flac";

let target: Awaited<ReturnType<typeof startServer>>;
let lidarr: Awaited<ReturnType<typeof launchFakeLidarr>>;
test.beforeAll(async () => {
  lidarr = await launchFakeLidarr({
    folders: ["Old Name"],
    naming: {
      id: 1,
      renameTracks: false,
      replaceIllegalCharacters: true,
      colonReplacementFormat: 4,
      artistFolderFormat: "{Artist Name}",
      standardTrackFormat: "{Release Year} - {Album Title}/{track:00} - {Track Title}",
      multiDiscTrackFormat: "{Release Year} - {Album Title}/{medium:0}-{track:00} - {Track Title}",
    },
  });
  target = await startServer({
    music: [HELD, BLOCKED, FREE],
    env: { TONEARM_COVER_SOURCES: "false" },
    library: "managed",
  });
});
test.afterAll(async () => {
  await target?.stop();
  await lidarr?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD (TONEARM_BIN, TONEARM_FAKE_MPD)");
});

async function axe(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

test("renaming waits for Lidarr, and a blocked album holds only its artist folder", async ({ page }) => {
  await page.goto(`${target.url}/#/settings/requests`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  await page.getByLabel("Address").fill(lidarr.url);
  await page.getByLabel("Address").press("Enter");
  await page.getByRole("button", { name: "Add key" }).click();
  await page.getByLabel("Lidarr API key").fill("0123456789abcdef0123456789abcdef");
  await page.getByRole("button", { name: "Done" }).click();
  await expect(page.getByRole("button", { name: "Test connection" })).toBeEnabled();

  await page.goto(`${target.url}/#/music/tags`);
  await page.getByRole("button", { name: "File names" }).click();
  const notice = page.getByRole("region", { name: "Lidarr's naming" });
  await expect(notice).toContainText("Lidarr would name new downloads differently");
  const all = page.getByRole("button", { name: "Rename all" });
  await expect(all).toBeDisabled();
  await notice.getByRole("button", { name: "Show differences" }).click();
  await expect(notice.getByRole("table", { name: "Differences" })).toContainText("Rename tracks");
  await axe(page);
  await notice.getByRole("button", { name: "Apply to Lidarr" }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await confirm.getByRole("button", { name: "Apply to Lidarr" }).click();
  await expect(notice).toHaveCount(0);

  await all.click();
  await confirm.getByRole("button", { name: "Rename" }).click();
  await expect.poll(() => target.musicFile(FREE)).toBe(false);
  await expect(page.getByText("1 artist folder waits for tags")).toBeVisible();
  expect(target.musicFile(HELD)).toBe(true);
  expect(target.musicFile(BLOCKED)).toBe(true);
  const problems = page.getByRole("list", { name: "Problems" });
  await expect(problems).toContainText("Old Name/Loose Tracks: tracks without a number");
  await axe(page);

  await problems.getByRole("button", { name: "Fix tags: Old Name/Loose Tracks" }).click();
  await expect(page.getByRole("button", { name: "Details: Loose Tracks" })).toHaveAttribute("aria-expanded", "true");
});
