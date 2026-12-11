/**
 * "Check this album" on a real server and the fake MPD's demo library: the album page lists
 * what the fixing pages would change in that album, and each button leads to that page at
 * that album. The states that the demo library does not produce (nothing to fix, a check
 * that could not run, a failure) are answered by the test in place of the server.
 *
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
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

async function axe(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

async function scanTags(page: Page) {
  await page.goto(`${target.url}/#/music/tags`);
  await expect(
    page.getByRole("list", { name: "Needs you" }).getByRole("listitem").filter({ hasText: "Night Trains" }),
  ).toBeVisible();
}

async function check(page: Page) {
  await page.goto(`${target.url}/#/music`);
  await page.getByRole("link", { name: /Sample Quartet/ }).first().click();
  await page.getByRole("link", { name: /Night Trains/ }).first().click();
  await page.getByRole("button", { name: "More album actions" }).click();
  await page.getByRole("button", { name: "Check this album" }).click();
  return page.getByRole("region", { name: "Album check" });
}

test("the album's problems are listed, and Fix tags opens Tags & names at that album", async ({ page }) => {
  await scanTags(page);
  const block = await check(page);
  const tags = block.getByRole("listitem").filter({ hasText: "Tags" });
  await expect(tags).toContainText("genre");
  await axe(page);

  await tags.getByRole("link", { name: "Fix tags" }).click();
  await expect(page).toHaveURL(/#\/music\/tags\/album\/[0-9a-f]{16}$/);
  await expect(page.locator(".ctbl.cols > li.open")).toContainText("Night Trains");
});

test("See the names opens File names at that album, and Close puts the block away", async ({ page }) => {
  await scanTags(page);
  const block = await check(page);
  await block.getByRole("button", { name: "Close" }).click();
  await expect(block).toHaveCount(0);
  await page.getByRole("button", { name: "More album actions" }).click();
  await page.getByRole("button", { name: "Check this album" }).click();

  await block.getByRole("link", { name: "See the names" }).click();
  await expect(page).toHaveURL(/#\/music\/tags\/names\/[0-9a-f]{16}$/);
  await expect(page.getByRole("button", { name: "File names" })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("searchbox", { name: "Search these albums" })).toHaveValue("Night Trains");
  await expect(page.getByRole("list", { name: "To rename" })).toContainText("Night Trains");
});

test("an album with nothing to fix says so, a check that could not run links to its page, a failure shows", async ({ page }) => {
  let answer: { status?: number; json?: unknown; body?: string } = { json: { album: 1, problems: [] } };
  await page.route("**/api/library/album/*/check", (route) => route.fulfill(answer));
  let block = await check(page);
  await expect(block).toContainText("Nothing to fix: cover, tags, file names and duplicates are fine.");
  await axe(page);

  answer = {
    json: {
      album: 1,
      problems: [{ kind: "cover", count: 1, words: "Low resolution: 300 px" }],
      unchecked: [{ kind: "tags", why: "not scanned yet" }],
    },
  };
  block = await check(page);
  await expect(block.getByRole("button", { name: "Find cover" })).toBeVisible();
  await expect(block).toContainText("Not checked. Tags & names: not scanned yet.");
  await expect(block.getByRole("link", { name: "Open Tags & names" })).toHaveAttribute("href", "#/music/tags");
  await axe(page);

  answer = { status: 404, body: "unknown album" };
  block = await check(page);
  await expect(block.getByRole("alert")).toBeVisible();
});
