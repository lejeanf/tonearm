import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";
import { doneOf, titlesAudio, trackFile } from "./tag-jobs.mjs";
import { expectNoSeriousAxe, gotoReady, logged, ready, useServer } from "./helpers";

const FILE = "Sample Quartet/Night Trains/01 Platform.flac";
const NO_ARTISTS = { artists: [], job: { running: false, done: 0, total: 0, current: "" }, online: true };

const target = useServer({
  music: [FILE],
  env: { TONEARM_COVER_SOURCES: "false" },
  library: "demo",
}, { needs: "player" });

async function open(page: Page) {
  await gotoReady(page, `${target.url}/#/music/tags`);
}

test("an album with missing tags is listed and unfolds in place", async ({ page }) => {
  await open(page);
  const row = page.getByRole("list", { name: "Ready to fix" }).getByRole("listitem").filter({ hasText: "Night Trains" });
  await expect(row).toContainText("adds album artist");
  await expect(row.getByRole("button", { name: /^(Fix|Preview): Night Trains$/ })).toBeVisible();
  await expectNoSeriousAxe(page);
  await row.getByRole("button", { name: /^Night Trains/ }).click();
  await expect(row.getByText(/^Sample Quartet\/Night Trains · \d+ changes?/)).toBeVisible();
  await expect(row.getByRole("button", { name: /Look up/ })).toHaveCount(0);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expectNoSeriousAxe(page);
});

