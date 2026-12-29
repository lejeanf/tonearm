import { expect, test, type Page } from "@playwright/test";
import { expectNoSeriousAxe, gotoReady, useServer } from "./helpers";
import { flac } from "./tag-jobs.mjs";

const ALBUMS = ["First Light", "Harbour", "Siding", "Terminus", "Winter Maps"];
const PHONE = { width: 375, height: 740 };

const songs = (album: string) => [1, 2, 3].map((n) => `Nova/${album}/0${n}.flac`);
const audio = Object.fromEntries(ALBUMS.flatMap((album) => songs(album).map((file) => [file, flac()])));
audio[songs("Siding")[1]] = Buffer.from("this is not a song");

const target = useServer({ audio, env: { TONEARM_COVER_SOURCES: "false" }, library: "undated" }, { needs: "player" });

const wide = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);

async function written(page: Page): Promise<Record<string, string>> {
  const work = await (await page.request.get(`${target.url}/api/tidy/work`)).json();
  const out: Record<string, string> = {};
  for (const batch of work.batches.filter((b: { undone: boolean }) => !b.undone).reverse()) {
    const { changes } = await (await page.request.get(`${target.url}/api/tidy/batch/${batch.id}`)).json();
    for (const c of changes) out[`${c.file} ${c.field}`] = c.new;
  }
  return out;
}

test("five albums are written in a row on a phone without waiting, and the refused file is named", async ({ page }) => {
  await page.setViewportSize(PHONE);
  await gotoReady(page, `${target.url}/#/music/tags`);
  await expect(page.getByRole("heading", { name: /^Needs you · 5/ })).toBeVisible();
  const list = page.getByRole("list", { name: "Needs you" });
  await expect(list.getByRole("listitem")).toHaveCount(5);
  await expect(list.getByRole("listitem").first()).toContainText("no year");
  expect(await wide(page)).toBeLessThanOrEqual(0);
  await expectNoSeriousAxe(page);

  await page.getByRole("button", { name: "Start", exact: true }).click();
  const step = page.getByRole("region", { name: "Needs you" });
  let write = () => {};
  const held = new Promise<void>((resolve) => (write = resolve));
  for (const [i, album] of ALBUMS.entries()) {
    await expect(step.getByRole("heading")).toContainText(album);
    await expect(step).toContainText(`${i + 1} of 5`);
    const year = step.getByRole("textbox", { name: "Year", exact: true });
    await expect(year).toHaveValue("");
    await expect(step.getByRole("button", { name: "Write and next" })).toHaveCount(0);
    await year.fill(`${1990 + i}`);
    if (i === 0) {
      await step.getByRole("textbox", { name: "Title of track 2" }).fill("High Tide");
      expect(await wide(page)).toBeLessThanOrEqual(0);
      await expectNoSeriousAxe(page);
      await page.route("**/api/tidy/work", async (route) => {
        await held;
        await route.continue();
      });
    }
    await step.getByRole("button", { name: "Write and next" }).click();
    if (i === 1) {
      const asked = page.waitForEvent("dialog", { timeout: 5000 });
      await page.close({ runBeforeUnload: true });
      const dialog = await asked;
      expect(dialog.type()).toBe("beforeunload");
      await dialog.dismiss();
      write();
    }
  }
  await expect(step).toContainText("4 written · 1 not written · 0 skipped · 0 left", { timeout: 30_000 });
  const refused = step.getByRole("alert");
  await expect(refused).toContainText(/^Siding was not written: .*02\.flac/);
  await expect(refused).not.toContainText("os error");
  await expectNoSeriousAxe(page);

  const free = () => page.evaluate(() => window.dispatchEvent(new Event("beforeunload", { cancelable: true })));
  await expect.poll(free, { message: "nothing waits any more" }).toBe(true);

  const now = await written(page);
  for (const [i, album] of ALBUMS.entries()) {
    const wanted = songs(album).filter((f) => f !== songs("Siding")[1]);
    for (const file of wanted) expect(now[`${file} Year`], file).toBe(`${1990 + i}`);
  }
  expect(now[`${songs("First Light")[1]} Title`]).toBe("High Tide");
  expect(now[`${songs("Siding")[1]} Year`]).toBeUndefined();

  await refused.getByRole("button", { name: "Go back to Siding" }).click();
  await expect(step.getByRole("heading")).toContainText("Siding");
  await expect(step.getByRole("textbox", { name: "Year", exact: true })).toBeVisible();
  await step.getByRole("button", { name: "‹ All albums" }).click();
  await expect(list.getByRole("listitem").filter({ hasText: "Siding" })).toContainText(/1 file not written: \S/);
});

for (const size of [{ name: "desktop", width: 1280, height: 800 }, { name: "phone", ...PHONE }]) {
  test(`one value is written to several albums at once, ${size.name}`, async ({ page }) => {
    await page.setViewportSize(size);
    const genre = `Genre ${size.name}`;
    await gotoReady(page, `${target.url}/#/music/tags`);
    await page.getByRole("button", { name: "Select", exact: true }).click();
    const bar = page.getByRole("group", { name: "Change the selected albums" });
    await expect(bar).toContainText("Tick the albums to change");
    await expect(bar.getByRole("button", { name: /^Write/ })).toHaveCount(0);
    await page.getByRole("checkbox", { name: "Choose Harbour" }).check();
    await page.getByRole("list", { name: "Needs you" }).getByRole("button", { name: /^Terminus/ }).click();
    await expect(page.getByRole("checkbox", { name: "Choose Terminus" })).toBeChecked();
    await expect(bar).toContainText("2 selected");
    await bar.getByRole("combobox", { name: "Tag to change" }).selectOption("Genre");
    await bar.getByRole("textbox", { name: "New value" }).fill(genre);
    expect(await wide(page)).toBeLessThanOrEqual(0);
    await expectNoSeriousAxe(page);
    await bar.getByRole("button", { name: "Write to 2 albums" }).click();
    const confirm = page.getByRole("dialog", { name: "Please confirm" });
    await expect(confirm).toContainText(`Set genre to “${genre}” on 6 tracks of 2 albums?`);
    await confirm.getByRole("button", { name: "Write tags" }).click();
    await expect.poll(async () => Object.entries(await written(page)).filter(([, v]) => v === genre).map(([k]) => k).sort()).toEqual(
      ["Harbour", "Terminus"].flatMap((album) => songs(album).map((f) => `${f} Genre`)),
    );
  });
}

