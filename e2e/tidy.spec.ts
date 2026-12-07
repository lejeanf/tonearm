/**
 * Tags & names on a real server and the fake MPD's demo library: albums with something to
 * fix are listed, and the rename dry run shows before and after without touching a file.
 *
 * Online lookups are off (TONEARM_COVER_SOURCES=false). Needs TONEARM_BIN and
 * TONEARM_FAKE_MPD.
 */
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

const FILE = "Sample Quartet/Night Trains/01 Platform.flac";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({
    music: [FILE],
    env: { TONEARM_COVER_SOURCES: "false" },
    library: "demo",
  });
});
test.afterAll(async () => {
  await target?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD (TONEARM_BIN, TONEARM_FAKE_MPD)");
});

async function open(page: Page) {
  await page.goto(`${target.url}/#/music/tags`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
}

async function axe(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

test("albums with missing tags are listed and open a sheet", async ({ page }) => {
  await open(page);
  await expect(page.getByText("albums to fix")).toBeVisible();
  const row = page.getByRole("button", { name: /Night Trains.*Sample Quartet/ });
  await expect(row).toContainText("No MusicBrainz id");
  await axe(page);
  await row.click();
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByText("Sample Quartet/Night Trains", { exact: false }).first()).toBeVisible();
  await expect(sheet.getByRole("button", { name: /Look up/ })).toHaveCount(0);
  await axe(page);
});

test("the dry run shows every rename and changes nothing", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "File names" }).click();
  await expect(page.getByText(/\d+ files to rename/)).toBeVisible();
  const first = page.locator("ul.names li", { hasText: FILE });
  await expect(first).toContainText(/→ Sample Quartet\/(\d{4} - )?Night Trains\/01 - Platform\.flac/);
  await expect(page.getByText("nothing in your music files is changed")).toBeVisible();
  await axe(page);
  expect(target.musicFile(FILE)).toBe(true);
});
