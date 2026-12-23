import { expect, test } from "@playwright/test";
import { useServer } from "./helpers";

const MAIN = "The Example Band/First Light/01 Opening.flac";
const DOWNLOAD = "Downloads/The Example Band/First Light/01 Opening.flac";

const target = useServer({
  library: "duplicates",
  env: { TONEARM_COVER_SOURCES: "false" },
  audio: {
    [MAIN]: Buffer.from("same audio"),
    [DOWNLOAD]: Buffer.from("same audio"),
    "The Example Band/First Light/03 Paper Moon.flac": Buffer.from("the original"),
    "The Example Band/Best Of/03 Paper Moon.mp3": Buffer.from("a remaster"),
  },
}, { needs: "player" });

test("set aside and a restore from the trash are logged with their files", async ({ page }) => {
  await page.goto(`${target.url}/#/music/duplicates`);
  await page.getByRole("button", { name: /^Set aside 1 exact copy/ }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Move to trash" }).click();
  await expect(page.getByRole("status").filter({ hasText: "1 of 1 set aside" })).toBeVisible();
  await page.getByRole("link", { name: "Open the trash" }).click();
  await page.getByRole("button", { name: "Restore Opening" }).click();
  await expect(page.getByText("The trash is empty.")).toBeVisible();

  await page.goto(`${target.url}/#/settings/activity`);
  for (const message of ["Duplicates: 1 of 1 set aside", "Restored The Example Band \u2013 Opening from the trash"]) {
    const entry = page.getByRole("listitem").filter({ hasText: message });
    await expect(entry).toHaveCount(1);
    await expect(entry.getByText(DOWNLOAD)).toBeHidden();
    await entry.getByText("1 file", { exact: true }).click();
    await expect(entry.getByText(DOWNLOAD)).toBeVisible();
  }
});