test("a file refused by a change to several albums is named in the list at once", async ({ page }) => {
  await page.route("**/api/tidy", async (route) => {
    const response = await route.fetch();
    const json = await response.json();
    if (!sent) for (const album of json.albums) delete album.refused;
    await route.fulfill({ response, json });
  });
  let sent = false;
  await gotoReady(page, `${target.url}/#/music/tags`);
  const row = page.getByRole("list", { name: "Needs you" }).getByRole("listitem").filter({ hasText: "Siding" });
  await expect(row).toBeVisible();
  await expect(row).not.toContainText("not written");
  await page.getByRole("button", { name: "Select", exact: true }).click();
  await page.getByRole("checkbox", { name: "Choose Siding" }).check();
  const bar = page.getByRole("group", { name: "Change the selected albums" });
  await bar.getByRole("combobox", { name: "Tag to change" }).selectOption("Genre");
  await bar.getByRole("textbox", { name: "New value" }).fill("Sea Song");
  await bar.getByRole("button", { name: "Write to 1 album" }).click();
  sent = true;
  await page.getByRole("dialog", { name: "Please confirm" }).getByRole("button", { name: "Write tags" }).click();
  await expect(row).toContainText(/1 file not written: \S/, { timeout: 15_000 });
});

test("artists without a MusicBrainz id are linked: the certain ones together, the others one by one", async ({ page }) => {
  const id = (n: number) => `${n}`.repeat(8) + "-1111-4111-8111-111111111111";
  const found = (n: number, name: string, about: string, albums: string[]) => ({ id: id(n), name, about, albums });
  const one = (key: string, name: string, lookup: string, list: object[]) => ({ key, name, albums: [`${name} Songs`], tracks: 9, lookup, found: list });
  const state = {
    artists: [
      one("nova", "Nova", "confident", [found(1, "Nova", "Canada", ["Nova Songs"])]),
      one("ebb", "Ebb", "choose", [found(2, "Ebb", "duo from Bergen", []), found(3, "Ebb", "rapper", ["Ebb Songs"])]),
      one("tide", "Tide", "nothing", []),
    ],
  };
  const sent: unknown[] = [];
  await page.route("**/api/tidy/artists**", (route) => {
    if (route.request().method() === "POST") {
      const body = route.request().postDataJSON();
      sent.push([new URL(route.request().url()).pathname, body]);
      const gone = (body.artists ?? []).map((a: { key: string }) => a.key);
      state.artists = state.artists.filter((a) => !gone.includes(a.key));
      return route.fulfill({ status: 204 });
    }
    return route.fulfill({ json: { artists: state.artists, job: { running: false, done: 0, total: 0, current: "" }, online: true } });
  });
  await page.setViewportSize(PHONE);
  await gotoReady(page, `${target.url}/#/music/tags`);
  await page.getByRole("button", { name: "Artists", exact: true }).click();
  const part = page.getByRole("region", { name: "Artists without a MusicBrainz id" });
  await expect(part.getByRole("heading")).toContainText("3 artists without a MusicBrainz id");
  await part.getByText("1 artist is certain: see before and after").click();
  await expect(part.getByRole("list", { name: "Certain artists" })).toContainText("has Nova Songs");
  await expectNoSeriousAxe(page);

  const list = part.getByRole("list", { name: "Artists to link" });
  await expect(list.getByRole("listitem")).toHaveCount(2);
  await list.getByRole("button", { name: /^Ebb/ }).click();
  await expect(list.getByRole("radio").first()).not.toBeChecked();
  await expect(list.getByRole("button", { name: "Link and next" })).toHaveCount(0);
  await list.getByRole("radio", { name: /rapper/ }).check();
  await expect(list).toContainText("AfterEbb · rapper");
  expect(await wide(page)).toBeLessThanOrEqual(0);
  await expectNoSeriousAxe(page);
  await list.getByRole("button", { name: "Link and next" }).click();
  await expect.poll(() => sent).toEqual([["/api/tidy/artists/link", { artists: [{ key: "ebb", id: id(3) }] }]]);

  const own = list.getByRole("textbox", { name: "MusicBrainz link of the artist" });
  await own.fill("https://musicbrainz.org/artist/nothing");
  await expect(list.getByRole("button", { name: "Link and next" })).toHaveCount(0);
  await own.fill(`https://musicbrainz.org/artist/${id(4)}`);
  await list.getByRole("button", { name: "Link and next" }).click();
  await expect.poll(() => sent[1]).toEqual(["/api/tidy/artists/link", { artists: [{ key: "tide", id: id(4) }] }]);

  await part.getByRole("button", { name: "Link 1 artist" }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await expect(confirm).toContainText("Write the MusicBrainz id of 1 artist into all their albums?");
  await confirm.getByRole("button", { name: "Write tags" }).click();
  await expect.poll(() => sent[2]).toEqual(["/api/tidy/artists/link", { artists: [{ key: "nova", id: id(1) }] }]);
});
