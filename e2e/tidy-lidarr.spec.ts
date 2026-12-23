import { expect, test } from "@playwright/test";
import { expectNoSeriousAxe, gotoReady, useServer } from "./helpers";
import { launchFakeLidarr } from "./fake-lidarr.mjs";

const HELD = "Old Name/Winter Songs/01 Frost.flac";
const BLOCKED = "Old Name/Loose Tracks/Thaw.flac";
const FREE = "Sample Quartet/Night Trains/01 Platform.flac";

let lidarr: Awaited<ReturnType<typeof launchFakeLidarr>>;
const target = useServer(
  async () => {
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
    return {
      music: [HELD, BLOCKED, FREE],
      env: { TONEARM_COVER_SOURCES: "false" },
      library: "managed",
    };
  },
  { needs: "player" },
);
test.afterAll(async () => {
  await lidarr?.stop();
});

test("renaming waits for Lidarr, and a blocked album holds only its artist folder", async ({ page }) => {
  await gotoReady(page, `${target.url}/#/settings/requests`);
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
  await expectNoSeriousAxe(page);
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
  await expectNoSeriousAxe(page);

  await problems.getByRole("button", { name: "Fix tags: Old Name/Loose Tracks" }).click();
  await expect(page.getByRole("button", { name: "Details: Loose Tracks" })).toHaveAttribute("aria-expanded", "true");
});