test("certain albums are apart, and the bulk fix sends exactly them", async ({ page }) => {
  const album = (id: string, title: string, lookup: string, sure: object | null) => ({
    id,
    title,
    artist: "Sample Quartet",
    folder: `Sample Quartet/${title}`,
    tracks: 9,
    issues: ["year", "mb_id"],
    lookup,
    sure,
  });
  const overview = {
    tracks: 40,
    scanned: 4,
    counts: [],
    albums: [
      album("a", "Added", "confident", { version: 1, adds: ["Year"], replaces: [], files: 9 }),
      album("b", "Replaced", "confident", { version: 2, adds: [], replaces: ["Year"], files: 2 }),
      album("c", "Doubtful", "choose", null),
      { ...album("d", "Unlinked", "not", null), issues: ["mb_id"] },
    ],
    spellings: [{ names: [{ name: "Salt & Cedar", tracks: 46 }, { name: "Salt and Cedar", tracks: 9 }] }],
    job: { running: false, done: 0, total: 0, current: "" },
    online: true,
  };
  const work = { writable: true, why: "", status: { running: false, what: "", done: 0, total: 0, failed: [] }, batches: [] };
  const candidate = (year: number, country: string) => ({
    source: "MusicBrainz search",
    label: "",
    release: { artist: "Sample Quartet", title: "Doubtful", year, format: "CD", country, tracks: 9 },
    confident: false,
    changes: ["x/2.flac", "x/10.flac"].map((file) => ({ file, field: "Year", old: "", new: `${year}` })),
  });
  const row = (file: string, track: number, title: string) => ({
    file,
    title,
    artist: "Sample Quartet",
    album_artist: "Sample Quartet",
    album: "Doubtful",
    genre: "Folk",
    track,
    disc: 0,
    year: null,
  });
  const tags = { writable: true, why: "", rows: [row("x/10.flac", 10, "Tenth"), row("x/2.flac", 2, "Second")] };
  const doubtful = { album: overview.albums[2], version: "v", note: null, files: ["x/10.flac", "x/2.flac"], candidates: [candidate(1998, "GB"), candidate(2011, "FR")] };
  const sent: unknown[] = [];
  await page.route("**/api/tidy**", (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/tidy/artists") return route.fulfill({ json: NO_ARTISTS });
    if (path === "/api/tidy/tags") return route.fulfill({ json: tags });
    if (route.request().method() === "POST") {
      sent.push([path, route.request().postDataJSON()]);
      return route.fulfill({ status: 204 });
    }
    if (path === "/api/tidy/album/c") return route.fulfill({ json: doubtful });
    return route.fulfill({ json: path === "/api/tidy/work" ? work : overview });
  });
  await open(page);
  const ready = page.getByRole("list", { name: "Ready to fix" });
  await expect(ready.getByRole("listitem").filter({ hasText: "Replaced" })).toContainText("replaces year");
  await expect(page.getByRole("list", { name: "Needs you" }).getByRole("button", { name: /^Doubtful/ })).toBeVisible();
  await expect(page.getByText("Unlinked")).toHaveCount(0);
  const arrow = async (list: string) => {
    const box = (await page.getByRole("list", { name: list }).locator(".c-tog").first().boundingBox())!;
    return Math.round(box.x + box.width);
  };
  expect(await arrow("Needs you")).toBe(await arrow("Ready to fix"));
  await page.getByRole("button", { name: "Only not linked to MusicBrainz · 1" }).click();
  await expect(page.getByRole("list", { name: "Only not linked to MusicBrainz" })).toContainText("Unlinked");
  await expectNoSeriousAxe(page);
  await expect(page.getByRole("heading", { name: /^2 albums to fix · 11 tracks/ })).toBeVisible();
  await page.getByRole("button", { name: "Fix 2 albums", exact: true }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await expect(confirm).toContainText("Write tags into 11 tracks of 2 albums?");
  await expect(confirm).toContainText("1 of them also replaces values");
  await confirm.getByRole("button", { name: "Write tags" }).click();
  await expect.poll(() => sent).toEqual([
    ["/api/tidy/apply-confident", { albums: [{ id: "a", version: 1 }, { id: "b", version: 2 }] }],
  ]);

  await page.getByRole("list", { name: "Needs you" }).getByRole("button", { name: /^Doubtful/ }).click();
  const step = page.getByRole("region", { name: "Needs you" });
  const from = step.getByRole("combobox", { name: "Suggestion" });
  const year = step.getByRole("textbox", { name: "Year", exact: true });
  await expect(from).toHaveValue("0");
  await expect(year).toHaveValue("1998");
  await from.selectOption("1");
  await expect(year).toHaveValue("2011");
  await expect(step.getByRole("textbox", { name: /^Title of track/ })).toHaveCount(2);
  await expect(step.getByRole("textbox", { name: "Title of track 1" })).toHaveValue("Second");
  await expect(step.getByRole("textbox", { name: "Title of track 2" })).toHaveValue("Tenth");
  await expectNoSeriousAxe(page);
  const size = page.viewportSize()!;
  await page.setViewportSize({ width: 375, height: 760 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375);
  await page.setViewportSize(size);
  await step.getByRole("button", { name: "Write and next" }).click();
  await expect(step).toContainText("1 written · 0 skipped · 0 left");
  expect(sent[1]).toEqual(["/api/tidy/album/c/apply", { version: "v", candidate: 1 }]);
  await step.getByRole("button", { name: "Done" }).click();

  await page.getByRole("button", { name: "Artists", exact: true }).click();
  const artists = page.getByRole("list", { name: "Artists spelled several ways" });
  await artists.getByRole("button", { name: "Choose the spelling of Salt & Cedar" }).click();
  await artists.getByRole("radio", { name: /Salt and Cedar/ }).check();
  await expectNoSeriousAxe(page);
  await artists.getByRole("button", { name: "Merge into Salt and Cedar" }).click();
  await expect(confirm).toContainText("Change 46 tracks");
});

test("while albums are being fixed, no button that cannot work is shown, and a phone keeps the track count whole", async ({ page }) => {
  const sure = (id: string, title: string) => ({
    id,
    title,
    artist: "Sample Quartet",
    folder: `Sample Quartet/${title}`,
    tracks: 72,
    issues: ["year"],
    lookup: "confident",
    sure: { version: 1, adds: ["Year"], replaces: [], files: 72 },
  });
  const overview = { tracks: 143, scanned: 2, counts: [], albums: [sure("a", "Added"), sure("b", "Also added")], spellings: [], job: { running: false, done: 0, total: 0, current: "" }, online: true };
  const status = { running: true, what: "Writing tags", done: 5, total: 144, albums_done: 0, albums_total: 2, current_album: "Sample Quartet · Added", failed: [] };
  await page.routeWebSocket(/\/ws$/, (socket) => {
    const server = socket.connectToServer();
    server.onMessage((m) => (JSON.parse(String(m)).type === "job" ? socket.send(JSON.stringify({ type: "job", of: "tidy", status })) : socket.send(m)));
  });
  await page.route("**/api/tidy**", (route) => {
    const path = new URL(route.request().url()).pathname;
    return route.fulfill({ json: path === "/api/tidy/work" ? { writable: true, why: "", status, batches: [] } : overview });
  });
  await open(page);
  const all = page.getByRole("button", { name: "Fix 2 albums", exact: true });
  const one = page.getByRole("button", { name: "Fix: Added" });
  await expect(page.getByRole("region", { name: "Progress" })).toContainText("Fixing album 1 of 2");
  await expect(all).toHaveCount(0);
  await expect(one).toHaveCount(0);
  const heading = page.getByRole("heading", { name: /albums to fix/ });
  await expect(heading).toContainText("2 albums to fix · 144 tracks");
  await expect(page.locator("main button:disabled")).toHaveCount(0);
  await page.setViewportSize({ width: 375, height: 760 });
  await expect(heading.locator(".sep")).toHaveCount(1);
  await expect(heading.locator(".sep")).toBeHidden();
  const top = (await heading.boundingBox())!.y;
  expect((await heading.locator(".units").boundingBox())!.y).toBeGreaterThan(top + 10);
  await expectNoSeriousAxe(page);
});

test("an earlier change in the card's log opens what it changed, and stays open while the job goes on", async ({ page }) => {
  const overview = { tracks: 4, scanned: 1, counts: [], albums: [], spellings: [], job: { running: false, done: 0, total: 0, current: "" }, online: true };
  const status = { running: true, what: "Writing tags", done: 1, total: 4, albums_done: 0, albums_total: 1, current_album: "Sample Quartet · Night Trains", failed: [] };
  const batches = [{ id: 41, label: "Tags: Sample Quartet · Night Trains", files: 2, undone: false, unfinished: false, run: 0, albums: 1 }];
  const year = (file: string) => ({ file, field: "Year", old: "", new: "1999" });
  let push = () => {};
  await page.routeWebSocket(/\/ws$/, (socket) => {
    const server = socket.connectToServer();
    push = () => socket.send(JSON.stringify({ type: "job", of: "tidy", status }));
    server.onMessage((m) => (JSON.parse(String(m)).type === "job" ? push() : socket.send(m)));
  });
  await page.route("**/api/tidy**", (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/tidy/work") return route.fulfill({ json: { writable: true, why: "", status, batches } });
    if (path === "/api/tidy/log") return route.fulfill({ json: { run: 1, lines: [] } });
    if (path === "/api/tidy/batch/41") return route.fulfill({ json: { changes: [year("Sample Quartet/Night Trains/01 Platform.flac"), year("Sample Quartet/Night Trains/02 Signal.flac")], moves: [] } });
    return route.fulfill({ json: overview });
  });
  await open(page);
  const job = page.getByRole("region", { name: "Progress" });
  await job.getByRole("button", { name: "Show log" }).click();
  const log = job.getByRole("list", { name: "Log" });
  const earlier = log.getByRole("button", { name: "Tags: Sample Quartet · Night Trains" });
  await expect(earlier).toHaveAttribute("aria-expanded", "false");
  await earlier.click();
  await expect(earlier).toHaveAttribute("aria-expanded", "true");
  await expect(log.getByRole("row").filter({ hasText: "Year" })).toContainText("1999");
  await expect(log.getByRole("columnheader", { name: "All 2 files" })).toBeVisible();
  status.done = 2;
  push();
  await expect(job.getByRole("progressbar")).toHaveAttribute("value", "2");
  await expect(earlier).toHaveAttribute("aria-expanded", "true");
  await page.setViewportSize({ width: 375, height: 760 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375);
  await expectNoSeriousAxe(page);
  await earlier.click();
  await expect(log.getByRole("columnheader", { name: "All 2 files" })).toHaveCount(0);
});

test("the dry run shows every rename and changes nothing", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "File names" }).click();
  await expect(page.getByText(/\d+ files to rename/)).toBeVisible();
  const row = page.getByRole("list", { name: "To rename" }).getByRole("listitem").filter({ hasText: "Night Trains" });
  await row.getByRole("button", { name: "Details: Night Trains" }).click();
  const files = row.getByRole("table", { name: "Files" });
  await expect(files.getByRole("row").filter({ hasText: "01 - Platform.flac" })).toBeVisible();
  await expect(files.getByRole("row").filter({ hasText: "01 - Platform.flac" })).toContainText("Sample Quartet");
  await expectNoSeriousAxe(page);
  expect(target.musicFile(FILE)).toBe(true);
});

