import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";
import { doneOf, titlesAudio, trackFile } from "./tag-jobs.mjs";

const FILE = "Sample Quartet/Night Trains/01 Platform.flac";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({
    music: [FILE],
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

async function open(page: Page) {
  await page.goto(`${target.url}/#/music/tags`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
}

async function axe(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
  expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]), null, 1)).toEqual([]);
}

test("an album with missing tags is listed and unfolds in place", async ({ page }) => {
  await open(page);
  const row = page.getByRole("list", { name: "Needs you" }).getByRole("listitem").filter({ hasText: "Night Trains" });
  await expect(row).toContainText("album artist, genre");
  await expect(row.getByRole("button", { name: "Review: Night Trains" })).toBeVisible();
  await axe(page);
  await row.getByRole("button", { name: /^Night Trains/ }).click();
  await expect(row.getByText(/^Sample Quartet\/Night Trains · \d+ changes?/)).toBeVisible();
  await expect(row.getByRole("button", { name: /Look up/ })).toHaveCount(0);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await axe(page);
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
      album("a", "Added", "confident", { version: 1, adds: ["Year"], replaces: [] }),
      album("b", "Replaced", "confident", { version: 2, adds: [], replaces: ["Year"] }),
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
  const doubtful = { album: overview.albums[2], version: "v", note: null, candidates: [candidate(1998, "GB"), candidate(2011, "FR")] };
  const sent: unknown[] = [];
  await page.route("**/api/tidy**", (route) => {
    const path = new URL(route.request().url()).pathname;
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
  await expect(page.getByRole("list", { name: "Needs you" }).getByRole("button", { name: "Choose: Doubtful" })).toBeVisible();
  await expect(page.getByText("Unlinked")).toHaveCount(0);
  await page.getByRole("button", { name: "Only not linked to MusicBrainz · 1" }).click();
  await expect(page.getByRole("button", { name: "Look up: Unlinked" })).toBeVisible();
  await axe(page);
  await page.getByRole("button", { name: "Fix 2", exact: true }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await expect(confirm).toContainText("1 of them also replaces values");
  await confirm.getByRole("button", { name: "Write tags" }).click();
  await expect.poll(() => sent).toEqual([
    ["/api/tidy/apply-confident", { albums: [{ id: "a", version: 1 }, { id: "b", version: 2 }] }],
  ]);

  await page.getByRole("button", { name: "Choose: Doubtful" }).click();
  const sources = page.getByRole("group", { name: "Values from" });
  await expect(sources.getByRole("radio").first()).toBeChecked();
  const year = page.getByRole("row").filter({ has: page.getByRole("rowheader", { name: "Year" }) });
  await expect(year).toContainText("1998");
  await sources.getByRole("radio").nth(1).check();
  await expect(year).toContainText("2011");
  await expect(page.getByRole("row").filter({ hasText: /Tenth|Second/ })).toContainText(["Second", "Tenth"]);
  await expect(page.getByText("2 changes")).toBeVisible();
  await expect(page.getByText("7 files with nothing to change")).toBeVisible();
  await axe(page);
  const size = page.viewportSize()!;
  await page.setViewportSize({ width: 375, height: 760 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(375);
  await page.setViewportSize(size);
  await page.getByRole("button", { name: "Write: Doubtful" }).click();
  await confirm.getByRole("button", { name: "Write tags" }).click();
  await expect.poll(() => sent[1]).toEqual(["/api/tidy/album/c/apply", { version: "v", candidate: 1 }]);

  await page.getByRole("button", { name: "Artists", exact: true }).click();
  const artists = page.getByRole("list", { name: "Artists spelled several ways" });
  await artists.getByRole("button", { name: "Choose the spelling of Salt & Cedar" }).click();
  await artists.getByRole("radio", { name: /Salt and Cedar/ }).check();
  await axe(page);
  await artists.getByRole("button", { name: "Merge into Salt and Cedar" }).click();
  await expect(confirm).toContainText("Change 46 tracks");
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
  await axe(page);
  expect(target.musicFile(FILE)).toBe(true);
});

test("an album is renamed after a confirmation, and the change is undone", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "File names" }).click();
  const album = page.getByRole("list", { name: "To rename" }).getByRole("listitem").filter({ hasText: "Night Trains" });
  await album.getByRole("button", { name: "Rename", exact: true }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await expect(confirm).toContainText("Night Trains");
  await axe(page);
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
  await axe(page);

  await page.goto(`${target.url}/#/settings/activity`);
  const today = page.getByRole("list", { name: "Today" });
  await expect(today).toContainText("Renaming 5 files: Sample Quartet");
  await expect(today).toContainText("Renamed 1 of 5 files: Sample Quartet");
  await expect(today).toContainText("02 Signal.flac: the file is not there");
  await expect(today).toContainText("Rename undone: Sample Quartet");
  await axe(page);
});

test("Rename all shows its progress, can be stopped, and is one change", async ({ page }) => {
  const idle = { running: false, what: "", failed: [] as string[] };
  const work = { writable: true, why: "", status: { ...idle } as Record<string, unknown>, batches: [] as object[] };
  const names = { renames: 12305, ok: 0, blocked: 0, others: 978, folders: 1320, albums: [], blocked_items: [] };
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
        work.status = { running: true, what: "Renaming", done: 3410, total: 12305, current: "Sample Quartet / Night Trains", moved: 3400, skipped: 8, errors: 2, stoppable: true };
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
    return route.continue();
  });
  await open(page);
  await page.getByRole("button", { name: "File names" }).click();
  await page.getByRole("button", { name: "Rename all" }).click();
  const confirm = page.getByRole("dialog", { name: "Please confirm" });
  await confirm.getByRole("button", { name: "Rename" }).click();

  const job = page.getByRole("region", { name: "Progress" });
  await expect(job).toContainText("Renaming 3,410 of 12,305");
  await expect(job).toContainText("Sample Quartet / Night Trains");
  await expect(job).toContainText("3,400 moved · 8 skipped · 2 failed");
  await expect(job.getByRole("progressbar")).toHaveAttribute("value", "3410");
  await expect(page.getByRole("button", { name: "Rename all" })).toBeDisabled();
  await axe(page);

  await page.reload();
  await expect(job).toContainText("Renaming 3,410 of 12,305");
  work.status.stopping = true;
  push();
  await expect(job).toContainText("Stopping after this album…");
  work.status.stopping = false;
  push();
  await job.getByRole("button", { name: "Stop" }).click();
  await expect(page.getByText("Rename stopped: 3,420 of 12,305 files moved")).toBeVisible();
  await expect(page.getByRole("list", { name: "Problems" })).toContainText("permission denied");
  expect(sent.map((s) => (s as unknown[])[0])).toEqual(["/api/tidy/rename", "/api/tidy/stop"]);

  await page.getByRole("button", { name: "Changes" }).click();
  const run = page.getByRole("list", { name: "Changes" }).getByRole("listitem").filter({ hasText: "Rename of 78 albums" });
  await expect(run).toContainText("800 files");
  await run.getByRole("button", { name: "Details: Rename of 78 albums" }).click();
  await expect(run.getByRole("list", { name: "Albums" }).getByRole("listitem")).toHaveCount(2);
  await axe(page);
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
    await page.getByRole("button", { name: `Fix ${albums}`, exact: true }).click();
    await page.getByRole("dialog", { name: "Please confirm" }).getByRole("button", { name: "Write tags" }).click();
    return page.getByRole("region", { name: "Progress" });
  }

  test("keeps its card across pages and reloads, and Stop ends it between files", async ({ page }) => {
    const t = await start(60, 50, 64);
    const card = await fixAll(page, t.url, 60);
    await expect(card).toContainText(/Writing tags [\d,]+ of 3,000/);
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
    await expect(card).toContainText(/Adem\/Set \d\d\/\d\d\.flac/);
    const reloaded = await doneOf(card);
    await expect.poll(() => doneOf(card)).toBeGreaterThan(reloaded);
    await axe(page);
    await card.getByRole("button", { name: "Stop" }).click();
    const end = page.getByRole("status").filter({ hasText: /stopped before the other [\d,]+/ });
    await expect(end).toContainText(/[\d,]+ of 3,000 files fixed, 0 failed/);
    await expect(card).toHaveCount(0);
    await expect(page.getByRole("button", { name: /^Retry failed \([\d,]+\)$/ })).toBeVisible();
  });

  test("ends with what failed and why, and Retry failed writes it", async ({ page }) => {
    const t = await start(2, 5, 64);
    t.setMode(trackFile(1, 1), 0o444);
    await fixAll(page, t.url, 2);
    const end = page.getByRole("status").filter({ hasText: "9 of 10 files fixed, 1 failed" });
    await expect(end).toBeVisible();
    const problems = page.getByRole("list", { name: "Problems" });
    await expect(problems).toContainText(`The file is read-only: ${trackFile(1, 1)}`);
    await page.reload();
    await expect(end).toBeVisible();
    await expect(problems).toContainText("The file is read-only");
    await axe(page);
    t.setMode(trackFile(1, 1), 0o644);
    await page.getByRole("button", { name: "Retry failed (1)" }).click();
    await expect(page.getByRole("status").filter({ hasText: "Wrote tags in 1 file" })).toBeVisible();
    await expect(problems).toHaveCount(0);
    await expect(page.getByRole("button", { name: /Retry failed/ })).toHaveCount(0);
  });

  test("cut off by a restart says so and goes on with the rest", async ({ page }) => {
    const t = await start(30, 20, 64);
    const card = await fixAll(page, t.url, 30);
    await expect.poll(() => doneOf(card)).toBeGreaterThan(0);
    await t.restart();
    const end = page.getByRole("status").filter({ hasText: "The server restarted while tags were being written" });
    await expect(end).toBeVisible({ timeout: 30_000 });
    await expect(card).toHaveCount(0);
    await axe(page);
    await page.getByRole("button", { name: /^Retry failed \([\d,]+\)$/ }).click();
    await expect(card).toContainText("Writing tags");
    await expect(page.getByRole("status").filter({ hasText: /Wrote tags in [\d,]+ files/ })).toBeVisible({ timeout: 90_000 });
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
      await expect(change.getByText(/^Edit: .*Low Tide$/)).toBeVisible();
      await expect(change.getByText("Album → Low Tide · 3 titles")).toBeVisible();
      await expect(change.getByText("3 files · Today").filter({ visible: true })).toHaveCount(1);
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
      await axe(page);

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
      await expect(step.getByRole("row", { name: /Track no\./ })).toContainText("1 to 2 · File and folder names");
      await expect(step.getByText(/ write and next /)).toBeVisible({ visible: size.width >= 600 });
      const wide = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
      expect(wide).toBeLessThanOrEqual(0);
      await axe(page);
      const tops = await step.locator(".fx-acts button").evaluateAll((list) => new Set(list.map((b) => b.getBoundingClientRect().top)).size);
      expect(tops).toBe(size.width >= 600 ? 1 : 2);

      state.busy = true;
      await step.getByRole("button", { name: "Write and next" }).click();
      await expect(step.getByRole("button", { name: "Writing…" })).toBeDisabled();
      await expect(step).toContainText("1 of 3");
      state.busy = false;
      await expect(step).toContainText("2 of 3");
      expect(sent[1]).toEqual(["/api/tidy/album/a/apply", { version: "v1", candidate: 0 }]);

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
    expect(sent[1]).toEqual([
      "/api/tidy/edit",
      {
        changes: [
          ...files.map((file) => ({ file, field: "Album", old: "", new: "Low Tide" })),
          ...files.map((file, i) => ({ file, field: "Track", old: "", new: `${i + 1}` })),
        ],
      },
    ]);
    await page.keyboard.press("Escape");
    await expect(page.getByRole("button", { name: "Fix all tags" })).toBeVisible();
  });

  test("a refused write stays on its folder and says why", async ({ page }) => {
    const { state, step } = await walk(page);
    await expect(step.getByRole("textbox", { name: "Album", exact: true })).toHaveValue("Tide");
    state.refuse = "another change is running";
    await page.keyboard.press("Enter");
    await expect(step.getByRole("alert")).toHaveText("another change is running");
    await expect(step).toContainText("1 of 3");
    await expect(step.getByRole("button", { name: "Write and next" })).toBeEnabled();
  });
});
