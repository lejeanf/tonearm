/**
 * Duplicates actions in the Activity log, on a real server: setting a copy aside and putting
 * it back each leave one entry, whose files unfold.
 *
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
 */
import { expect, test } from "@playwright/test";
import { startServer } from "./start-server.mjs";

const MAIN = "The Example Band/First Light/01 Opening.flac";
const DOWNLOAD = "Downloads/The Example Band/First Light/01 Opening.flac";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({
    library: "duplicates",
    env: { TONEARM_COVER_SOURCES: "false" },
    audio: {
      [MAIN]: Buffer.from("same audio"),
      [DOWNLOAD]: Buffer.from("same audio"),
      "The Example Band/First Light/03 Paper Moon.flac": Buffer.from("the original"),
      "The Example Band/Best Of/03 Paper Moon.mp3": Buffer.from("a remaster"),
    },
  });
});
test.afterAll(async () => {
  await target?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD (TONEARM_BIN, TONEARM_FAKE_MPD)");
});

test("set aside and put back are logged with their files", async ({ page }) => {
  await page.goto(`${target.url}/#/music/duplicates`);
  await page.getByRole("button", { name: /^Set aside 1 exact copy/ }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Set aside" }).click();
  await expect(page.getByRole("status").filter({ hasText: "Set aside 1 file" })).toBeVisible();
  await page.getByRole("button", { name: "Set aside", exact: true }).click();
  await page.getByRole("checkbox", { name: /Opening/ }).check();
  await page.getByRole("button", { name: /^Put back/ }).first().click();
  await expect(page.getByRole("status").filter({ hasText: "Put back 1 file" })).toBeVisible();

  await page.goto(`${target.url}/#/settings/activity`);
  for (const message of ["Set aside 1 file", "Put back 1 file"]) {
    const entry = page.getByRole("listitem").filter({ hasText: message });
    await expect(entry).toHaveCount(1);
    await expect(entry.getByText(DOWNLOAD)).toBeHidden();
    await entry.getByText("1 file", { exact: true }).click();
    await expect(entry.getByText(DOWNLOAD)).toBeVisible();
  }
});
