import { expect, test, type Page } from "@playwright/test";
import { deflateSync } from "node:zlib";
import { gotoReady, useServer } from "./helpers";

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

function png(w: number, h: number): Buffer {
  const table = Array.from({ length: 256 }, (_, n) => {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    return c >>> 0;
  });
  const crc = (b: Buffer) => {
    let c = 0xffffffff;
    for (const x of b) c = table[(c ^ x) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const chunk = (type: string, data: Buffer) => {
    const len = Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    const td = Buffer.concat([Buffer.from(type, "ascii"), data]);
    const sum = Buffer.alloc(4);
    sum.writeUInt32BE(crc(td));
    return Buffer.concat([len, td, sum]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  const raw = Buffer.alloc((w * 3 + 1) * h);
  for (let y = 0; y < h; y++) {
    const row = y * (w * 3 + 1);
    for (let x = 0; x < w; x++) {
      raw[row + 1 + x * 3] = (x * 255) / w;
      raw[row + 2 + x * 3] = (y * 255) / h;
      raw[row + 3 + x * 3] = 128;
    }
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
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
