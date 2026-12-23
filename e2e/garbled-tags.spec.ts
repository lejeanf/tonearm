import { expect, test } from "@playwright/test";
import { expectNoSeriousAxe, useServer } from "./helpers";

const flac = Buffer.concat([
  Buffer.from("fLaC"),
  Buffer.from([0x80, 0, 0, 34, 0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0x01, 0xf4, 0x00, 0xf0, 0, 0, 0, 0]),
  Buffer.alloc(16),
  Buffer.from([0xff, 0xf8, 0xc4, 0x08]),
  Buffer.alloc(64),
]);

const target = useServer({
  audio: Object.fromEntries(
    ["Piet Stevens/Warm Rooms", "Unknown/Half Gone"].flatMap((dir) => ["01", "02"].map((n) => [`${dir}/${n}.flac`, flac])),
  ),
  env: { TONEARM_COVER_SOURCES: "false" },
  library: "garbled",
}, { needs: "player" });

test("garbled text is read back when all of it can be, and listed when it cannot", async ({ page }) => {
  await page.goto(`${target.url}/#/music/tags`);
  const ready = page.getByRole("list", { name: "Ready to fix" });
  await expect(ready.getByRole("listitem")).toHaveCount(1);
  await expect(ready).toContainText("replaces album, album artist, artist");
  await expect(page.getByRole("list", { name: "Needs you" })).toContainText("garbled text");
  await expectNoSeriousAxe(page);

  await page.getByRole("button", { name: "Fix 1 album", exact: true }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await confirm.getByRole("button", { name: "Write tags" }).click();

  await page.getByRole("button", { name: "Changes" }).click();
  const change = page.getByRole("list", { name: "Changes" }).getByRole("listitem").first();
  await expect(change).toContainText("2 files");
  await change.getByRole("button", { name: "Undo" }).click();
  await page.getByRole("dialog", { name: "Please confirm" }).getByRole("button", { name: "Undo" }).click();
  await expect(change).toContainText("undone");

  await page.goto(`${target.url}/#/settings/activity`);
  await expect(page.getByRole("list", { name: "Today" })).toContainText("Wrote tags in 2 tracks");
});
