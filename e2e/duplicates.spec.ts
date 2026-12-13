/**
 * Duplicates on a real server and the fake MPD's `duplicates` library: the songs with copies
 * are listed, two copies are compared in their row and one is flagged, and an exact copy is set aside
 * into the trash, restored from it, and deleted for good by emptying it. The files are a few bytes: the two copies of "Opening" are
 * the same bytes (exact copies), the two of "Paper Moon" are not.
 *
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
 */
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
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

test("two copies are compared inside the row, and the one not kept is flagged, then unflagged", async ({ page }) => {
  await open(page);
  const song = page.getByRole("list", { name: "Songs with copies" }).locator(":scope > li").filter({ hasText: "Paper Moon" });
  await page.getByRole("button", { name: /^Paper Moon · The Example Band/ }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const cmp = song.locator(".cmp");
  await expect(cmp.getByRole("radio")).toHaveCount(2);
  await expect(cmp.getByRole("radio").nth(1)).toBeChecked();
  await expect(cmp.getByRole("button", { name: /^Play the copy in/ })).toHaveCount(2);
  await expect(cmp).toContainText("1 of 1 to compare");
  await expect(cmp.getByRole("button", { name: "Skip" })).toHaveCount(0);

  await expect(cmp.locator(".wave-seek")).toHaveCount(2);
  await expect(cmp.getByRole("slider")).toHaveCount(0);
  await cmp.getByRole("button", { name: /^Play the copy in/ }).first().click();
  await expect(cmp.locator("li.copy.on").getByRole("slider", { name: "Seek" })).toBeVisible();
  await expect(cmp.getByRole("slider")).toHaveCount(1);
  await expect(cmp.locator(".p-time")).toHaveCount(1);

  const kept = song.locator(".c-meta").nth(0).locator("small");
  const suggested = await kept.innerText();
  await cmp.getByRole("radio").nth(0).check();
  await expect(kept).not.toHaveText(suggested);
  await cmp.getByRole("radio").nth(1).check();
  await expect(kept).toHaveText(suggested);
  await axe(page);
  await cmp.getByRole("button", { name: "Keep this one, flag the others" }).click();
  await expect(page.getByText("1 song with copies")).toBeVisible();
  await page.getByRole("button", { name: "Flagged", exact: true }).click();
  const row = page.locator("li", { hasText: "Paper Moon (Remastered 2011)" });
  await expect(row).toContainText("The Example Band/Best Of/03 Paper Moon.mp3");
  await row.getByRole("button", { name: "Unflag" }).click();
  await expect(page.getByText("No copy is flagged.")).toBeVisible();
});

test("Shift ticks every row up to the one clicked, and Ctrl on a row ticks it instead of unfolding it", async ({ page }) => {
  await open(page);
  const bar = page.getByRole("region", { name: "Selection" });
  await page.getByRole("checkbox", { name: "Select Opening" }).click();
  await expect(bar).toContainText("1 selected");
  await page.getByRole("checkbox", { name: "Select Paper Moon" }).click({ modifiers: ["Shift"] });
  await expect(bar).toContainText("2 selected");
  await expect(page.getByRole("checkbox", { name: "Select Paper Moon" })).toBeChecked();
  await page.getByRole("button", { name: /^Paper Moon · The Example Band/ }).click({ modifiers: ["Control"] });
  await expect(bar).toContainText("1 selected");
  await expect(page.getByRole("checkbox", { name: "Select Paper Moon" })).not.toBeChecked();
  await expect(page.locator(".ctbl.dup > li.open")).toHaveCount(0);
  await page.getByRole("button", { name: /^Opening · The Example Band/ }).click({ modifiers: ["Shift"] });
  await expect(bar).toContainText("2 selected");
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
  await expect(confirm).toContainText("1 exact copy is moved to the trash");
  await expect(confirm).toContainText("1 other copy is flagged");
  expect(target.musicFile(DOWNLOAD)).toBe(true);
  await confirm.getByRole("button", { name: "Fix", exact: true }).click();
  await expect.poll(() => target.trashed(DOWNLOAD)).toBe(true);
  expect(target.musicFile(MAIN)).toBe(true);
  await expect(page.getByRole("status").filter({ hasText: "2 of 2 fixed" })).toBeVisible({ timeout: 30_000 });
  await expect(page.getByText("1 song with copies")).toBeVisible();
  await expect(songs).not.toContainText("Paper Moon");
  await expect(bar).toContainText("1 selected");

  await page.getByRole("button", { name: "Flagged", exact: true }).click();
  await page.locator("li", { hasText: "Paper Moon" }).getByRole("button", { name: "Unflag" }).click();
  await expect(page.getByText("No copy is flagged.")).toBeVisible();
  await page.getByRole("link", { name: "Open the trash" }).click();
  await expect(page).toHaveURL(/#\/music\/trash$/);
  await page.locator("li", { hasText: DOWNLOAD }).getByRole("button", { name: /^Restore / }).click();
  await expect.poll(() => target.musicFile(DOWNLOAD)).toBe(true);
  await page.goto(`${target.url}/#/music/duplicates`);
  await expect(page.getByText("2 songs with copies")).toBeVisible();
});

test("a running set-aside shows how far it is, with Stop, and locks the other buttons", async ({ page }) => {
  let stopped = false;
  await page.route("**/api/trash/stop", (route) => {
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
  await page.route("**/api/trash/job", (route) =>
    route.fulfill({
      json: {
        job: { running: true, what: "Setting aside", done: 34, total: 1200, current: DOWNLOAD, moved: 33, errors: 1, stoppable: true, stopping: stopped },
        retry: false,
      },
    }),
  );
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

test("an unfolded song stays as it is while a job runs, and Skip unfolds the next one", async ({ page }) => {
  let overviews = 0;
  let asks = 0;
  const job = () => ({ running: true, what: "Setting aside", done: asks, total: 1200, current: DOWNLOAD, moved: asks, errors: 0, stoppable: true, stopping: false });
  await page.route("**/api/trash/job", (route) => {
    asks += 1;
    return route.fulfill({ json: { job: job(), retry: false } });
  });
  await page.route("**/api/duplicates", async (route) => {
    const overview = await (await route.fetch()).json();
    const moon = overview.groups.find((g: { title: string }) => g.title === "Paper Moon");
    overview.groups.push({ ...moon, id: "second", title: "Second Song" });
    overview.job = job();
    overviews += 1;
    await route.fulfill({ json: overview });
  });
  await page.goto(`${target.url}/#/music/duplicates`);
  await expect(page.getByText("3 songs with copies")).toBeVisible();
  const rows = page.getByRole("list", { name: "Songs with copies" }).locator(":scope > li");
  await page.getByRole("button", { name: /^Paper Moon · The Example Band/ }).click();
  const first = rows.filter({ has: page.getByRole("button", { name: /^Paper Moon · / }) });
  const moon = first.locator(".cmp");
  await expect(moon).toContainText("1 of 2 to compare");
  await moon.getByRole("radio").nth(0).focus();
  await moon.locator(".wave-seek").first().evaluate((el) => el.setAttribute("data-kept", "yes"));

  const before = asks;
  const read = overviews;
  await expect.poll(() => asks, { timeout: 15_000 }).toBeGreaterThanOrEqual(before + 2);
  await expect(page.getByRole("region", { name: "Progress" })).toContainText(/Setting aside [1-9]\d* of 1,200/);
  expect(overviews, "the songs are not read again for the job's progress").toBe(read);
  await expect(moon.locator(".wave-seek").first()).toHaveAttribute("data-kept", "yes");
  await expect(moon.getByRole("radio").nth(0)).toBeFocused();

  await moon.getByRole("button", { name: "Skip" }).click();
  await expect(first.locator(".cmp")).toHaveCount(0);
  const second = rows.filter({ hasText: "Second Song" }).locator(".cmp");
  await expect(second).toContainText("2 of 2 to compare");
  await expect(second.getByRole("button", { name: "Skip" })).toHaveCount(0);
});

test("a copy that cannot be set aside is named with its reason, and Retry failed does it once the cause is gone", async ({ page }) => {
  await open(page);
  target.moveMusic(MAIN, "held.flac");
  try {
    await page.getByRole("checkbox", { name: "Select Opening" }).check();
    await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Fix 1" }).click();
    await page.getByRole("dialog", { name: "Please confirm" }).getByRole("button", { name: "Fix", exact: true }).click();
    await expect(page.getByRole("status").filter({ hasText: "0 of 1 fixed, 1 failed" })).toBeVisible({ timeout: 30_000 });
    await expect(page.getByRole("list", { name: "Problems" })).toContainText(`${DOWNLOAD}: not an exact copy of one that is kept`);
    expect(target.musicFile(DOWNLOAD), "the last copy stays").toBe(true);
    await axe(page);
  } finally {
    target.moveMusic("held.flac", MAIN);
  }
  await page.getByRole("button", { name: "Retry failed" }).click();
  await expect(page.getByRole("status").filter({ hasText: "1 of 1 fixed" })).toBeVisible({ timeout: 30_000 });
  expect(target.trashed(DOWNLOAD)).toBe(true);
  expect(target.musicFile(MAIN)).toBe(true);
  await expect(page.getByRole("button", { name: "Retry failed" })).toHaveCount(0);

  await page.getByRole("link", { name: "Open the trash" }).click();
  await expect(page.getByRole("status").filter({ hasText: "1 of 1 fixed" }), "the trash page shows the same job").toBeVisible();
  await page.locator("li", { hasText: DOWNLOAD }).getByRole("button", { name: /^Restore / }).click();
  await expect.poll(() => target.musicFile(DOWNLOAD)).toBe(true);
});

test("Check this album leads to the songs of that album only, with a way back to all", async ({ page }) => {
  await open(page);
  await page.goto(`${target.url}/#/music`);
  await page.locator('#main a[href*="#/music/artist/"]', { hasText: "The Example Band" }).first().click();
  await page.locator('#main a[href*="#/music/album/"]', { hasText: "Best Of" }).first().click();
  await page.getByRole("button", { name: "More album actions" }).click();
  await page.getByRole("button", { name: "Check this album" }).click();
  const line = page.getByRole("region", { name: "Album check" }).getByRole("listitem").filter({ hasText: "Duplicates" });
  await expect(line).toContainText("1 song with copies");
  await line.getByRole("link", { name: "Compare" }).click();

  await expect(page).toHaveURL(/#\/music\/duplicates\/album\/\d+$/);
  await expect(page.getByText("1 song with copies")).toBeVisible();
  const rows = page.getByRole("list", { name: "Songs with copies" }).locator(":scope > li");
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText("Paper Moon");
  await expect(page.getByRole("button", { name: /^Set aside 1 exact copy/ })).toHaveCount(0);
  await axe(page);

  await page.getByRole("link", { name: "Show all" }).click();
  await expect(page.getByText("2 songs with copies")).toBeVisible();
  await expect(page.getByRole("button", { name: /^Set aside 1 exact copy/ })).toBeVisible();
});

test("an exact copy is set aside into the trash after a confirmation, restored, and deleted for good", async ({ page }) => {
  await open(page);
  await expect(page.getByRole("button", { name: "Set aside", exact: true })).toHaveCount(0);
  await page.getByRole("button", { name: /^Set aside 1 exact copy/ }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await expect(confirm).toContainText("to the trash");
  await confirm.getByRole("button", { name: "Cancel" }).click();
  expect(target.musicFile(DOWNLOAD)).toBe(true);

  await page.getByRole("button", { name: /^Set aside 1 exact copy/ }).click();
  await confirm.getByRole("button", { name: "Move to trash" }).click();
  await expect.poll(() => target.musicFile(DOWNLOAD)).toBe(false);
  expect(target.trashed(DOWNLOAD)).toBe(true);
  expect(target.musicFile(MAIN)).toBe(true);
  await expect(page.getByRole("status").filter({ hasText: "1 of 1 set aside" })).toBeVisible();

  await page.getByRole("link", { name: "Open the trash" }).click();
  await expect(page.getByRole("region", { name: "Selection" })).toHaveCount(0);
  await page.getByRole("checkbox", { name: "Select everything in the trash" }).check();
  await expect(page.getByRole("checkbox", { name: `Select ${DOWNLOAD}` })).toBeChecked();
  await expect(page.getByRole("region", { name: "Selection" })).toContainText("1 selected");
  await page.getByRole("checkbox", { name: "Select everything in the trash" }).uncheck();
  await expect(page.getByRole("region", { name: "Selection" })).toHaveCount(0);
  await page.getByRole("checkbox", { name: `Select ${DOWNLOAD}` }).check();
  await expect(page.getByRole("checkbox", { name: "Select everything in the trash" })).toBeChecked();
  await axe(page);
  await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Restore 1" }).click();
  await expect.poll(() => target.musicFile(DOWNLOAD)).toBe(true);
  await expect(page.getByText("The trash is empty.")).toBeVisible();

  await open(page);
  await page.getByRole("button", { name: /^Set aside 1 exact copy/ }).click();
  await confirm.getByRole("button", { name: "Move to trash" }).click();
  await expect.poll(() => target.trashed(DOWNLOAD)).toBe(true);
  await page.getByRole("link", { name: "Open the trash" }).click();
  await page.getByRole("button", { name: "Empty trash" }).click();
  await expect(confirm).toContainText("Delete 1 song (");
  await axe(page);
  await confirm.getByRole("button", { name: "Delete for good" }).click();
  await expect.poll(() => target.trashed(DOWNLOAD)).toBe(false);
  expect(target.musicFile(DOWNLOAD)).toBe(false);
  expect(target.musicFile(MAIN)).toBe(true);
});
