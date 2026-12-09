/**
 * Likes, dislikes and album removal on a real server and the fake MPD's `demo` library: a
 * track and an album are rated, listed and cleared; an album is moved to the trash after a
 * confirmation, undone, moved again, and the trash is emptied.
 *
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
 */
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

const FOLDER = "Sample Quartet/Night Trains";
const FILES = ["01 Platform", "02 Signal", "03 Midnight Express", "04 Siding", "05 Terminus"].map(
  (name) => `${FOLDER}/${name}.flac`,
);

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({
    library: "demo",
    env: { TONEARM_COVER_SOURCES: "false" },
    music: [...FILES, `${FOLDER}/cover.jpg`],
  });
});
test.afterAll(async () => {
  await target?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD (TONEARM_BIN, TONEARM_FAKE_MPD)");
});

async function open(page: Page, hash: string) {
  await page.goto(`${target.url}/${hash}`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
}

async function openAlbum(page: Page) {
  await open(page, "#/music/artists");
  await page.getByRole("link", { name: /Sample Quartet/ }).click();
  await page.getByRole("link", { name: /Night Trains/ }).click();
  await expect(page.getByRole("heading", { level: 2, name: "Night Trains" })).toBeVisible();
}

async function axe(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

test("a track and an album are liked or disliked, listed, and cleared", async ({ page }) => {
  await openAlbum(page);
  const like = page.getByRole("button", { name: "Like Signal", exact: true });
  const dislike = page.getByRole("button", { name: "Dislike Signal", exact: true });
  await like.click();
  await expect(like).toHaveAttribute("aria-pressed", "true");
  await dislike.click();
  await expect(dislike).toHaveAttribute("aria-pressed", "true");
  await expect(like).toHaveAttribute("aria-pressed", "false");
  await like.click();
  await page.getByRole("button", { name: "Like album", exact: true }).click();
  await expect(page.getByRole("button", { name: "Like album", exact: true })).toHaveAttribute("aria-pressed", "true");
  await page.getByRole("button", { name: "Dislike Siding", exact: true }).click();
  const colour = (title: string) =>
    page.locator(".tracks").getByText(title, { exact: true }).evaluate((e) => getComputedStyle(e).color);
  const plain = await colour("Platform");
  await expect.poll(() => colour("Siding")).not.toBe(plain);
  await axe(page);

  // A disliked album dims its tracks, except the liked ones.
  const album = page.getByRole("button", { name: "Dislike album", exact: true });
  await album.click();
  await expect.poll(() => colour("Platform")).not.toBe(plain);
  expect(await colour("Signal")).toBe(plain);
  await page.getByRole("button", { name: "Like album", exact: true }).click();
  await expect.poll(() => colour("Platform")).toBe(plain);

  // Saved on the server, not in the page.
  await page.reload();
  await expect(like).toHaveAttribute("aria-pressed", "true");

  await open(page, "#/music/rated");
  await expect(page.getByRole("heading", { name: "Albums" })).toBeVisible();
  await expect(page.getByRole("button", { name: /^Signal/ })).toBeVisible();
  await axe(page);
  await page.getByRole("button", { name: "Like Signal", exact: true }).click();
  await expect(page.getByRole("button", { name: /^Signal/ })).toHaveCount(0);
  await page.getByRole("button", { name: "Like Night Trains", exact: true }).click();
  await expect(page.getByText(/^Nothing liked yet/)).toBeVisible();
});

test("an album is moved to the trash after a confirmation, undone, and the trash emptied", async ({ page }) => {
  await openAlbum(page);
  const ask = async () => {
    await page.getByRole("button", { name: "More album actions" }).click();
    await page.getByRole("button", { name: /^Remove album from disk/ }).click();
    const sheet = page.getByRole("dialog", { name: "Remove album from disk" });
    await expect(sheet).toContainText("6 files");
    return sheet;
  };
  let sheet = await ask();
  await axe(page);
  await sheet.getByRole("button", { name: "Cancel" }).click();
  expect(target.musicFile(FILES[0])).toBe(true);

  await page.getByRole("button", { name: "More album actions" }).click();
  sheet = await ask();
  await sheet.getByRole("button", { name: "Move to trash" }).click();
  await expect.poll(() => target.musicFile(FILES[0])).toBe(false);
  await page.getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => target.musicFile(FILES[0])).toBe(true);
  expect(target.musicFile(`${FOLDER}/cover.jpg`)).toBe(true);

  await openAlbum(page);
  sheet = await ask();
  await sheet.getByRole("button", { name: "Move to trash" }).click();
  await expect.poll(() => target.musicFile(FILES[0])).toBe(false);
  await open(page, "#/music/rated");
  await page.getByRole("button", { name: "Trash", exact: true }).click();
  await expect(page.getByRole("button", { name: "Restore Night Trains" })).toBeVisible();
  await axe(page);
  await page.getByRole("button", { name: "Empty trash" }).click();
  await page.getByRole("dialog", { name: "Empty trash?" }).getByRole("button", { name: "Delete for good" }).click();
  await expect(page.getByText("The trash is empty.")).toBeVisible();
  expect(target.musicFile(FILES[0])).toBe(false);
});
