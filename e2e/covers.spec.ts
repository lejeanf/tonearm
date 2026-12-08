/**
 * The cover finder's review flow on a real server and a temporary music folder: an album
 * without a cover is listed under "Not looked for yet", a photo is uploaded and framed, the
 * candidate is written as cover.jpg, and Undo takes it away again.
 *
 * The library is the fake MPD's demo library, whose "Night Trains" has no picture; its folder
 * exists in the temporary music root, so the finder writes there and the library re-reads it.
 * Online sources are turned off (TONEARM_COVER_SOURCES=false): the test never contacts
 * MusicBrainz or any other site. Needs the Tonearm binary (TONEARM_BIN) and the fake MPD
 * (TONEARM_FAKE_MPD).
 */
import { expect, test, type Page } from "@playwright/test";
import { deflateSync } from "node:zlib";
import { startServer } from "./start-server.mjs";

const ALBUM = "Sample Quartet/Night Trains";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({
    music: [`${ALBUM}/01 Platform.flac`, `${ALBUM}/02 Signal.flac`],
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

/** The album's Search button in the "Not looked for yet" list. */
const row = (page: Page) => page.getByRole("button", { name: "Search: Night Trains" });

/** Opens a folded list of the Covers page by its title. */
const unfold = (page: Page, title: string) => page.getByRole("button", { name: new RegExp(`^${title} · `) }).click();

async function open(page: Page, hash: string) {
  await page.goto(`${target.url}/${hash}`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
}

/** A `w` × `h` RGB PNG with a diagonal gradient, made without any library. */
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
  ihdr[8] = 8; // bit depth
  ihdr[9] = 2; // RGB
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

test("an uploaded photo is framed, written as cover.jpg and undone", async ({ page }) => {
  await open(page, "#/music/covers");
  const heading = page.locator("#h-cov");
  await expect(heading).toContainText("1 without a cover");

  await unfold(page, "Not looked for yet");
  await row(page).click();
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByText("Online sources are turned off")).toBeVisible();
  await expect(sheet.getByText("Nothing found.")).toBeVisible();

  await sheet.getByRole("button", { name: "Not here?" }).click();
  await sheet.getByRole("button", { name: "Upload a photo" }).click();
  await sheet.getByLabel(/Image file/).setInputFiles({ name: "photo.png", mimeType: "image/png", buffer: png(900, 600) });
  await expect(sheet.getByRole("img", { name: "The square that will be the cover" })).toBeVisible();
  await sheet.getByRole("slider", { name: "Zoom" }).fill("1.5");
  await sheet.getByRole("button", { name: "Add to candidates" }).click();

  // 900 × 600 framed at 1.5× is a 400 px square, kept at that size.
  const cand = sheet.getByRole("radio", { checked: true });
  await expect(cand).toContainText("400 × 400 · Your upload");
  await expect(cand.locator("img")).toHaveJSProperty("complete", true);

  await sheet.getByRole("button", { name: "Use this cover" }).click();
  await expect(page.getByText("cover.jpg written, 400 × 400")).toBeVisible();
  expect(target.musicFile(`${ALBUM}/cover.jpg`)).toBe(true);
  await expect(heading).toContainText("0 without a cover");
  // The list follows, without reloading the page: 400 px is under 500, so the album is low-res now.
  await expect(page.getByText("Sample Quartet · 400 px")).toBeVisible();

  await page.getByRole("button", { name: "Undo" }).click();
  await expect(page.getByText("Cover put back as it was")).toBeVisible();
  expect(target.musicFile(`${ALBUM}/cover.jpg`)).toBe(false);
  await expect(heading).toContainText("1 without a cover");
  await expect(page.getByText("Sample Quartet · missing")).toBeVisible();
});

test("a picture that is not an image is refused before anything is written", async ({ page }) => {
  await open(page, "#/music/covers");
  await unfold(page, "Not looked for yet");
  await row(page).click();
  const sheet = page.getByRole("dialog");
  await sheet.getByRole("button", { name: "Not here?" }).click();
  await sheet.getByRole("button", { name: "Upload a photo" }).click();
  // Named and typed as a PNG, but it is text: the server looks at the bytes.
  await sheet.getByLabel(/Image file/).setInputFiles({ name: "fake.png", mimeType: "image/png", buffer: Buffer.from("not a picture at all") });
  await sheet.getByRole("button", { name: "Add to candidates" }).click();
  await expect(sheet.getByRole("alert")).toBeVisible();
  expect(target.musicFile(`${ALBUM}/cover.jpg`)).toBe(false);
});

test("No cover exists takes the album off the missing list, and the mark can be removed", async ({ page }) => {
  await open(page, "#/music/covers");
  const heading = page.locator("#h-cov");
  await expect(heading).toContainText("1 without a cover");
  await unfold(page, "Not looked for yet");
  await row(page).click();
  const sheet = page.getByRole("dialog");
  await sheet.getByRole("button", { name: "Not here?" }).click();
  await sheet.getByRole("button", { name: "No cover exists" }).click();
  await expect(page.getByText("Marked: no cover exists for this album")).toBeVisible();
  await expect(heading).toContainText("0 without a cover");
  await expect(row(page)).toHaveCount(0);

  await unfold(page, "No cover exists");
  await page.getByRole("button", { name: "Remove mark: Night Trains" }).click();
  await expect(page.getByText("Mark removed")).toBeVisible();
  await expect(heading).toContainText("1 without a cover");
  await expect(row(page)).toBeVisible();
  expect(target.musicFile(`${ALBUM}/cover.jpg`)).toBe(false);
});