test("an album is renamed after a confirmation, and the change is undone", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "File names" }).click();
  const album = page.getByRole("list", { name: "To rename" }).getByRole("listitem").filter({ hasText: "Night Trains" });
  await album.getByRole("button", { name: "Rename", exact: true }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await expect(confirm).toContainText("Night Trains");
  await expectNoSeriousAxe(page);
  await confirm.getByRole("button", { name: "Cancel" }).click();
  expect(target.musicFile(FILE)).toBe(true);

  await album.getByRole("button", { name: "Rename", exact: true }).click();
  await confirm.getByRole("button", { name: "Rename" }).click();
  await expect.poll(() => target.musicFile(FILE)).toBe(false);

  await page.getByRole("button", { name: "Changes" }).click();
  const change = page.getByRole("list", { name: "Changes" }).getByRole("listitem").filter({ hasText: "Night Trains" });
  await change.getByRole("button", { name: "Undo" }).click();
  await confirm.getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => target.musicFile(FILE)).toBe(true);
  await expect(change).toContainText("undone");
  await expectNoSeriousAxe(page);

  await page.goto(`${target.url}/#/settings/activity`);
  await expect(logged(page, "Renaming 5 files: Sample Quartet")).toBeVisible();
  await expect(logged(page, "Renamed 1 of 5 files: Sample Quartet")).toBeVisible();
  await expect(logged(page, "02 Signal.flac: the file is not there")).toBeVisible();
  await expect(logged(page, "Rename undone: Sample Quartet")).toBeVisible();
  await expectNoSeriousAxe(page);
});

test("Rename all shows its progress, can be stopped, and is one change", async ({ page }) => {
  const idle = { running: false, what: "", failed: [] as string[] };
  const work = { writable: true, why: "", status: { ...idle } as Record<string, unknown>, batches: [] as object[] };
  const left = [{ id: "z", folder: "Sample Quartet/Loose", files: 3, reason: "no track number" }];
  const names = { renames: 12305, ok: 0, blocked: 3, others: 978, folders: 1320, albums: [], blocked_items: left };
  const at = Date.UTC(2026, 0, 2, 14, 32, 7);
  const line = (n: number, file: string, result: string, why = "") => ({ n, at_ms: at + n, album: "Sample Quartet · Night Trains", file, to: "", result, why });
  const log = [line(1, "Sample Quartet/Night Trains/01 Platform.flac", "moved"), line(2, "Sample Quartet/Night Trains/02 Signal.flac", "failed", "file in use")];
  const asked: string[] = [];
  const sent: unknown[] = [];
  let push = () => {};
  await page.routeWebSocket(/\/ws$/, (socket) => {
    const server = socket.connectToServer();
    push = () => socket.send(JSON.stringify({ type: "job", of: "tidy", status: work.status }));
    server.onMessage((message) => {
      if (JSON.parse(String(message)).type === "job") push();
      else socket.send(message);
    });
  });
  await page.route("**/api/tidy**", (route) => {
    const path = new URL(route.request().url()).pathname;
    if (route.request().method() === "POST") {
      sent.push([path, route.request().postDataJSON()]);
      if (path === "/api/tidy/rename") {
        work.status = {
          running: true,
          what: "Renaming",
          done: 3410,
          total: 12305,
          current: "Sample Quartet/Night Trains/03 Crossing.flac",
          current_to: "Sample Quartet/1999 - Night Trains/03 - Crossing.flac",
          current_album: "Sample Quartet · Night Trains",
          moved: 3400,
          skipped: 8,
          errors: 2,
          stoppable: true,
        };
      }
      if (path === "/api/tidy/stop") {
        work.status = {
          ...idle,
          summary: "Rename stopped: 3,420 of 12,305 files moved (1,320 albums) · 2 failed",
          failed: ["Sample Quartet/Night Trains/02.flac: permission denied"],
        };
        work.batches = [
          { id: 12, label: "Rename: 40 albums", files: 400, undone: false, unfinished: false, run: 10, albums: 40 },
          { id: 11, label: "Rename: 38 albums", files: 400, undone: false, unfinished: false, run: 10, albums: 38 },
        ];
      }
      push();
      return route.fulfill({ status: 204 });
    }
    if (path === "/api/tidy/work") return route.fulfill({ json: work });
    if (path === "/api/tidy/names") return route.fulfill({ json: names });
    if (path === "/api/tidy/log") {
      const after = Number(new URL(route.request().url()).searchParams.get("after"));
      asked.push(`${after}`);
      return route.fulfill({ json: { run: 7, lines: log.filter((l) => l.n > after) } });
    }
    return route.continue();
  });
  await open(page);
  await page.getByRole("button", { name: "File names" }).click();
  const leftAlone = page.getByRole("button", { name: /^Left alone/ });
  await expect(leftAlone).toBeVisible();
  await page.getByRole("button", { name: "Rename all" }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await confirm.getByRole("button", { name: "Rename" }).click();

  const job = page.getByRole("region", { name: "Progress" });
  await expect(job).toContainText("Renaming · 27%");
  const counts = job.locator(".run-counts .count");
  await expect(counts).toHaveText(["3,410 / 12,305files renamed", "3,400moved", "2failed", "—time left"]);
  await expect(job).toContainText("Sample Quartet · Night Trains");
  await expect(job).toContainText("03 Crossing.flac → Sample Quartet/1999 - Night Trains/03 - Crossing.flac");
  await expect(job.getByRole("progressbar")).toHaveAttribute("value", "3410");
  await expect(page.getByRole("button", { name: "Rename all" })).toHaveCount(0);
  await expect(leftAlone).toBeHidden();

  await job.getByRole("button", { name: "Show log" }).click();
  const rows = job.getByRole("list", { name: "Log" }).getByRole("listitem");
  await expect(rows).toHaveCount(2);
  await expect(rows.first()).toContainText("Sample Quartet · Night Trains, 02 Signal.flac");
  await expect(rows.first()).toContainText("failed: file in use");
  await expect(rows.nth(1)).toContainText("moved");
  log.push(line(3, "Sample Quartet/Night Trains/03 Crossing.flac", "moved"));
  await page.waitForTimeout(5200);
  Object.assign(work.status, { done: 3500, moved: 3490 });
  push();
  await expect(rows).toHaveCount(3);
  await expect(rows.first()).toContainText("03 Crossing.flac");
  expect(asked).toEqual(["0", "2"]);
  await expect(counts.nth(3)).toHaveText(/^about \d+ mintime left$/);
  await expectNoSeriousAxe(page);
  const size = page.viewportSize()!;
  await page.setViewportSize({ width: 375, height: 760 });
  const bar = await page.getByRole("region", { name: "Progress" }).getByRole("progressbar").boundingBox();
  const first = await counts.first().boundingBox();
  expect(first!.y - (bar!.y + bar!.height)).toBeLessThan(20);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375);
  await page.setViewportSize(size);
  await job.getByRole("button", { name: "Hide log" }).click();
  await expect(rows).toHaveCount(0);

  await page.reload();
  await expect(job).toContainText("Renaming · 28%");
  await expect(counts.nth(3)).toHaveText("—time left");
  work.status.stopping = true;
  push();
  await expect(job).toContainText("Stopping after this album…");
  work.status.stopping = false;
  push();
  await job.getByRole("button", { name: "Stop" }).click();
  await expect(page.getByText("Rename stopped: 3,420 of 12,305 files moved")).toBeVisible();
  await expect(page.getByRole("list", { name: "Problems" })).toContainText("permission denied");
  await page.getByRole("button", { name: "File names" }).click();
  await expect(page.getByRole("button", { name: "Rename all" })).toBeVisible();
  await expect(leftAlone).toBeVisible();
  expect(sent.map((s) => (s as unknown[])[0])).toEqual(["/api/tidy/rename", "/api/tidy/stop"]);

  await page.getByRole("button", { name: "Changes" }).click();
  const run = page.getByRole("list", { name: "Changes" }).getByRole("listitem").filter({ hasText: "Rename of 78 albums" });
  await expect(run).toContainText("800 files");
  await run.getByRole("button", { name: "Details: Rename of 78 albums" }).click();
  await expect(run.getByRole("list", { name: "Albums" }).getByRole("listitem")).toHaveCount(2);
  await expectNoSeriousAxe(page);
  await run.getByRole("button", { name: "Undo" }).first().click();
  await confirm.getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => (sent[2] as unknown[] | undefined)?.[0]).toBe("/api/tidy/run/10/undo");
});

