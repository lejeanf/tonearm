/**
 * Music › Trash on a real server: the hidden trash of an older version becomes the visible
 * folder at start, the copies an older version set aside move into it, items the list does
 * not know are shown apart and can be deleted, entries are restored, and Empty trash deletes
 * the rest. The job card is checked on mocked answers: it follows the job by itself and shows
 * it on a page opened while it runs.
 *
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
 */
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

const OLD = "Old Band/Old Album/01 Old Song.flac";
const OTHER = "Old Band/Old Album/02 Other Song.flac";
const GHOST = "Ghost Band/Ghost Album/01 Ghost.flac";
const entry = (title: string) => ({ since_ms: 1_700_000_000_000, title, artist: "Old Band", album: "Old Album", bytes: 9 });

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({
    library: "duplicates",
    env: { TONEARM_COVER_SOURCES: "false" },
    files: {
      "duplicates.json": JSON.stringify({ aside: { [OLD]: entry("Old Song"), [OTHER]: entry("Other Song") } }),
    },
    audio: {
      [`.tonearm-removed/${OLD}`]: Buffer.from("old audio"),
      [`.tonearm-removed/${OTHER}`]: Buffer.from("other audi"),
      [`.tonearm-trash/900/${GHOST}`]: Buffer.from("ghost"),
      ".tonearm-trash/notes/readme.txt": Buffer.from("by hand"),
    },
  });
});
test.afterAll(async () => {
  await target?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD (TONEARM_BIN, TONEARM_FAKE_MPD)");
});

