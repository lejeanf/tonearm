import { expect, test, type Page } from "@playwright/test";
import { expectNoSeriousAxe, gotoReady, ready, useServer } from "./helpers";

const target = useServer({ library: "genres" }, { needs: "player" });

const open = (page: Page, route: string) => gotoReady(page, `${target.url}/${route}`);
const suggested = (page: Page) => page.getByRole("list", { name: "Added for you" }).getByRole("listitem");
const yours = (page: Page) => page.locator("ul.list:not(.kp-list) > li.split");

async function lastSongOfYours(page: Page) {
  await open(page, "#/queue");
  const n = await yours(page).count();
  await yours(page).nth(n - 1).locator(".row").click();
  await expect(suggested(page)).toHaveCount(10);
}

test.beforeEach(async ({ page }) => {
  await open(page, "#/settings/playback");
  const sw = page.getByRole("switch", { name: /^Keep playing/ });
  if ((await sw.getAttribute("aria-checked")) === "false") await sw.click();
  await expect(sw).toHaveAttribute("aria-checked", "true");
});

test.describe.configure({ mode: "serial" });

test("songs follow the queue with their reasons, on the queue and in the player", async ({ page }) => {
  await lastSongOfYours(page);
  await expect(page.getByText("Added from your library, to follow your queue.")).toBeVisible();
  for (const why of await suggested(page).locator(".why").allTextContents()) expect(why).not.toBe("");
  await expectNoSeriousAxe(page);
  const reason = await suggested(page).first().locator(".why").textContent();
  await suggested(page).first().locator(".row").click();
  await page.goto(`${target.url}/#/music`);
  await page.locator("a.np-open").click();
  const dialog = page.getByRole("dialog", { name: "Player" });
  await expect(dialog.getByText(`Added for you \u00b7 ${reason}`)).toBeVisible();
});

test("not this time takes them away, undo brings them back, resume starts again", async ({ page }) => {
  await open(page, "#/queue");
  const titles = await suggested(page).locator(".rt").allTextContents();
  await page.getByRole("button", { name: "Not this time" }).click();
  await expect(suggested(page)).toHaveCount(0);
  await expect(page.getByText("Not this time: the music stops at the end of this queue.")).toBeVisible();
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(suggested(page).locator(".rt")).toHaveText(titles);
  await page.getByRole("button", { name: "Not this time" }).click();
  await expect(suggested(page)).toHaveCount(0);
  await page.getByRole("button", { name: "Resume" }).click();
  await expect(suggested(page)).toHaveCount(10);
});

test("the switch on the queue page and the one in Settings are the same", async ({ page }) => {
  await open(page, "#/queue");
  await page.getByRole("switch", { name: "Keep playing" }).click();
  await expect(suggested(page)).toHaveCount(0);
  await expect(page.getByText("The music stops at the end of your queue.")).toBeVisible();
  await page.goto(`${target.url}/#/settings/playback`);
  const sw = page.getByRole("switch", { name: /^Keep playing/ });
  await expect(sw).toHaveAttribute("aria-checked", "false");
  await sw.click();
  await page.goto(`${target.url}/#/queue`);
  await expect(page.getByRole("switch", { name: "Keep playing" })).toHaveAttribute("aria-checked", "true");
  await expect(suggested(page)).toHaveCount(10);
});

test("the switch turned back before the server answers keeps the last tap", async ({ page }) => {
  const held: (string | Buffer)[] = [];
  let holding = false;
  let release = () => {};
  await page.routeWebSocket(/\/ws$/, (socket) => {
    const server = socket.connectToServer();
    server.onMessage((m) => (holding ? held.push(m) : socket.send(m)));
    release = () => {
      holding = false;
      for (const m of held.splice(0)) socket.send(m);
    };
  });
  await page.reload();
  await ready(page);
  const sw = page.getByRole("switch", { name: /^Keep playing/ });
  await expect(sw).toHaveAttribute("aria-checked", "true");

  holding = true;
  await sw.click();
  await expect(sw).toHaveAttribute("aria-checked", "false");
  await sw.click();
  await expect.poll(() => held.filter((m) => JSON.parse(String(m)).type === "keep_playing").length).toBeGreaterThan(0);
  release();

  const other = await page.context().newPage();
  await open(other, "#/queue");
  await expect(other.getByRole("switch", { name: "Keep playing" })).toHaveAttribute("aria-checked", "true");
  await other.close();
  await expect(sw).toHaveAttribute("aria-checked", "true");
});

test("a suggestion can be removed and moved", async ({ page }) => {
  await open(page, "#/queue");
  const list = suggested(page);
  await expect(list).toHaveCount(10);
  const title = (n: number) => list.nth(n).locator(".rt");
  const [first, second] = [await title(0).textContent(), await title(1).textContent()];
  await list.nth(0).getByRole("button", { name: /^Move .* down$/ }).click();
  await expect(title(0)).toHaveText(second!);
  await expect(title(1)).toHaveText(first!);
  await list.nth(0).getByRole("button", { name: /^Remove / }).click();
  await expect(list).toHaveCount(9);
  await expect(list.getByText(second!, { exact: true })).toHaveCount(0);
});

test("albums or a radio mix, chosen on the queue page or in Settings", async ({ page }) => {
  await open(page, "#/queue");
  await expect(suggested(page).first()).toBeVisible();
  const mode = page.getByRole("group", { name: "Keep playing with" });
  await expect(mode.getByRole("button", { name: "Radio mix" })).toHaveAttribute("aria-pressed", "true");
  await mode.getByRole("button", { name: "Albums" }).click();
  const albums = suggested(page).locator(".rt small");
  await expect(suggested(page)).toHaveCount(5);
  expect(new Set(await albums.allTextContents()).size).toBe(1);
  await expectNoSeriousAxe(page);
  await page.goto(`${target.url}/#/settings/playback`);
  await expect(mode.getByRole("button", { name: "Albums" })).toHaveAttribute("aria-pressed", "true");
  await mode.getByRole("button", { name: "Radio mix" }).click();
  await page.goto(`${target.url}/#/queue`);
  await expect(suggested(page)).toHaveCount(10);
});

test.describe(() => {
  test.use({ serviceWorkers: "block" });

  test("the radio mix says what it needs and how far it is", async ({ page }) => {
    let status: Record<string, unknown> = { artists: 900, artists_read: 312, artists_unnamed: 14, songs: 9800, songs_heard: 0, sound: "missing" };
    await page.route("**/api/music-map", (r) => r.fulfill({ json: status }));
    await open(page, "#/settings/playback");
    const links = page.getByRole("switch", { name: /^Follow artist links/ });
    const sound = page.getByRole("switch", { name: /^Follow the sound/ });
    await expect(links).toHaveAttribute("aria-checked", "false");
    await expect(sound).toBeDisabled();
    await expect(sound).toContainText("Needs blissify");
    await expect(page.getByText("Artists looked up")).toHaveCount(0);
    await links.click();
    await expect(page.getByText("312 of 900")).toBeVisible();
    await expect(page.getByText("14 artists left out")).toBeVisible();
    status = { ...status, sound: "waiting", songs_heard: 1204 };
    await expect(page.getByText("1,204 of 9,800")).toBeVisible({ timeout: 15_000 });
    await expect(sound).toBeEnabled();
    await expect(sound).toHaveAttribute("aria-checked", "true");
    await links.click();
    await expect(links).toHaveAttribute("aria-checked", "false");
  });
});
