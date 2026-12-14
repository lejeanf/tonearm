import { expect, test, type Page } from "@playwright/test";
import { expectNoSeriousAxe, gotoReady, useServer } from "./helpers";

const FOLDER = "Sample Quartet/Night Trains";
const FILES = ["01 Platform", "02 Signal", "03 Midnight Express", "04 Siding", "05 Terminus"].map(
  (name) => `${FOLDER}/${name}.flac`,
);

const target = useServer({
  library: "demo",
  env: { TONEARM_COVER_SOURCES: "false" },
  music: [...FILES, `${FOLDER}/cover.jpg`],
}, { needs: "player" });

async function open(page: Page, hash: string) {
  await gotoReady(page, `${target.url}/${hash}`);
}

async function openAlbum(page: Page) {
  await open(page, "#/music/artists");
  await page.getByRole("link", { name: /Sample Quartet/ }).click();
  await page.getByRole("link", { name: /Night Trains/ }).click();
  await expect(page.getByRole("heading", { level: 2, name: "Night Trains" })).toBeVisible();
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
  await expectNoSeriousAxe(page);

  const album = page.getByRole("button", { name: "Dislike album", exact: true });
  await album.click();
  await expect.poll(() => colour("Platform")).not.toBe(plain);
  expect(await colour("Signal")).toBe(plain);
  await page.getByRole("button", { name: "Like album", exact: true }).click();
  await expect.poll(() => colour("Platform")).toBe(plain);

  await page.reload();
  await expect(like).toHaveAttribute("aria-pressed", "true");

  await open(page, "#/music/rated");
  await expect(page.getByRole("heading", { name: "Albums" })).toBeVisible();
  await expect(page.getByRole("button", { name: /^Signal/ })).toBeVisible();
  await expectNoSeriousAxe(page);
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
  await expectNoSeriousAxe(page);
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
  await expect(page.getByRole("button", { name: "Undo" })).toBeVisible();
  await open(page, "#/music/rated");
  await page.getByRole("link", { name: "Trash", exact: true }).click();
  await expect(page.getByRole("button", { name: "Restore Night Trains" })).toBeVisible();
  await expectNoSeriousAxe(page);
  await page.getByRole("button", { name: "Empty trash" }).click();
  await page.getByRole("dialog", { name: "Please confirm" }).getByRole("button", { name: "Delete for good" }).click();
  await expect(page.getByText("The trash is empty.")).toBeVisible();
  expect(target.musicFile(FILES[0])).toBe(false);
});