test.describe("a tag job", () => {
  let server: Awaited<ReturnType<typeof startServer>> | undefined;
  test.afterEach(async () => {
    await server?.stop();
    server = undefined;
  });

  async function start(albums: number, tracks: number, size: number) {
    server = await startServer({
      audio: titlesAudio(albums, tracks, size),
      env: { TONEARM_COVER_SOURCES: "false" },
      library: `titles:${albums}x${albums * tracks}`,
    });
    return server;
  }

  async function fixAll(page: Page, url: string, albums: number) {
    await page.goto(`${url}/#/music/tags`);
    await page.getByRole("button", { name: `Fix ${albums} albums`, exact: true }).click();
    await page.getByRole("dialog", { name: "Please confirm" }).getByRole("button", { name: "Write tags" }).click();
    return page.getByRole("region", { name: "Progress" });
  }

  test("keeps its card across pages and reloads, and Stop ends it between files", async ({ page }) => {
    const t = await start(60, 50, 64);
    const card = await fixAll(page, t.url, 60);
    await expect(card).toContainText(/Fixing album \d+ of 60 · [\d,]+ of 3,000 tracks/);
    await page.route("**/api/tidy/work", (route) => route.abort());
    const cut = await doneOf(card);
    await expect.poll(() => doneOf(card)).toBeGreaterThan(cut + 20);
    await page.unroute("**/api/tidy/work");
    await page.goto(`${t.url}/#/music/artists`);
    await expect(card).toHaveCount(0);
    await page.goto(`${t.url}/#/music/tags`);
    await expect(card).toContainText(/of 3,000/);
    const before = await doneOf(card);
    await expect.poll(() => doneOf(card)).toBeGreaterThan(before);
    await page.reload();
    await expect(card).toContainText(/of 3,000/);
    await expect(card.locator(".job-sub")).toHaveText(/^Adem · Set \d\d$/);
    const reloaded = await doneOf(card);
    await expect.poll(() => doneOf(card)).toBeGreaterThan(reloaded);
    await expectNoSeriousAxe(page);
    await card.getByRole("button", { name: "Stop" }).click();
    const end = page.getByRole("status").filter({ hasText: /stopped before the other [\d,]+/ });
    await expect(end).toContainText(/[\d,]+ of 3,000 tracks fixed, 0 failed/);
    await expect(card).toHaveCount(0);
    await expect(page.getByRole("button", { name: /^Retry failed \([\d,]+\)$/ })).toBeVisible();
  });

  test("ends with what failed and why, and Retry failed writes it", async ({ page }) => {
    const t = await start(2, 5, 64);
    t.setMode(trackFile(1, 1), 0o444);
    await fixAll(page, t.url, 2);
    const end = page.getByRole("status").filter({ hasText: "9 of 10 tracks fixed, 1 failed" });
    await expect(end).toBeVisible();
    const problems = page.getByRole("list", { name: "Problems" });
    await expect(problems).toContainText(`It cannot be written: read-only, or no permission: ${trackFile(1, 1)}`);
    await page.reload();
    await expect(end).toBeVisible();
    await expect(problems).toContainText("It cannot be written: read-only, or no permission");
    await expectNoSeriousAxe(page);
    t.setMode(trackFile(1, 1), 0o644);
    await page.getByRole("button", { name: "Retry failed (1)" }).click();
    await expect(page.getByRole("status").filter({ hasText: "Wrote tags in 1 track" })).toBeVisible();
    await expect(problems).toHaveCount(0);
    await expect(page.getByRole("button", { name: /Retry failed/ })).toHaveCount(0);
  });

  test("counts albums and tracks from the list to the end report", async ({ page }) => {
    const t = await start(2, 5, 64);
    await page.goto(`${t.url}/#/music/tags`);
    await expect(page.getByRole("heading", { name: /^2 albums to fix · 10 tracks/ })).toBeVisible();
    await fixAll(page, t.url, 2);
    await expect(page.getByRole("status").filter({ hasText: "Fixed 2 albums · 10 tracks" })).toBeVisible();
  });

  test("logs what a rename could not move, with why", async ({ page }) => {
    const folder = "Sample Quartet/Night Trains";
    const files = ["01 Platform", "02 Signal", "03 Midnight Express", "04 Siding", "05 Terminus"].map((n) => `${folder}/${n}.flac`);
    server = await startServer({ music: files, env: { TONEARM_COVER_SOURCES: "false" }, library: "demo" });
    server.setMode(folder, 0o555);
    try {
      await page.goto(`${server.url}/#/music/tags`);
      await page.getByRole("button", { name: "File names" }).click();
      await page.getByRole("button", { name: "Rename all" }).click();
      await page.getByRole("dialog", { name: "Please confirm" }).getByRole("button", { name: "Rename" }).click();
      await expect(page.getByRole("status").filter({ hasText: /^Renamed / })).toContainText("failed");
      await expect(page.getByRole("button", { name: "Rename all" })).toBeVisible();
      const log = await (await page.request.get(`${server.url}/api/tidy/log?after=0`)).json();
      const failed = log.lines.filter((l: { file: string; result: string }) => l.result === "failed" && l.file.startsWith(folder));
      expect(failed.map((l: { file: string }) => l.file).sort()).toEqual(files);
      expect(failed.every((l: { why: string; to: string }) => l.why !== "" && l.to !== "")).toBe(true);
    } finally {
      server.setMode(folder, 0o755);
    }
  });

  test("cut off by a restart says so and goes on with the rest", async ({ page }) => {
    const t = await start(30, 20, 64);
    const card = await fixAll(page, t.url, 30);
    await expect.poll(() => doneOf(card)).toBeGreaterThan(0);
    await t.restart();
    const end = page.getByRole("status").filter({ hasText: "The server restarted while tags were being written" });
    await expect(end).toBeVisible({ timeout: 30_000 });
    await expect(card).toHaveCount(0);
    await expectNoSeriousAxe(page);
    await page.getByRole("button", { name: /^Retry failed \([\d,]+\)$/ }).click();
    await expect(card).toContainText("Writing tags");
    await expect(page.getByRole("status").filter({ hasText: /Wrote tags in [\d,]+ tracks/ })).toBeVisible({ timeout: 90_000 });
  });
});

