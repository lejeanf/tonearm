import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";
import { doneOf, flac, titlesAudio, trackFile } from "./tag-jobs.mjs";

const small = flac();

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({
    audio: { "Adem/Unknown Album/01.flac": small, "Adem/Unknown Album/02.flac": small },
    env: { TONEARM_COVER_SOURCES: "false" },
    library: "titles",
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

test("titles are offered as a fix, and an album page edits its tags", async ({ page }) => {
  await page.goto(`${target.url}/#/music/tags`);
  const ready = page.getByRole("list", { name: "Ready to fix" });
  await expect(ready.getByRole("listitem").filter({ hasText: "Unknown Album" })).toContainText("replaces title");

  await page.goto(`${target.url}/#/music/artists`);
  await page.getByRole("link", { name: /Adem/ }).first().click();
  await page.getByRole("link", { name: /Unknown Album/ }).first().click();
  await page.getByRole("button", { name: "Edit tags" }).click();
  const editor = page.getByRole("region", { name: "Edit tags" });
  await expect(editor.getByLabel("Title of track 1")).toHaveValue("01 - ADEM - Warning Call");
  const save = editor.getByRole("button", { name: "Save" });
  await expect(save).toBeDisabled();
  await editor.getByLabel("Genre").fill("Folk");
  await editor.getByLabel("Title of track 1").fill("Warning Call");
  await editor.getByLabel("Number of track 1").fill("1");
  await expect(editor.getByText("4 changes")).toBeVisible();
  await axe(page);
  await save.click();
  const look = page.getByRole("dialog", { name: "Save these changes?" });
  await expect(look.getByRole("list", { name: "Changes to write" })).toContainText("01 - ADEM - Warning Call → Warning Call");
  await axe(page);
  await look.getByRole("button", { name: "Write tags" }).click();
  await expect(page.getByText("Tags saved.")).toBeVisible();
  await expect(editor).toHaveCount(0, { timeout: 15_000 });

  await page.goto(`${target.url}/#/music/tags`);
  await page.getByRole("button", { name: "Changes" }).click();
  const change = page.getByRole("list", { name: "Changes" }).getByRole("listitem").filter({ hasText: "Edit: Adem" });
  await expect(change).toContainText("2 files");
  await change.getByRole("button", { name: "Undo" }).click();
  await page.getByRole("dialog", { name: "Please confirm" }).getByRole("button", { name: "Undo" }).click();
  await expect(change).toContainText("undone");
  await expect(page.getByRole("status").filter({ hasText: "Undid the tag changes in 2 tracks" })).toBeVisible();

  await page.goto(`${target.url}/#/settings/activity`);
  await expect(page.getByRole("list", { name: "Today" })).toContainText("Wrote tags in 2 tracks: Edit: Adem · Unknown Album");
});

async function openEditor(page: Page, url: string, album: RegExp) {
  await page.goto(`${url}/#/music/artists`);
  await page.getByRole("link", { name: /Adem/ }).first().click();
  await page.getByRole("link", { name: album }).first().click();
  await page.getByRole("button", { name: "Edit tags" }).click();
  return page.getByRole("region", { name: "Edit tags" });
}

async function writeGenre(page: Page, editor: ReturnType<Page["getByRole"]>) {
  await editor.getByLabel("Genre").fill("Folk");
  await editor.getByRole("button", { name: "Save" }).click();
  await page.getByRole("dialog", { name: "Save these changes?" }).getByRole("button", { name: "Write tags" }).click();
}

test.describe("a tag write that takes a while or partly fails", () => {
  let server: Awaited<ReturnType<typeof startServer>> | undefined;
  test.afterEach(async () => {
    await server?.stop();
    server = undefined;
  });

  async function start(tracks: number, size: number) {
    server = await startServer({
      audio: titlesAudio(1, tracks, size),
      env: { TONEARM_COVER_SOURCES: "false" },
      library: `titles:1x${tracks}`,
    });
    return server;
  }

  test("the editor shows what failed and writes it again", async ({ page }) => {
    const t = await start(3, 64);
    t.setMode(trackFile(1, 2), 0o444);
    const editor = await openEditor(page, t.url, /Set 01/);
    await writeGenre(page, editor);
    await expect(editor.getByRole("status").filter({ hasText: "2 of 3 tracks fixed, 1 failed" })).toBeVisible();
    await expect(editor.getByRole("list", { name: "Problems" })).toContainText(`The file is read-only: ${trackFile(1, 2)}`);
    await axe(page);
    t.setMode(trackFile(1, 2), 0o644);
    await editor.getByRole("button", { name: "Retry failed (1)" }).click();
    await expect(page.getByText("Tags saved.")).toBeVisible();
    await expect(editor).toHaveCount(0, { timeout: 15_000 });
    await page.goto(`${t.url}/#/music/tags`);
    await expect(page.getByRole("status").filter({ hasText: "Wrote tags in 1 track" })).toBeVisible();
    await expect(page.getByRole("button", { name: /Retry failed/ })).toHaveCount(0);
  });

  test("the editor's write shows its progress, also on another page and after a reload", async ({ page }) => {
    const t = await start(3000, 64);
    const editor = await openEditor(page, t.url, /Set 01/);
    await writeGenre(page, editor);
    const card = page.getByRole("region", { name: "Progress" });
    await expect(card).toContainText(/Writing tags [\d,]+ of 3,000/);
    await expect(card.getByRole("button", { name: "Stop" })).toBeVisible();
    await page.route("**/api/tidy/work", (route) => route.abort());
    const cut = await doneOf(card);
    await expect.poll(() => doneOf(card)).toBeGreaterThan(cut + 20);
    await page.unroute("**/api/tidy/work");
    await page.goto(`${t.url}/#/music/tags`);
    await expect(card).toContainText(/of 3,000/);
    const before = await doneOf(card);
    await expect.poll(() => doneOf(card)).toBeGreaterThan(before);
    await page.reload();
    await expect(card).toContainText(/of 3,000/);
    const reloaded = await doneOf(card);
    await expect.poll(() => doneOf(card)).toBeGreaterThan(reloaded);
    await expect(page.getByRole("status").filter({ hasText: "Wrote tags in 3,000 tracks" })).toBeVisible({ timeout: 90_000 });
    await expect(card).toHaveCount(0);
  });
});
