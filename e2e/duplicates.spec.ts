/**
 * Duplicates on a real server and the fake MPD's `duplicates` library: the songs with copies
 * are listed, two copies are compared and one is flagged, and an exact copy is set aside,
 * put back, and deleted for good. The files are a few bytes: the two copies of "Opening" are
 * the same bytes (exact copies), the two of "Paper Moon" are not.
 *
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
 */
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

const MAIN = "The Example Band/First Light/01 Opening.flac";
const DOWNLOAD = "Downloads/The Example Band/First Light/01 Opening.flac";
const ASIDE = `.tonearm-removed/${DOWNLOAD}`;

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

async function open(page: Page) {
  await page.goto(`${target.url}/#/music/duplicates`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  await expect(page.getByText("2 songs with copies")).toBeVisible();
}

async function axe(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

test("songs with copies are listed, exact copies apart from those to compare", async ({ page }) => {
  await open(page);
  const songs = page.getByRole("list", { name: "Songs with copies" });
  const opening = songs.getByRole("listitem").filter({ hasText: "Opening" });
  await expect(opening.locator(".c-meta").nth(0)).toContainText("The Example Band/First Light");
  await expect(opening.locator(".c-meta").nth(1)).toContainText("1 exact copy");
  await expect(opening.locator(".c-meta").nth(1)).toContainText("Downloads/The Example Band/First Light");
  await expect(page.getByRole("button", { name: /^Paper Moon · The Example Band/ })).toContainText("compare");
  await page.getByRole("button", { name: "Copies of Opening" }).click();
  await expect(opening.locator("li.keep")).toContainText(MAIN);
  await expect(opening.locator("li.goes")).toContainText(DOWNLOAD);
  await axe(page);
});

test("on a phone the row says under the title what is kept and what goes", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 760 });
  await open(page);
  const row = page.getByRole("button", { name: /^Opening · The Example Band/ });
  await expect(row.locator(".c-found")).toBeVisible();
  await expect(row.locator(".c-found")).toContainText("1 exact copy");
  await expect(page.locator(".ctr .c-meta").first()).toBeHidden();
});

test("two copies are compared and the one not kept is flagged, then unflagged", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: /^Paper Moon · The Example Band/ }).click();
  const sheet = page.getByRole("dialog", { name: "Compare copies" });
  await expect(sheet.getByRole("radio")).toHaveCount(2);
  await expect(sheet.getByRole("radio").nth(1)).toBeChecked();
  await expect(sheet.getByRole("button", { name: /^Play the copy in/ })).toHaveCount(2);
  await expect(sheet).toContainText("1 of 1 to compare");
  await expect(sheet.getByRole("button", { name: "Skip" })).toHaveCount(0);
  await expect(sheet.locator(".dup-seek")).toHaveCount(0);
  await sheet.getByRole("button", { name: /^Play the copy in/ }).first().click();
  await expect(sheet.locator("li.copy.on .dup-seek [role=slider]")).toBeVisible();
  await expect(sheet.locator(".dup-seek")).toHaveCount(1);
  await axe(page);
  await sheet.getByRole("button", { name: "Keep this one, flag the others" }).click();
  await expect(page.getByText("1 song with copies")).toBeVisible();
  await page.getByRole("button", { name: "Flagged", exact: true }).click();
  const row = page.locator("li", { hasText: "Paper Moon (Remastered 2011)" });
  await expect(row).toContainText("The Example Band/Best Of/03 Paper Moon.mp3");
  await row.getByRole("button", { name: "Unflag" }).click();
  await expect(page.getByText("No copy is flagged.")).toBeVisible();
});