test.describe("the changes list", () => {
  let server: Awaited<ReturnType<typeof startServer>> | undefined;
  test.afterEach(async () => {
    await server?.stop();
    server = undefined;
  });

  const files = [1, 2, 3].map((n) => trackFile(1, n));

  async function edited(page: Page) {
    server = await startServer({
      audio: titlesAudio(1, 3, 64),
      env: { TONEARM_COVER_SOURCES: "false" },
      library: "titles:1x3",
    });
    const url = server.url;
    const tags = await page.request.post(`${url}/api/tidy/tags`, { data: { files } });
    const { rows } = await tags.json();
    const changes = rows.flatMap((row: { file: string; title: string; album: string }) => [
      { file: row.file, field: "Album", old: row.album, new: "Low Tide" },
      { file: row.file, field: "Title", old: row.title, new: `Lantern ${row.file.slice(-7, -5)}` },
    ]);
    expect((await page.request.post(`${url}/api/tidy/edit`, { data: { changes } })).status()).toBe(204);
    await expect
      .poll(async () => (await (await page.request.get(`${url}/api/tidy/work`)).json()).status.running)
      .toBe(false);
    await page.goto(`${url}/#/music/tags`);
    await page.getByRole("button", { name: "Changes" }).click();
    return page.getByRole("list", { name: "Changes" }).getByRole("listitem").first();
  }

  for (const size of [
    { name: "desktop", width: 1280, height: 800 },
    { name: "phone", width: 375, height: 740 },
  ]) {
    test(`says what changed and unfolds to before and after, ${size.name}`, async ({ page }) => {
      await page.setViewportSize(size);
      const change = await edited(page);
      await expect(page.getByText("Wrote tags in 3 tracks: Edit: Adem · Low Tide")).toBeVisible();
      await expect(change.getByText(/^Edit: .*Low Tide$/)).toBeVisible();
      await expect(change.getByText("Album → Low Tide · 3 titles")).toBeVisible();
      await expect(change.getByText(/3 files · (Today|Yesterday)/).filter({ visible: true })).toHaveCount(1);
      await expect(change.getByText("done", { exact: true })).toHaveCount(0);

      await change.getByRole("button", { name: /^Details: Edit/ }).click();
      const shared = change.getByRole("table").first();
      await expect(shared.getByRole("columnheader")).toHaveText(["All 3 files", "Before", "After"]);
      await expect(shared.getByRole("row").nth(1)).toContainText("Low Tide");
      const each = change.getByRole("table").nth(1);
      await expect(each.locator("thead th")).toHaveText(["Before", "After"]);
      await expect(each.locator("tbody")).toHaveCount(3);
      for (const n of [1, 2, 3]) {
        const file = each.locator("tbody").nth(n - 1);
        await expect(file.getByRole("row").first()).toHaveText(`0${n}.flac`);
        const cells = file.getByRole("row").nth(1).getByRole("cell");
        await expect(cells.nth(1)).toContainText(`Lantern 0${n}`);
        await expect(cells.first()).not.toContainText("Lantern");
      }
      const wide = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
      expect(wide).toBeLessThanOrEqual(0);
      await expectNoSeriousAxe(page);

      await change.getByRole("button", { name: "Undo" }).click();
      const confirm = page.getByRole("dialog", { name: "Please confirm" });
      await expect(confirm).toContainText("Album → Low Tide · 3 titles");
      await confirm.getByRole("button", { name: "Undo" }).click();
      await expect(change).toContainText("undone");
    });
  }
});