async function open(page: Page) {
  await page.goto(`${target.url}/#/music/trash`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
}

async function axe(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

test("the trash is a visible folder that holds the old trash and the old set-aside copies, and it empties", async ({ page }) => {
  await open(page);
  const listed = page.getByRole("list", { name: "In the trash" });
  await expect(listed.getByRole("listitem")).toHaveCount(2);
  await expect(listed).toContainText("Old Song");
  await expect(listed).toContainText(OLD);
  expect(target.trashed(OLD)).toBe(true);
  expect(target.musicFile(`.tonearm-removed/${OLD}`)).toBe(false);
  expect(target.musicFile(`_Tonearm_Trash/900/${GHOST}`), "the old trash was renamed").toBe(true);
  expect(target.musicFile(`.tonearm-trash/900/${GHOST}`)).toBe(false);
  expect(target.musicFile("_Tonearm_Trash/.mpdignore")).toBe(true);
  await expect(page.getByText(/The trash is the folder .*_Tonearm_Trash, at the top of the music folder\./)).toBeVisible();
  await expect(page.getByRole("heading", { name: /^2 songs · / })).toBeVisible();

  const unlisted = page.getByRole("list", { name: "Not in the list" });
  await expect(unlisted.getByRole("listitem")).toHaveCount(2);
  await expect(unlisted.getByRole("button", { name: /^Restore/ })).toHaveCount(0);
  await axe(page);

  await unlisted.getByRole("button", { name: "Delete notes" }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await expect(confirm).toContainText("Delete notes (");
  await confirm.getByRole("button", { name: "Delete for good" }).click();
  await expect(unlisted.getByRole("listitem")).toHaveCount(1);
  expect(target.musicFile("_Tonearm_Trash/notes/readme.txt")).toBe(false);

  await page.getByRole("checkbox", { name: `Select ${OLD}` }).check();
  await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Restore 1" }).click();
  await expect.poll(() => target.musicFile(OLD)).toBe(true);
  await expect(page.getByText("Restored", { exact: true })).toBeVisible();
  await expect(listed.getByRole("listitem")).toHaveCount(1);

  await page.getByRole("button", { name: "Empty trash" }).click();
  await expect(confirm).toContainText("Delete 1 song and 1 unlisted folder (");
  await confirm.getByRole("button", { name: "Delete for good" }).click();
  await expect(page.getByText("The trash is empty.")).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole("status").filter({ hasText: "2 of 2 deleted" })).toBeVisible();
  expect(target.trashed(OTHER)).toBe(false);
  expect(target.musicFile(`_Tonearm_Trash/900/${GHOST}`)).toBe(false);
  expect(target.musicFile(OLD)).toBe(true);
});

test("a running job shows how far it is, with Stop, and locks the buttons", async ({ page }) => {
  let stopped = false;
  await page.route("**/api/trash/stop", (route) => {
    stopped = true;
    return route.fulfill({ status: 204 });
  });
  const job = () => ({ running: true, what: "Restoring", done: 3, total: 40, current: "Band/Album/01 Song.flac", moved: 3, errors: 0, stoppable: true, stopping: stopped });
  await page.route("**/api/trash/job", (route) => route.fulfill({ json: { job: job(), retry: false } }));
  await page.route("**/api/trash", (route) =>
    route.fulfill({
      json: {
        items: [{ id: 5, title: "Song", artist: "Band", files: 1, bytes: 9, since_ms: 0, kind: "song", album: "Album", path: "Band/Album/01 Song.flac" }],
        bytes: 9,
        ghosts: [],
        left_behind: 2,
        writable: true,
        job: job(),
      },
    }),
  );
  await open(page);
  const card = page.getByRole("region", { name: "Progress" });
  await expect(card).toContainText("Restoring 3 of 40…");
  await expect(page.getByText("2 files could not move from the old set-aside folder")).toBeVisible();
  await expect(page.getByRole("link", { name: "Settings › Activity" })).toHaveAttribute("href", "#/settings/activity");
  await expect(page.getByRole("button", { name: "Empty trash" })).toBeDisabled();
  await expect(page.getByRole("button", { name: "Restore Song" })).toBeDisabled();
  await axe(page);
  await card.getByRole("button", { name: "Stop" }).click();
  await expect(card).toContainText("Stopping after this file…");
  expect(stopped).toBe(true);
});

test("the card follows a running job by itself, and the list is read again only when it ends", async ({ page }) => {
  let reads = 0;
  let asks = 0;
  let running = true;
  const song = (id: number) => ({
    id, title: `Song ${id}`, artist: "Band", files: 1, bytes: 9, since_ms: 0, kind: "song", album: "Album", path: `Band/Album/0${id} Song.flac`,
  });
  const job = () => ({
    running, what: "Restoring", done: asks, total: 40, current: "", moved: 0, errors: running ? 0 : 2, stoppable: true, stopping: false,
    summary: running ? "" : "38 of 40 restored, 2 failed",
    failed: running ? [] : ["Song 2: something is there again. Move it away first.", "Song 3: the music folder is read-only"],
  });
  await page.route("**/api/trash/job", (route) => {
    asks += 1;
    if (asks === 2) return route.abort();
    return route.fulfill({ json: { job: job(), retry: !running } });
  });
  let retried = 0;
  await page.route("**/api/trash/retry", (route) => {
    retried += 1;
    return route.fulfill({ status: 202, json: job() });
  });
  await page.route("**/api/trash", (route) => {
    reads += 1;
    return route.fulfill({
      json: { items: [song(1), song(2), song(3)], bytes: 27, ghosts: [], left_behind: 0, writable: true, folder: "/music/_Tonearm_Trash", job: job(), retry: !running },
    });
  });
  await open(page);
  const card = page.getByRole("region", { name: "Progress" });
  await expect(card, "a page opened while a job runs shows it").toContainText(/Restoring \d+ of 40…/);
  const second = page.getByRole("checkbox", { name: "Select Band/Album/02 Song.flac" });
  await second.check();
  await second.evaluate((e) => e.setAttribute("data-mark", "same"));
  await expect.poll(() => asks, { timeout: 10_000 }, "an answer that failed does not end the follow-up").toBeGreaterThanOrEqual(4);
  await expect(card).toContainText(/Restoring ([4-9]|\d\d) of 40…/);
  expect(reads, "the list is not read again while the job runs").toBe(1);
  await expect(second).toBeChecked();
  await expect(second, "the same element, not one drawn again").toHaveAttribute("data-mark", "same");

  running = false;
  await expect(page.getByRole("status").filter({ hasText: "38 of 40 restored, 2 failed" })).toBeVisible({ timeout: 10_000 });
  await expect.poll(() => reads).toBe(2);
  const problems = page.getByRole("list", { name: "Problems" });
  await expect(problems.getByRole("listitem")).toHaveCount(2);
  await expect(problems).toContainText("Song 3: the music folder is read-only");
  await axe(page);
  await page.getByRole("button", { name: "Retry failed" }).click();
  await expect.poll(() => retried).toBe(1);
});
