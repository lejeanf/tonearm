/**
 * Editing an album's tags from its page, on a real server: the titles that repeat the track
 * number and artist are offered as a certain fix, and what is typed is written after a look
 * at the changes, listed in Changes with Undo and logged. The fake MPD does not read the files
 * again, so the page's own lists stay as they were.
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
    audio: { "Adem/Unknown Album/01.flac": flac, "Adem/Unknown Album/02.flac": flac },
    env: { TONEARM_COVER_SOURCES: "false" },
    library: "titles",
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

test("titles are offered as a fix, and an album page edits its tags", async ({ page }) => {
  await page.goto(`${target.url}/#/music/tags`);
  const ready = page.getByRole("list", { name: "Ready to fix" });
  await expect(ready.getByRole("listitem").filter({ hasText: "Unknown Album" })).toContainText("replaces title");

  await page.goto(`${target.url}/#/music/artists`);
  await page.getByRole("link", { name: /Adem/ }).first().click();
  await page.getByRole("link", { name: /Unknown Album/ }).first().click();
  await page.getByRole("button", { name: "Edit tags" }).click();
  const editor = page.getByRole("region", { name: "Edit tags" });
  await expect(editor.getByLabel("Title of track 1")).toHaveValue("01 - ADEM - Warning Call");
  const save = editor.getByRole("button", { name: "Save" });
  await expect(save).toBeDisabled();
  await editor.getByLabel("Genre").fill("Folk");
  await editor.getByLabel("Title of track 1").fill("Warning Call");
  await editor.getByLabel("Number of track 1").fill("1");
  await expect(editor.getByText("4 changes")).toBeVisible();
  await axe(page);
  await save.click();
  const look = page.getByRole("dialog", { name: "Save these changes?" });
  await expect(look.getByRole("list", { name: "Changes to write" })).toContainText("01 - ADEM - Warning Call → Warning Call");
  await axe(page);
  await look.getByRole("button", { name: "Write tags" }).click();
  await expect(page.getByText("Tags saved.")).toBeVisible();
  await expect(editor).toHaveCount(0, { timeout: 15_000 });

  await page.goto(`${target.url}/#/music/tags`);
  await page.getByRole("button", { name: "Changes" }).click();
  const change = page.getByRole("list", { name: "Changes" }).getByRole("listitem").filter({ hasText: "Edit: Adem" });
  await expect(change).toContainText("2 files");
  await change.getByRole("button", { name: "Undo" }).click();
  await page.getByRole("dialog", { name: "Please confirm" }).getByRole("button", { name: "Undo" }).click();
  await expect(change).toContainText("undone");

  await page.goto(`${target.url}/#/settings/activity`);
  await expect(page.getByRole("list", { name: "Today" })).toContainText("Wrote tags in 2 files: Edit: Adem · Unknown Album");
});
