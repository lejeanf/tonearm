/**
 * The counts on the Music page's chips are the counts of the fixing pages, and a page that
 * is open follows a change made elsewhere. A real server and the fake MPD's `duplicates`
 * library.
 *
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
 */
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({
    library: "duplicates",
    env: { TONEARM_COVER_SOURCES: "false" },
    audio: {
      "The Example Band/First Light/01 Opening.flac": Buffer.from("same audio"),
      "Downloads/The Example Band/First Light/01 Opening.flac": Buffer.from("same audio"),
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

async function open(page: Page, hash: string) {
  await page.goto(`${target.url}/#/music/${hash}`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
}

/** The number before `unit` in `text`, or 0 when the chip leaves it out. */
function before(text: string, unit: string): number {
  const m = text.match(new RegExp(`(\\d+) ${unit}`));
  return m ? Number(m[1]) : 0;
}

test("each Music chip shows the number its page shows", async ({ page }) => {
  await open(page, "artists");
  const copies = page.getByRole("link", { name: /^Duplicates/ });
  await expect(copies).toContainText("2 songs");
  const tidy = (await page.getByRole("link", { name: /^Tags & names/ }).textContent()) ?? "";
  const albums = before(tidy, "albums?");
  const files = before(tidy, "files?");
  expect(albums + files, tidy).toBeGreaterThan(0);

  await open(page, "duplicates");
  await expect(page.getByText("2 songs with copies")).toBeVisible();

  await open(page, "tags");
  await expect(page.getByRole("list").first()).toBeVisible();
  const heads = await page.locator("h2").allTextContents();
  const listed = heads
    .filter((h) => /^(Ready to fix|Needs you) · /.test(h))
    .map((h) => Number(h.match(/· (\d+)/)?.[1] ?? 0))
    .reduce((a, b) => a + b, 0);
  expect(listed, heads.join(" | ")).toBe(albums);

  await page.getByRole("button", { name: "File names", exact: true }).click();
  if (files > 0) await expect(page.getByText(`${files} files to rename`)).toBeVisible();
  else await expect(page.getByText(/files to rename/)).toHaveCount(0);
});

test("an open page and the chips follow a change made in another window", async ({ page, context }) => {
  const other = await context.newPage();
  await open(other, "duplicates");
  await expect(other.getByText("2 songs with copies")).toBeVisible();
  const music = await context.newPage();
  await open(music, "artists");
  await expect(music.getByRole("link", { name: /^Duplicates/ })).toContainText("2 songs");

  await open(page, "duplicates");
  await page.getByRole("button", { name: /^Paper Moon · The Example Band/ }).click();
  await page
    .getByRole("dialog", { name: "Compare copies" })
    .getByRole("button", { name: "Keep this one, flag the others" })
    .click();
  await expect(page.getByText("1 song with copies")).toBeVisible();

  await expect(other.getByText("1 song with copies")).toBeVisible();
  await expect(music.getByRole("link", { name: /^Duplicates/ })).toContainText(/· 1 song$/);

  await page.getByRole("button", { name: "Flagged", exact: true }).click();
  await page.locator("li", { hasText: "Paper Moon" }).getByRole("button", { name: "Unflag" }).click();
  await expect(music.getByRole("link", { name: /^Duplicates/ })).toContainText("2 songs");
});
