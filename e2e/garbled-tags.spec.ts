/**
 * Tags that are UTF-16 read in the wrong byte order, on a real server: the album that reads
 * back is Ready to fix and is written after a look, with Undo in Changes and a line in the
 * Activity log; the one that does not is listed but left alone.
 *
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
 */
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

/** The smallest FLAC file that can be tagged: a stream header and one frame. */
const flac = Buffer.concat([
  Buffer.from("fLaC"),
  Buffer.from([0x80, 0, 0, 34, 0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0x01, 0xf4, 0x00, 0xf0, 0, 0, 0, 0]),
  Buffer.alloc(16),
  Buffer.from([0xff, 0xf8, 0xc4, 0x08]),
  Buffer.alloc(64),
]);

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({
    audio: Object.fromEntries(
      ["Piet Stevens/Warm Rooms", "Unknown/Half Gone"].flatMap((dir) => ["01", "02"].map((n) => [`${dir}/${n}.flac`, flac])),
    ),
    env: { TONEARM_COVER_SOURCES: "false" },
    library: "garbled",
  });
});
test.afterAll(async () => {
  await target?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD (TONEARM_BIN, TONEARM_FAKE_MPD)");
});

async function axe(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

test("garbled text is read back when all of it can be, and listed when it cannot", async ({ page }) => {
  await page.goto(`${target.url}/#/music/tags`);
  const ready = page.getByRole("list", { name: "Ready to fix" });
  await expect(ready.getByRole("listitem")).toHaveCount(1);
  await expect(ready).toContainText("replaces album, album artist, artist");
  await expect(page.getByRole("list", { name: "Needs you" })).toContainText("garbled text");
  await axe(page);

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
