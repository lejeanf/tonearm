import { expect, test, type Page } from "@playwright/test";
import { expectNoSeriousAxe, useServer } from "./helpers";

const FILE = "Sample Quartet/Night Trains/01 Platform.flac";

const target = useServer({
  music: [FILE],
  env: { TONEARM_COVER_SOURCES: "false" },
  library: "demo",
}, { needs: "player" });

async function scanTags(page: Page) {
  await page.goto(`${target.url}/#/music/tags`);
  await expect(
    page.getByRole("list", { name: "Ready to fix" }).getByRole("listitem").filter({ hasText: "Night Trains" }),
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
  await expectNoSeriousAxe(page);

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
  await expectNoSeriousAxe(page);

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
  await expectNoSeriousAxe(page);

  answer = { status: 404, body: "unknown album" };
  block = await check(page);
  await expect(block.getByRole("alert")).toBeVisible();
});
