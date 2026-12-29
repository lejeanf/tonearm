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
    ["2004 - Loud Hall", "2008 - Slow River", "2008 - Tin Roof", "2008 - Last Bus"].map((dir) => [`!!!/${dir}/01.flac`, flac]),
  ),
  env: { TONEARM_COVER_SOURCES: "false" },
  library: "swapped",
}, { needs: "player" });

test("a missing album artist is ready to fix, but not from tags whose title and album are swapped", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${target.url}/#/music/tags`);
  const ready = page.getByRole("list", { name: "Ready to fix" });
  await expect(ready.getByRole("listitem")).toHaveCount(1);
  await expect(ready).toContainText("Loud Hall");
  await expect(ready).toContainText("adds album artist");
  await expect(page.getByRole("list", { name: "Needs you" }).getByRole("listitem")).toHaveCount(3);

  await page.getByRole("button", { name: "Details: Loud Hall" }).click();
  await expect(ready).toContainText("Album artist from the tracks and folder");
  await expect(page.getByRole("button", { name: "Write: Loud Hall" })).toBeEnabled();
  await expectNoSeriousAxe(page);

  await page.getByRole("button", { name: "Fix 1 album", exact: true }).click();
  await page.getByRole("dialog", { name: "Please confirm" }).getByRole("button", { name: "Write tags" }).click();
  await page.getByRole("button", { name: "Changes" }).click();
  await expect(page.getByRole("list", { name: "Changes" }).getByRole("listitem").first()).toContainText("1 file");
});