test.describe("Fix all tags", () => {
  const files = ["Nova/Tide/01.flac", "Nova/Tide/02.flac"];
  const blocked = [
    { id: "a", folder: "Nova/Tide", files: 2, reason: "no album tag" },
    { id: "b", folder: "Nova/Sheet", files: 1, reason: "a CUE sheet: left alone" },
    { id: "c", folder: "Nova/Spelled", files: 2, reason: "artist spelled several ways" },
  ];
  const tide = {
    album: { id: "a", artist: "Nova", title: "", folder: "Nova/Tide", tracks: 2, issues: ["album"], lookup: "not", sure: null },
    version: "v1",
    files,
    candidates: [
      {
        source: "File and folder names",
        label: "Nova/Tide",
        release: null,
        confident: true,
        changes: files.flatMap((file, i) => [
          { file, field: "Album", old: "", new: "Tide" },
          { file, field: "Track", old: "", new: `${i + 1}` },
        ]),
      },
    ],
  };
  const rows = files.map((file) => ({
    file,
    title: "Song",
    artist: "Nova",
    album_artist: "Nova",
    album: "",
    genre: "Folk",
    track: 0,
    disc: 0,
    year: null,
  }));

  async function walk(page: Page) {
    const sent: [string, unknown][] = [];
    const state = { busy: false, refuse: "" };
    await page.route("**/api/tidy**", (route) => {
      const path = new URL(route.request().url()).pathname;
      if (route.request().method() === "POST" && path !== "/api/tidy/tags") {
        sent.push([path, route.request().postDataJSON()]);
        if (state.refuse) return route.fulfill({ status: 409, body: state.refuse });
        return route.fulfill({ status: 204 });
      }
      if (path === "/api/tidy/tags") return route.fulfill({ json: { writable: true, why: "", rows } });
      if (path === "/api/tidy/album/a") return route.fulfill({ json: tide });
      if (path === "/api/tidy/work") {
        const status = { running: state.busy, what: state.busy ? "Writing tags" : "", failed: [] };
        return route.fulfill({ json: { writable: true, why: "", status, batches: [] } });
      }
      if (path === "/api/tidy/names") {
        return route.fulfill({
          json: { renames: 0, ok: 0, blocked: 5, others: 0, folders: 0, albums: [], blocked_items: blocked },
        });
      }
      if (path === "/api/tidy") {
        const sure = { id: "s", title: "Sure", artist: "Nova", folder: "Nova/Sure", tracks: 2, issues: ["year"], lookup: "confident", sure: { version: 7, adds: ["Year"], replaces: [] } };
        return route.fulfill({
          json: { tracks: 7, scanned: 4, counts: [], albums: [sure], spellings: [], job: { running: false, done: 0, total: 0, current: "" }, online: true },
        });
      }
      return route.continue();
    });
    await open(page);
    await page.getByRole("button", { name: "File names" }).click();
    await expect(page.getByRole("button", { name: "Left alone: 5 files, fix their tags first" })).toBeVisible();
    await page.getByRole("button", { name: "Fix all tags" }).click();
    const step = page.getByRole("region", { name: "Fix all tags" });
    await expect(step).toContainText("Write the certain fixes of 1 album first");
    await step.getByRole("button", { name: "Write tags" }).click();
    await expect(step.getByRole("heading")).toContainText("Nova/Tide");
    return { sent, state, step };
  }

  for (const size of [
    { name: "desktop", width: 1280, height: 800 },
    { name: "phone", width: 375, height: 740 },
  ]) {
    test(`takes the folders one at a time, ${size.name}`, async ({ page }) => {
      await page.setViewportSize(size);
      const { sent, state, step } = await walk(page);
      expect(sent).toEqual([["/api/tidy/apply-confident", { albums: [{ id: "s", version: 7 }] }]]);
      await expect(step).toContainText("no album tag · 2 files left alone");
      await expect(step).toContainText("1 of 3");
      await expect(step).toContainText("1 certain folder was written first. 3 need you.");
      await expect(step.getByRole("textbox", { name: "Album", exact: true })).toHaveValue("Tide");
      await expect(step.getByRole("textbox", { name: "Genre" })).toHaveValue("Folk");
      await expect(step.getByRole("textbox", { name: "Number of track 1" })).toHaveValue("1");
      await expect(step.getByRole("textbox", { name: "Number of track 2" })).toHaveValue("2");
      await expect(step.getByText(/ write and next /)).toBeVisible({ visible: size.width >= 600 });
      const wide = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
      expect(wide).toBeLessThanOrEqual(0);
      await expectNoSeriousAxe(page);
      const boxes = await step.locator(".fx-acts button").evaluateAll((list) => list.map((b) => b.getBoundingClientRect().toJSON()));
      expect(new Set(boxes.map((b) => b.top)).size).toBe(1);
      if (size.width < 600) expect(Math.min(...boxes.map((b) => b.height))).toBeGreaterThanOrEqual(44);

      state.busy = true;
      await step.getByRole("button", { name: "Write and next" }).click();
      await expect(step).toContainText("2 of 3");
      await expect(step).toContainText("Writing 1 album");
      expect(sent).toHaveLength(1);
      state.busy = false;
      await expect.poll(() => sent[1]).toEqual(["/api/tidy/album/a/apply", { version: "v1", candidate: 0 }]);
      await expect(step).not.toContainText("Writing 1 album");

      await expect(step).toContainText("Tags cannot solve this one.");
      await expect(step.getByRole("button", { name: "Write and next" })).toHaveCount(0);
      await page.keyboard.press("s");
      await expect(step).toContainText("3 of 3");
      await expect(step.getByRole("button", { name: "Merge the spellings on the Artists tab" })).toBeVisible();
      await page.keyboard.press("ArrowLeft");
      await expect(step).toContainText("2 of 3");
      await page.keyboard.press("ArrowRight");
      await step.getByRole("button", { name: "Skip" }).click();
      await expect(step).toContainText("1 written · 2 skipped · 0 left");
      await step.getByRole("button", { name: "Done" }).click();
      await expect(page.getByRole("button", { name: "Fix all tags" })).toBeVisible();
      expect(sent).toHaveLength(2);
    });
  }

  test("an edited value reaches every file, and typing is not a shortcut", async ({ page }) => {
    const { sent, step } = await walk(page);
    const album = step.getByRole("textbox", { name: "Album", exact: true });
    await expect(album).toHaveValue("Tide");
    await page.keyboard.press("e");
    await expect(album).toBeFocused();
    await album.fill("Low Tide");
    await page.keyboard.press("s");
    await page.keyboard.press("ArrowRight");
    await expect(step).toContainText("1 of 3");
    await expect(album).toHaveValue("Low Tides");
    await page.keyboard.press("Backspace");
    await page.keyboard.press("Enter");
    await expect(step).toContainText("2 of 3");
    await expect.poll(() => sent[1]).toEqual([
      "/api/tidy/album/a/apply",
      { version: "v1", candidate: 0, edits: files.map((file) => ({ file, field: "Album", old: "", new: "Low Tide" })) },
    ]);
    await page.keyboard.press("Escape");
    await expect(page.getByRole("button", { name: "Fix all tags" })).toBeVisible();
  });

  test("a refused write says why on the next folder and leads back to its own", async ({ page }) => {
    const { state, step } = await walk(page);
    await expect(step.getByRole("textbox", { name: "Album", exact: true })).toHaveValue("Tide");
    state.refuse = "another change is running";
    await page.keyboard.press("Enter");
    await expect(step).toContainText("2 of 3");
    await expect(step.getByRole("alert")).toContainText("Nova/Tide was not written: another change is running");
    await step.getByRole("button", { name: "Go back to Nova/Tide" }).click();
    await expect(step).toContainText("1 of 3");
    await expect(step.getByRole("alert")).toHaveText("Not written: another change is running");
    await expect(step.getByRole("button", { name: "Write and next" })).toBeEnabled();
  });
});