test("the list sorts by artist or album, and Fix decides the ticked songs after one confirmation", async ({ page }) => {
  await open(page);
  const songs = page.getByRole("list", { name: "Songs with copies" });
  await expect(songs.getByRole("listitem").first()).toContainText("Opening");
  await page.getByLabel("Sort by").selectOption("Album");
  await expect(songs.getByRole("listitem")).toHaveCount(2);
  await expect(songs.getByRole("listitem").first()).toContainText("First Light ·");

  await page.getByRole("checkbox", { name: "Select Opening" }).check();
  const bar = page.getByRole("region", { name: "Selection" });
  await expect(bar).toContainText("1 selected");
  await page.getByRole("checkbox", { name: "Select every song listed" }).check();
  await expect(bar).toContainText("2 selected");
  await axe(page);
  await bar.getByRole("button", { name: "Fix 2" }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await expect(confirm).toContainText("Fix 2 songs?");
  await expect(confirm).toContainText("1 exact copy is moved to the hidden .tonearm-removed folder");
  await expect(confirm).toContainText("1 other copy is flagged");
  expect(target.musicFile(DOWNLOAD)).toBe(true);
  await confirm.getByRole("button", { name: "Fix", exact: true }).click();
  await expect.poll(() => target.musicFile(ASIDE)).toBe(true);
  expect(target.musicFile(MAIN)).toBe(true);
  await expect(page.getByRole("status").filter({ hasText: "Set aside 1 file" })).toBeVisible({ timeout: 30_000 });
  await expect(page.getByText("1 song with copies")).toBeVisible();
  await expect(songs).not.toContainText("Paper Moon");
  await expect(bar).toContainText("1 selected");

  await page.getByRole("button", { name: "Flagged", exact: true }).click();
  await page.locator("li", { hasText: "Paper Moon" }).getByRole("button", { name: "Unflag" }).click();
  await expect(page.getByText("No copy is flagged.")).toBeVisible();
  await page.getByRole("button", { name: "Set aside", exact: true }).click();
  await page.locator("li", { hasText: DOWNLOAD }).getByRole("button", { name: "Put back" }).click();
  await expect.poll(() => target.musicFile(DOWNLOAD)).toBe(true);
  await page.getByRole("button", { name: "To review" }).click();
  await expect(page.getByText("2 songs with copies")).toBeVisible();
});

test("a running set-aside shows how far it is, with Stop, and locks the other buttons", async ({ page }) => {
  let stopped = false;
  await page.route("**/api/duplicates/stop", (route) => {
    stopped = true;
    return route.fulfill({ status: 204 });
  });
  await page.route("**/api/duplicates", async (route) => {
    const overview = await (await route.fetch()).json();
    overview.job = {
      running: true,
      what: "Setting aside",
      done: 34,
      total: 1200,
      current: DOWNLOAD,
      moved: 33,
      errors: 1,
      stoppable: true,
      stopping: stopped,
    };
    await route.fulfill({ json: overview });
  });
  await open(page);
  const card = page.getByRole("region", { name: "Progress" });
  await expect(card).toContainText("Setting aside 34 of 1,200…");
  await expect(card).toContainText(`${DOWNLOAD} · 1 failed`);
  await expect(page.getByRole("button", { name: /^Set aside 1 exact copy/ })).toBeDisabled();
  await axe(page);
  await card.getByRole("button", { name: "Stop" }).click();
  await expect(card).toContainText("Stopping after this file…");
  await expect(card.getByRole("button", { name: "Stop" })).toBeDisabled();
  expect(stopped).toBe(true);
});

test("an exact copy is set aside after a confirmation, put back, and deleted for good", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: /^Set aside 1 exact copy/ }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await expect(confirm).toContainText(".tonearm-removed");
  await confirm.getByRole("button", { name: "Cancel" }).click();
  expect(target.musicFile(DOWNLOAD)).toBe(true);

  await page.getByRole("button", { name: /^Set aside 1 exact copy/ }).click();
  await confirm.getByRole("button", { name: "Set aside" }).click();
  await expect.poll(() => target.musicFile(DOWNLOAD)).toBe(false);
  expect(target.musicFile(ASIDE)).toBe(true);
  expect(target.musicFile(MAIN)).toBe(true);
  await expect(page.getByRole("status").filter({ hasText: "Set aside 1 file" })).toBeVisible();

  await page.getByRole("button", { name: "Set aside", exact: true }).click();
  await expect(page.getByRole("region", { name: "Selection" })).toHaveCount(0);
  await page.getByRole("checkbox", { name: "Select every copy listed" }).check();
  await expect(page.getByRole("checkbox", { name: `Select ${DOWNLOAD}` })).toBeChecked();
  await expect(page.getByRole("region", { name: "Selection" })).toContainText("1 selected");
  await page.getByRole("checkbox", { name: "Select every copy listed" }).uncheck();
  await expect(page.getByRole("region", { name: "Selection" })).toHaveCount(0);
  await page.getByRole("checkbox", { name: `Select ${DOWNLOAD}` }).check();
  await expect(page.getByRole("checkbox", { name: "Select every copy listed" })).toBeChecked();
  await axe(page);
  await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Put back 1" }).click();
  await expect.poll(() => target.musicFile(DOWNLOAD)).toBe(true);
  await expect(page.getByText("Nothing is set aside.")).toBeVisible();
  await expect(page.getByRole("status").filter({ hasText: "Put back 1 file" })).toBeVisible();

  await page.getByRole("button", { name: "To review" }).click();
  await page.getByRole("button", { name: /^Set aside 1 exact copy/ }).click();
  await confirm.getByRole("button", { name: "Set aside" }).click();
  await expect.poll(() => target.musicFile(ASIDE)).toBe(true);
  await page.getByRole("button", { name: "Set aside", exact: true }).click();
  await page.getByRole("button", { name: "Delete for good" }).click();
  await axe(page);
  await confirm.getByRole("button", { name: "Delete for good" }).click();
  await expect.poll(() => target.musicFile(ASIDE)).toBe(false);
  expect(target.musicFile(DOWNLOAD)).toBe(false);
  expect(target.musicFile(MAIN)).toBe(true);
});
