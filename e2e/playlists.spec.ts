// Needs TONEARM_BIN and TONEARM_FAKE_MPD.
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

const GROOVE = "https://ice1.somafm.com/groovesalad-128-mp3";
const DRONE = "https://ice1.somafm.com/dronezone-128-mp3";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({
    library: "demo",
    playlists: { "SomaFM Groove Salad": [GROOVE], "SomaFM Drone Zone": [DRONE] },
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

async function entries(page: Page, name: string): Promise<string[]> {
  const r = await page.request.get(`${target.url}/api/playlists/tracks?name=${encodeURIComponent(name)}`);
  if (!r.ok()) return [];
  return (await r.json()).tracks.map((t: { uri: string }) => t.uri);
}

const toast = (page: Page) => page.locator(".toast");

test("the playlists copied from the old server are listed and play", async ({ page }) => {
  await open(page, "#/music/playlists");
  await expect(page.locator(".pill")).toHaveCount(0);
  const rows = page.locator("main .list .row");
  await expect(rows).toHaveText([/SomaFM Drone Zone\s*1 track/, /SomaFM Groove Salad\s*1 track/]);
  await rows.filter({ hasText: "Groove Salad" }).click();
  await expect(page.locator("#h-pl")).toHaveText("SomaFM Groove Salad");
  await expect(page.locator("ol.tracks li")).toContainText(["Stream"]);
  await page.locator("section.head").getByRole("button", { name: "Play", exact: true }).click();
  await open(page, "#/queue");
  await expect(page.locator("main")).toContainText(GROOVE);
});

test("a playlist from creation to deletion", async ({ page }) => {
  await open(page, "#/music/playlists");
  await page.waitForFunction(() => performance.getEntriesByName("ta:library").length > 0);

  await page.getByRole("button", { name: "New playlist" }).click();
  const create = page.getByRole("dialog", { name: "New playlist" });
  await create.getByLabel("Name").fill("E2E Mix");
  await create.getByRole("button", { name: "Create" }).click();
  await expect(page.getByRole("link", { name: /E2E Mix/ })).toContainText("Empty");

  await open(page, "#/music/artists");
  await page.locator(".al a.row").first().click({ timeout: 30_000 });
  await page.locator("a.tile").first().click();
  const add = page.getByRole("dialog", { name: "Add to playlist" });
  await page.getByRole("button", { name: "Add album to a playlist" }).click();
  await add.getByRole("button", { name: /E2E Mix/ }).click();
  await expect(toast(page)).toContainText("Added 5 tracks");
  await expect(add).toBeHidden();
  const album = await entries(page, "E2E Mix");
  expect(album).toHaveLength(5);
  await page.getByRole("button", { name: "Add album to a playlist" }).click();
  await add.getByRole("button", { name: /E2E Mix/ }).click();
  await expect(toast(page)).toContainText("All 5 are already in the playlist");
  await page.getByRole("button", { name: "Add Harbour to a playlist" }).click();
  await expect(add).toContainText("Harbour");
  await add.getByRole("button", { name: /E2E Mix/ }).click();
  await expect(toast(page)).toContainText("Already in the playlist");
  expect(await entries(page, "E2E Mix")).toEqual(album);

  await open(page, "#/music/playlists");
  const row = page.getByRole("link", { name: /E2E Mix/ });
  await expect(row).toContainText("5 tracks");
  await row.click();
  await expect(page.locator("#h-pl")).toHaveText("E2E Mix");
  await expect(page.locator(".pill")).toHaveCount(0);
  const rows = page.locator("ol.tracks li");
  await expect(rows).toHaveCount(5);
  await expect(rows.first()).toContainText("Opening");

  await page.getByRole("button", { name: "Move Opening down" }).click();
  await expect(rows.first()).toContainText("Harbour");
  await page.getByRole("button", { name: "Remove Closing from the playlist" }).click();
  await expect(rows).toHaveCount(4);
  await toast(page).getByRole("button", { name: "Undo" }).click();
  await expect(rows).toHaveCount(5);
  await expect(rows.last()).toContainText("Closing");
  expect(await entries(page, "E2E Mix")).toEqual([album[1], album[0], ...album.slice(2)]);

  await rows.nth(2).locator(".row").click();
  await expect(page.locator("#np-title")).toHaveText("Paper Moon");

  await page.getByRole("button", { name: "Playlist options" }).click();
  const menu = page.getByRole("dialog", { name: "Playlist options" });
  await menu.getByLabel("Name").fill("E2E Drive");
  await menu.getByRole("button", { name: "Rename" }).click();
  await expect(page.locator("#h-pl")).toHaveText("E2E Drive");
  expect(await entries(page, "E2E Mix")).toEqual([]);
  await page.getByRole("button", { name: "Playlist options" }).click();
  await menu.getByRole("button", { name: "Add to queue" }).click();
  await expect(toast(page)).toContainText("Added to queue");

  await page.getByRole("button", { name: "Playlist options" }).click();
  await menu.getByRole("button", { name: "Delete playlist" }).click();
  await expect(page.locator("#h-pl")).toHaveText("E2E Drive");
  await menu.getByRole("button", { name: "Tap again to delete" }).click();
  await expect(page).toHaveURL(/#\/music\/playlists$/);
  await expect(page.locator("main .list .row")).toHaveCount(2);
});

test("the queue and the playing track can be added to a playlist", async ({ page }) => {
  await open(page, "#/queue");
  await page.getByRole("button", { name: "Add to playlist" }).click();
  const add = page.getByRole("dialog", { name: "Add to playlist" });
  await add.getByRole("button", { name: "New playlist" }).click();
  await add.getByLabel("Name").fill("From the queue");
  await add.getByRole("button", { name: "Create and add" }).click();
  await expect(toast(page)).toContainText(/^Added \d+ tracks?/);
  const queued = await entries(page, "From the queue");
  expect(queued.length).toBeGreaterThan(0);

  await page.locator(".np-open").click();
  await page.getByRole("button", { name: "Add to a playlist" }).click();
  await add.getByRole("button", { name: /From the queue/ }).click();
  await expect(toast(page)).toContainText("Already in the playlist");
  expect(await entries(page, "From the queue")).toEqual(queued);
});

test("a name that cannot be a file name is refused in words", async ({ page }) => {
  await open(page, "#/music/playlists");
  await page.getByRole("button", { name: "New playlist" }).click();
  const create = page.getByRole("dialog", { name: "New playlist" });
  await create.getByLabel("Name").fill("a/b");
  await create.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText(/cannot contain a slash/)).toBeVisible();
});

test("an automation offers the server's playlists", async ({ page }) => {
  await open(page, "#/settings/automations");
  await page.getByRole("button", { name: "New automation" }).click();
  await page.locator("button.act.two").first().click();
  const offered = () => page.evaluate(() => [...document.querySelectorAll("#playlist-names option")].map((o) => (o as HTMLOptionElement).value));
  await expect.poll(offered).toContain("SomaFM Groove Salad");
  expect(await offered()).not.toContain("Morning");
  await expect(page.locator("main")).toContainText(`play '${(await offered())[0]}'`);
});

test("a newer notice keeps its full time and its Undo", async ({ page }) => {
  await open(page, "#/music/playlists");
  await page.locator("main .list .row").filter({ hasText: "Drone Zone" }).click();
  const rows = page.locator("ol.tracks li");
  await expect(rows).toHaveCount(1);
  await page.getByRole("button", { name: "Playlist options" }).click();
  await page.getByRole("dialog", { name: "Playlist options" }).getByRole("button", { name: "Add to queue" }).click();
  await expect(toast(page)).toContainText("Added to queue");
  await page.waitForTimeout(1500);
  await page.getByRole("button", { name: /^Remove .* from the playlist$/ }).first().click();
  await expect(rows).toHaveCount(0);
  await expect(toast(page)).toContainText("Removed");
  await page.waitForTimeout(3500);
  await expect(toast(page)).toHaveClass(/\bshow\b/);
  await expect(toast(page)).toContainText("Removed");
  await toast(page).getByRole("button", { name: "Undo" }).click();
  await expect(rows).toHaveCount(1);
});