test("Stop on a lookup says Stopping at once and shows the server's state after a reload", async ({ page }) => {
  const job = { running: true, stopping: false, done: 1, total: 5, current: "Nova · Tide" };
  const sent: unknown[] = [];
  await page.route("**/api/tidy**", (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/tidy/lookup") {
      sent.push(route.request().postDataJSON());
      return route.fulfill({ status: 204 });
    }
    if (path === "/api/tidy") {
      return route.fulfill({ json: { tracks: 80, scanned: 6, counts: [], albums: [], spellings: [], job, online: true } });
    }
    return route.continue();
  });
  await open(page);
  const progress = page.getByRole("status").filter({ hasText: "Nova · Tide" });
  await expect(progress).toContainText("Looked up 1 of 5");
  await page.getByRole("button", { name: "Stop", exact: true }).click();
  const stopping = page.getByRole("button", { name: "Stopping…" });
  await expect(stopping).toBeDisabled();
  await expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0);
  expect(sent).toEqual([{ action: "cancel" }]);

  job.stopping = true;
  await page.reload();
  await ready(page);
  await expect(progress).toContainText("Stopping…");
  await expect(stopping).toBeDisabled();
});

test.describe("Fix all spellings", () => {
  const spellings = [
    { names: [{ name: "Salt & Cedar", tracks: 46 }, { name: "Salt and Cedar", tracks: 9 }] },
    { names: [{ name: "Nova", tracks: 12 }, { name: "NOVA", tracks: 3 }, { name: "Nóva", tracks: 1 }] },
    { names: [{ name: "The Low Tides", tracks: 5 }, { name: "Low Tides", tracks: 4 }] },
  ];
  const tied = { names: [{ name: "EBB", tracks: 4 }, { name: "Ebb", tracks: 4 }] };

  async function artists(page: Page, groups = spellings) {
    const sent: [string, unknown][] = [];
    const state = { refuse: "", writing: () => {} };
    const running = { running: true, what: "Writing tags", done: 1, total: 46, albums_done: 0, albums_total: 1, current_album: "", failed: [] };
    const idle = { running: false, what: "", done: 0, total: 0, failed: [] };
    let status = idle;
    await page.routeWebSocket(/\/ws$/, (socket) => {
      const server = socket.connectToServer();
      const push = () => socket.send(JSON.stringify({ type: "job", of: "tidy", status }));
      state.writing = () => {
        status = running;
        push();
      };
      server.onMessage((m) => (JSON.parse(String(m)).type === "job" ? push() : socket.send(m)));
    });
    await page.route("**/api/tidy**", (route) => {
      const path = new URL(route.request().url()).pathname;
      if (route.request().method() === "POST") {
        sent.push([path, route.request().postDataJSON()]);
        if (state.refuse) return route.fulfill({ status: 409, body: state.refuse });
        return route.fulfill({ status: 204 });
      }
      if (path === "/api/tidy/artists") return route.fulfill({ json: NO_ARTISTS });
      if (path === "/api/tidy/work") return route.fulfill({ json: { writable: true, why: "", status, batches: [] } });
      if (path === "/api/tidy") {
        return route.fulfill({
          json: { tracks: 80, scanned: 6, counts: [], albums: [], spellings: groups, job: { running: false, done: 0, total: 0, current: "" }, online: true },
        });
      }
      return route.continue();
    });
    await open(page);
    await page.getByRole("button", { name: "Artists", exact: true }).click();
    const list = page.getByRole("list", { name: "Artists spelled several ways" });
    await expect(list).toBeVisible();
    return { sent, state, list };
  }

  async function walk(page: Page) {
    const { sent, state } = await artists(page);
    await page.getByRole("button", { name: "Fix all spellings" }).click();
    const step = page.getByRole("region", { name: "Fix all spellings" });
    await expect(step.getByRole("heading")).toContainText("Salt & Cedar");
    return { sent, state, step };
  }

  for (const size of [
    { name: "desktop", width: 1280, height: 800 },
    { name: "phone", width: 375, height: 740 },
  ]) {
    test(`takes the artists one at a time, ${size.name}`, async ({ page }) => {
      await page.setViewportSize(size);
      const { sent, state, step } = await walk(page);
      await expect(step).toContainText("1 of 3");
      await expect(step).toContainText("2 spellings · 55 tracks");
      await expect(step.getByRole("radio", { name: /Salt & Cedar/ })).toBeChecked();
      await expect(step).toContainText("9 tracks change to “Salt & Cedar”");
      await step.getByRole("radio", { name: /Salt and Cedar/ }).check();
      await expect(step).toContainText("46 tracks change to “Salt and Cedar”");
      await expect(step.getByText(/ merge and next /)).toBeVisible({ visible: size.width >= 600 });
      const wide = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
      expect(wide).toBeLessThanOrEqual(0);
      await expectNoSeriousAxe(page);

      state.writing();
      await expect(page.getByRole("region", { name: "Progress" })).toContainText("Writing tags 1 of 46 tracks");
      await expect(step.getByRole("button", { name: "Merge and next" })).toBeEnabled();
      await step.getByRole("button", { name: "Merge and next" }).click();
      await expect(step).toContainText("2 of 3", { timeout: 3000 });
      expect(sent).toEqual([["/api/tidy/spelling", { name: "Salt and Cedar" }]]);
      await expect(step.getByRole("heading")).toContainText("Nova");
      await expect(step).toContainText("3 spellings · 16 tracks");
      await expect(step.getByRole("button", { name: "Merge and next" })).toBeEnabled();

      await step.getByRole("button", { name: "Back" }).click();
      await expect(step).toContainText("1 of 3", { timeout: 3000 });
      await expect(step).toContainText("Merging into “Salt and Cedar”.");
      await expect(step.getByRole("button", { name: "Merge and next" })).toHaveCount(0);
      await expect(step.getByRole("button", { name: "Back" })).toHaveCount(0);
      await expect(step.locator(":disabled")).toHaveCount(0);
      await step.getByRole("button", { name: "Next" }).click();
      await expect(step).toContainText("2 of 3");

      await page.keyboard.press("s");
      await expect(step).toContainText("3 of 3", { timeout: 3000 });
      await page.keyboard.press("ArrowLeft");
      await expect(step).toContainText("2 of 3", { timeout: 3000 });
      await page.keyboard.press("ArrowRight");
      await expect(step.getByRole("heading")).toContainText("The Low Tides");
      await page.keyboard.press("2");
      await expect(step.getByRole("radio", { name: /^Low Tides/ })).toBeChecked();
      await page.keyboard.press("Enter");
      await expect(step.getByRole("status")).toHaveText("2 merged · 1 skipped · 0 left", { timeout: 3000 });
      expect(sent[1]).toEqual(["/api/tidy/spelling", { name: "Low Tides" }]);
      await step.getByRole("button", { name: "Done" }).click();
      await expect(page.getByRole("button", { name: "Fix all spellings" })).toBeVisible();
      expect(sent).toHaveLength(2);
    });
  }

  test("a refused merge stays on its artist and says why, and Esc leaves", async ({ page }) => {
    const { state, step } = await walk(page);
    state.refuse = "another change is running";
    await page.keyboard.press("Enter");
    await expect(step.getByRole("alert")).toHaveText("another change is running");
    await expect(step).toContainText("1 of 3");
    await expect(step.getByRole("button", { name: "Merge and next" })).toBeEnabled();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("list", { name: "Artists spelled several ways" })).toBeVisible();
  });

  test("the walk keys work while a spelling choice has focus", async ({ page }) => {
    const { step } = await walk(page);
    await step.getByRole("radio", { name: /Salt & Cedar/ }).focus();
    await page.keyboard.press("s");
    await expect(step).toContainText("2 of 3", { timeout: 3000 });
    await step.getByRole("radio", { name: /^Nova/ }).focus();
    await page.keyboard.press("ArrowRight");
    await expect(step.getByRole("radio", { name: /NOVA/ })).toBeChecked();
    await expect(step).toContainText("2 of 3");
    await page.keyboard.press("Escape");
    await expect(page.getByRole("list", { name: "Artists spelled several ways" })).toBeVisible({ timeout: 3000 });
  });

  test("Merge all asks once, keeps the most used spelling or the chosen one, and leaves a tie alone", async ({ page }) => {
    const { sent, list } = await artists(page, [...spellings, tied]);
    await expect(page.getByRole("button", { name: "Merge all (3)" })).toBeVisible();
    await list.getByRole("button", { name: "Choose the spelling of Salt & Cedar" }).click();
    await list.getByRole("radio", { name: /Salt and Cedar/ }).check();
    await page.getByRole("button", { name: "Merge all (3)" }).click();
    const confirm = page.getByRole("dialog", { name: "Please confirm" });
    await expect(confirm).toContainText("Change 54 tracks across 3 artists? It can be undone.");
    await expect(confirm).toContainText("1 artist has no most used spelling and is left alone: choose one in the list.");
    await confirm.getByRole("button", { name: "Write tags" }).click();
    await expect.poll(() => sent).toEqual([["/api/tidy/spellings", { names: ["Salt and Cedar", "Nova", "The Low Tides"] }]]);
    await expect(page.getByRole("button", { name: "Fix all spellings" })).toBeVisible();
    await list.getByRole("button", { name: "Choose the spelling of EBB" }).click();
    await list.getByRole("radio", { name: /^Ebb/ }).check();
    await expect(page.getByRole("button", { name: "Merge all (4)" })).toBeVisible();
    await page.setViewportSize({ width: 375, height: 760 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375);
    await expectNoSeriousAxe(page);
  });
});

