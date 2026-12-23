import { expect, test, type Page } from "@playwright/test";
import { gotoReady, useServer } from "./helpers";
import { png } from "./png";

const ALBUM = "Sample Quartet/Night Trains";

const target = useServer({
  music: [`${ALBUM}/01 Platform.flac`, `${ALBUM}/02 Signal.flac`],
  env: { TONEARM_COVER_SOURCES: "false" },
  library: "demo",
}, { needs: "player" });

const row = (page: Page) => page.getByRole("button", { name: "Search a cover for Night Trains" });

const fold = (page: Page) => page.locator("ul.ctbl > li.open");

const count = (page: Page, name: string | RegExp) => page.locator(".sumbar").getByRole("button", { name });

async function open(page: Page, hash: string) {
  await gotoReady(page, `${target.url}/${hash}`);
}

test("on a phone the row says what was found under the album", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 760 });
  await open(page, "#/music/covers");
  const li = page.locator("ul.ctbl > li", { has: row(page) });
  await expect(li.locator(".c-found")).toHaveText("not looked for yet");
  await expect(li.locator(".c-meta")).toBeHidden();
  await expect(li.locator(".c-now img")).toHaveCount(0);
});

test("an uploaded photo is framed, written as cover.jpg and undone", async ({ page }) => {
  await open(page, "#/music/covers");
  await expect(count(page, "1 missing")).toBeVisible();

  await row(page).click();
  const sheet = fold(page);
  await expect(sheet.getByText("Online sources are turned off")).toBeVisible();
  await expect(sheet.getByText("Nothing found.")).toBeVisible();

  await sheet.getByRole("button", { name: "Upload", exact: true }).click();
  await sheet.getByLabel(/Image file/).setInputFiles({ name: "photo.png", mimeType: "image/png", buffer: png(900, 600) });
  await expect(sheet.getByRole("img", { name: "The square that will be the cover" })).toBeVisible();
  await sheet.getByRole("slider", { name: "Zoom" }).fill("1.5");
  await sheet.getByRole("button", { name: "Add to candidates" }).click();

  const cand = sheet.getByRole("radio", { checked: true });
  await expect(cand).toContainText("400 × 400 · Your upload");
  await expect(cand.locator("img")).toHaveJSProperty("complete", true);

  await sheet.getByRole("button", { name: "Fix with this cover" }).click();
  await expect(page.getByText("cover.jpg written, 400 × 400")).toBeVisible();
  expect(target.musicFile(`${ALBUM}/cover.jpg`)).toBe(true);
  await expect(count(page, /missing/)).toHaveCount(0);
  await expect(page.getByText("Sample Quartet · 400 px")).toBeVisible();
  await expect.poll(() => page.locator("ul.ctbl > li", { hasText: "Night Trains" }).locator(".c-now img").evaluate((i: HTMLImageElement) => i.naturalWidth)).toBeGreaterThan(0);

  await page.getByRole("button", { name: "Undo" }).click();
  await expect(page.getByText("Cover put back as it was")).toBeVisible();
  expect(target.musicFile(`${ALBUM}/cover.jpg`)).toBe(false);
  await expect(count(page, "1 missing")).toBeVisible();
  await expect(page.getByText("Sample Quartet · missing")).toBeVisible();
});

test("a picture that is not an image is refused before anything is written", async ({ page }) => {
  await open(page, "#/music/covers");
  await row(page).click();
  const sheet = fold(page);
  await sheet.getByRole("button", { name: "Upload", exact: true }).click();
  await sheet.getByLabel(/Image file/).setInputFiles({ name: "fake.png", mimeType: "image/png", buffer: Buffer.from("not a picture at all") });
  await sheet.getByRole("button", { name: "Add to candidates" }).click();
  await expect(sheet.getByRole("alert")).toBeVisible();
  expect(target.musicFile(`${ALBUM}/cover.jpg`)).toBe(false);
});

test("No cover exists takes the album off the missing list, and the mark can be removed", async ({ page }) => {
  await open(page, "#/music/covers");
  await expect(count(page, "1 missing")).toBeVisible();
  await row(page).click();
  await fold(page).getByRole("button", { name: "No cover exists" }).click();
  await expect(page.getByText("Marked: no cover exists for this album")).toBeVisible();
  await expect(count(page, "1 no cover")).toBeVisible();
  await expect(count(page, /missing/)).toHaveCount(0);
  await expect(row(page)).toHaveCount(0);

  await page.getByRole("button", { name: "Remove the mark of Night Trains" }).click();
  await expect(page.getByText("Mark removed")).toBeVisible();
  await expect(count(page, "1 missing")).toBeVisible();
  await expect(row(page)).toBeVisible();
  expect(target.musicFile(`${ALBUM}/cover.jpg`)).toBe(false);
});