test("the log of earlier changes opens from File names while nothing runs", async ({ page }) => {
  const overview = { tracks: 4, scanned: 1, counts: [], albums: [], spellings: [], job: { running: false, done: 0, total: 0, current: "" }, online: true };
  const status = { running: false, what: "", done: 0, total: 0, failed: [] };
  const batches = [{ id: 41, label: "Tags: Sample Quartet · Night Trains", files: 2, undone: false, unfinished: false, run: 0, albums: 1 }];
  const year = (file: string) => ({ file, field: "Year", old: "", new: "1999" });
  const moved = { n: 1, at_ms: 0, album: "Sample Quartet · Night Trains", file: "Sample Quartet/Night Trains/01 Platform.flac", to: "", result: "moved", why: "" };
  await page.route("**/api/tidy**", (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/tidy/work") return route.fulfill({ json: { writable: true, why: "", status, batches } });
    if (path === "/api/tidy/log") return route.fulfill({ json: { run: 1, lines: [moved] } });
    if (path === "/api/tidy/batches") return route.fulfill({ json: [] });
    if (path === "/api/tidy/names") return route.fulfill({ json: { renames: 0, ok: 0, blocked: 0, others: 0, folders: 0, albums: [], blocked_items: [] } });
    if (path === "/api/tidy/batch/41") return route.fulfill({ json: { changes: [year("Sample Quartet/Night Trains/01 Platform.flac"), year("Sample Quartet/Night Trains/02 Signal.flac")], moves: [] } });
    if (path === "/api/tidy") return route.fulfill({ json: overview });
    return route.continue();
  });
  await open(page);
  await expect(page.getByRole("region", { name: "Progress" })).toHaveCount(0);
  await page.getByRole("button", { name: "File names" }).click();
  const earlier = page.getByRole("region", { name: "Earlier changes" });
  const toggle = earlier.getByRole("button", { name: "Show log" });
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await toggle.click();
  const log = earlier.getByRole("list", { name: "Log" });
  await expect(log.getByRole("listitem").first()).toContainText("01 Platform.flac");
  const change = log.getByRole("button", { name: "Tags: Sample Quartet · Night Trains" });
  await change.click();
  await expect(log.getByRole("row").filter({ hasText: "Year" })).toContainText("1999");
  expect(await log.evaluate((el) => getComputedStyle(el).overflowY)).toBe("auto");
  await page.setViewportSize({ width: 375, height: 760 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375);
  await expectNoSeriousAxe(page);
  await earlier.getByRole("button", { name: "Hide log" }).click();
  await expect(log).toHaveCount(0);
});
