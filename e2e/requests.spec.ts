import { expect, test, type Page } from "@playwright/test";
import net from "node:net";
import { gotoReady, useServer } from "./helpers";
import { LABEL, launchFakeLidarr } from "./fake-lidarr.mjs";
import { launchFakeSlskd } from "./fake-slskd.mjs";

let lidarr: Awaited<ReturnType<typeof launchFakeLidarr>>;
test.describe.configure({ mode: "serial" });
const target = useServer(
  async () => {
    lidarr = await launchFakeLidarr();
    const settings = { "discover.similar": "off", "discover.related": "off" };
    return {
      library: "demo",
      env: { TONEARM_MUSICBRAINZ_URL: lidarr.url },
      files: { "settings.json": JSON.stringify(settings) },
    };
  },
  { needs: "server" },
);
test.afterAll(async () => {
  await lidarr?.stop();
});

async function connect(page: Page, address: string) {
  await gotoReady(page, `${target.url}/#/settings/requests`);
  const field = page.getByLabel("Address");
  await field.fill(address);
  await field.press("Enter");
  if (await page.getByRole("button", { name: "Add key" }).isVisible()) {
    await page.getByRole("button", { name: "Add key" }).click();
    await page.getByLabel("Lidarr API key").fill("0123456789abcdef0123456789abcdef");
    await page.getByRole("button", { name: "Done" }).click();
  }
  await expect(page.getByRole("button", { name: "Test connection" })).toBeEnabled();
}

test("requests: results are grouped, capped at six, and Show all expands them", async ({ page }) => {
  await connect(page, lidarr.url);
  await page.goto(`${target.url}/#/music/requests`);
  await page.getByRole("searchbox").first().fill("example");
  const albums = page.getByRole("region", { name: "Albums" });
  await expect(albums).toBeVisible();
  const rows = albums.getByRole("listitem");
  await expect(rows.filter({ visible: true })).toHaveCount(6);
  await albums.getByRole("button", { name: "Show all (8)" }).click();
  await expect(rows.filter({ visible: true })).toHaveCount(8);
  const singles = page.getByRole("region", { name: "Singles & EPs" });
  await expect(singles.getByText("Single 1")).toBeVisible();
  await expect(page.getByRole("region", { name: "Artists" }).getByRole("link", { name: /Example Artist/ })).toBeVisible();
  await expect(page.getByText("Choose albums")).toHaveCount(0);
});

test("requests: an artist hit lists its projects, and a label lists its artists", async ({ page }) => {
  await connect(page, lidarr.url);
  await page.goto(`${target.url}/#/music/requests`);
  await page.getByRole("searchbox").first().fill("SundayTapes");
  const projects = page.getByRole("list", { name: "Projects of Example Artist" });
  await expect(projects.getByText("Example Duo")).toBeVisible();
  await expect(projects.getByText("Ex Ample")).toBeVisible();
  await expect(projects.getByRole("link", { name: "Request Example Duo" })).toBeVisible();
  const labels = page.getByRole("region", { name: "Labels" });
  await labels.getByRole("link", { name: /Sunday Tapes/ }).click();
  await expect(page).toHaveURL(new RegExp(`#/music/requests/label/${LABEL}$`));
  const artists = page.getByRole("region", { name: "Artists" });
  await expect(artists.getByText("Example Duo")).toBeVisible();
  await expect(artists.getByText("2 releases")).toBeVisible();
  await expect(artists.getByText("Sample Quartet")).toBeVisible();
  await expect(artists.getByText("In your library").first()).toBeVisible();
});

test("requests: when MusicBrainz cannot search labels, the page says so", async ({ page }) => {
  await connect(page, lidarr.url);
  await page.goto(`${target.url}/#/music/requests`);
  await page.getByRole("searchbox").first().fill("outage");
  await expect(page.getByRole("alert").filter({ hasText: "Labels unavailable right now, try again." })).toBeVisible();
  await expect(page.getByRole("region", { name: "Labels" })).toHaveCount(0);
});

test("requests: a slow Lidarr search says it is still searching, then shows the results", async ({ page }) => {
  await connect(page, lidarr.url);
  lidarr.slowSearch(6000);
  try {
    await page.goto(`${target.url}/#/music/requests`);
    await page.getByRole("searchbox").first().fill("example");
    await expect(page.getByRole("status").filter({ hasText: "Still searching: Lidarr is asking MusicBrainz" })).toBeVisible({ timeout: 8000 });
    const albums = page.getByRole("region", { name: "Albums" });
    await expect(albums).toBeVisible({ timeout: 10000 });
    await expect(page.getByText("Still searching")).toHaveCount(0);
    await expect(page.getByText("timed out")).toHaveCount(0);
  } finally {
    lidarr.slowSearch(0);
  }
});

test("requests: leaving right after a search does not stop the page", async ({ page }) => {
  const crashes: string[] = [];
  page.on("pageerror", (e) => crashes.push(String(e)));
  await connect(page, lidarr.url);
  await page.goto(`${target.url}/#/music/requests`);
  await page.getByRole("searchbox").first().fill("example");
  await expect(page.getByRole("region", { name: "Albums" })).toBeVisible();
  await page.goto(`${target.url}/#/music/trash`);
  await page.waitForTimeout(4500);
  expect(crashes).toEqual([]);
});

test("requests: requesting an album moves it to In progress", async ({ page }) => {
  await connect(page, lidarr.url);
  await page.goto(`${target.url}/#/music/requests`);
  await expect(page.getByText("Search for an artist or album to request it.")).toBeVisible();
  await page.getByRole("searchbox").first().fill("example");
  await page.getByRole("button", { name: "Request Single 1" }).click();
  const progress = page.getByRole("region", { name: "In progress" });
  await expect(progress.getByText("Single 1", { exact: false })).toBeVisible();
  await expect(progress.getByText(/^(Searching|Lidarr: nothing found|Looking for a source)/).first()).toBeVisible();
  await expect(page.getByRole("button", { name: "Requested: Single 1" })).toBeDisabled();
});

test("requests: a stuck request says why, can be searched again, and a rejected release picked", async ({ page }) => {
  const received: string[] = [];
  page.on("websocket", (ws) => ws.on("framereceived", (f) => received.push(String(f.payload))));
  await connect(page, lidarr.url);
  await page.goto(`${target.url}/#/music/requests`);
  await page.getByRole("searchbox").first().fill("example");
  await page.getByRole("button", { name: "Request Studio Album 2" }).click();
  await page.getByRole("searchbox").first().fill("");
  const row = page.getByRole("region", { name: "In progress" }).getByRole("listitem").filter({ hasText: "Studio Album 2 ·" });
  await expect(row.getByText("No source taken · 3 rejected")).toBeVisible();
  await row.getByRole("button", { name: "Why and options for Studio Album 2" }).click();
  await expect(row.getByText(/3 results rejected: quality profile ×2, track count ×1/)).toBeVisible();
  await expect(row.getByText("Soulseek: not connected.")).toBeVisible();
  await expect(row.getByRole("link", { name: "Settings, Requests" })).toHaveAttribute("href", "#/settings/requests");
  await expect(row.getByRole("link", { name: "Bandcamp" })).toHaveAttribute("href", /bandcamp\.com\/search\?q=Example%20Artist%20Studio%20Album%202/);

  const searches = () => lidarr.commands.filter((c) => c.name === "AlbumSearch").length;
  const before = searches();
  lidarr.holdSearch(true);
  await row.getByRole("button", { name: "Search again" }).click();
  await expect(row.getByRole("button", { name: "Searching…" })).toBeDisabled();
  await expect.poll(searches).toBe(before + 1);
  lidarr.holdSearch(false);
  await expect(row.getByText("No source taken · 3 rejected")).toBeVisible({ timeout: 20_000 });

  const releases = row.getByRole("list", { name: "Releases" });
  await expect(releases.getByRole("listitem")).toHaveCount(3);
  await expect(releases.getByText("Rejected: Wrong track count")).toBeVisible();
  await releases.getByRole("button", { name: "Get Example Artist - Studio Album 2 [MP3]" }).click();
  const confirm = row.getByRole("alertdialog", { name: "Get a rejected release" });
  await expect(confirm).toContainText("MP3-320 is not wanted in profile");
  await confirm.getByRole("button", { name: "Cancel" }).click();
  expect(lidarr.grabbed).toHaveLength(0);
  await releases.getByRole("button", { name: "Get Example Artist - Studio Album 2 [MP3]" }).click();
  await confirm.getByRole("button", { name: "Get anyway" }).click();
  await expect.poll(() => lidarr.grabbed.length).toBe(1);
  expect(lidarr.grabbed[0]).toMatchObject({ guid: "guid-1", indexerId: 3, albumId: 22 });

  await expect(row.getByText("Downloading · 0 % · stalled, no seeders or connections")).toBeVisible({ timeout: 20_000 });
  await row.getByRole("button", { name: "Remove and blocklist" }).click();
  await row.getByRole("button", { name: "Remove it" }).click();
  await expect.poll(() => lidarr.blocklisted).toEqual([{ id: 501, blocklist: "true" }]);
  await expect(row.getByRole("button", { name: "Remove and blocklist" })).toHaveCount(0, { timeout: 20_000 });

  for (const entry of [
    "Searching again for Studio Album 2",
    "Grabbed Example Artist - Studio Album 2 [MP3]",
    "Removed and blocklisted the download of Studio Album 2",
  ]) {
    await expect.poll(() => received.some((frame) => frame.includes(entry))).toBe(true);
  }
});

test("requests: Discover lists new releases and confirms before adding artists", async ({ page }) => {
  await connect(page, lidarr.url);
  await page.goto(`${target.url}/#/music/requests`);
  const fresh = page.getByRole("region", { name: "New from your artists" });
  await expect(fresh.getByText("Fresh Release")).toBeVisible();
  await expect(fresh.getByText("Coming Later")).toBeVisible();
  await expect(fresh.getByText(/out \d+ [A-Z][a-z]+/)).toBeVisible();
  await expect(fresh.getByText("First Light")).toHaveCount(0);
  await expect(fresh.getByText("Studio Album 1")).toHaveCount(0);
  await expect(fresh.locator("img.rowcv.ok")).toHaveCount(0);
  await expect(page.getByText("1 of your 2 library artists are in Lidarr")).toBeVisible();
  await page.getByRole("searchbox").first().fill("example");
  await expect(page.getByTestId("discover")).toHaveCount(0);
  await page.getByRole("searchbox").first().fill("");
  await expect(page.getByTestId("discover")).toBeVisible();

  await page.getByRole("button", { name: "Add the others to Lidarr" }).click();
  const dialog = page.getByRole("dialog", { name: "Add artists to Lidarr" });
  await expect(dialog.getByText("Adds 1 artists to Lidarr, unmonitored: nothing downloads. They will appear in Lidarr's artist list.")).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();
  expect(lidarr.posted).toHaveLength(0);

  await page.getByRole("button", { name: "Add the others to Lidarr" }).click();
  await dialog.getByRole("button", { name: "Add 1 artists" }).click();
  await expect(page.getByText("Added 1 \u00b7 already there 0 \u00b7 not matched 0")).toBeVisible();
  expect(lidarr.posted).toHaveLength(1);
  expect(lidarr.posted[0]).toMatchObject({
    artistName: "Sample Quartet",
    monitored: false,
    monitorNewItems: "none",
    addOptions: { monitor: "none", searchForMissingAlbums: false },
  });
  await expect(page.getByText("2 of your 2 library artists are in Lidarr")).toBeVisible();
});

test("requests: Settings has both suggestion sources, each saying what it sends", async ({ page }) => {
  await connect(page, lidarr.url);
  const related = page.getByRole("switch", { name: /Suggest related artists \(MusicBrainz\)/ });
  const similar = page.getByRole("switch", { name: /Suggest similar artists \(ListenBrainz\)/ });
  await expect(related).toContainText("Sends the MusicBrainz ids of your artists to MusicBrainz and nothing else.");
  await expect(similar).toContainText("Sends the MusicBrainz ids of your artists to ListenBrainz and nothing else.");
  await expect(related).toHaveAttribute("aria-checked", "false");
  await expect(similar).toHaveAttribute("aria-checked", "false");
});

test("requests: a proxy that answers 403 is not a wrong API key", async ({ page }) => {
  lidarr.forbid(true);
  try {
  await connect(page, lidarr.url);
    await page.getByRole("button", { name: "Test connection" }).click();
    await expect(page.getByRole("status").filter({ hasText: "Address refused this server" })).toBeVisible();
    await expect(page.getByRole("alert").filter({ hasText: "A proxy in front of Lidarr may be blocking it" }).first()).toBeVisible();
    await expect(page.getByText("Wrong API key")).toHaveCount(0);
  } finally {
    lidarr.forbid(false);
  }
});

test("requests: a Lidarr that nobody answers for is named", async ({ page }) => {
  const closed = await new Promise<number>((resolve) => {
    const s = net.createServer();
    s.listen(0, "127.0.0.1", () => {
      const { port } = s.address() as net.AddressInfo;
      s.close(() => resolve(port));
    });
  });
  await connect(page, `http://127.0.0.1:${closed}`);
  await page.getByRole("button", { name: "Test connection" }).click();
  await expect(page.getByRole("status").filter({ hasText: "Can't reach Lidarr" })).toBeVisible();
  await expect(page.getByRole("alert").filter({ hasText: `reach Lidarr at http://127.0.0.1:${closed}` }).first()).toBeVisible();
});

test("requests: a label's releases are listed newest first, and an album can be requested", async ({ page }) => {
  await connect(page, lidarr.url);
  await page.goto(`${target.url}/#/music/requests`);
  await page.getByRole("searchbox").first().fill("Sunday Tapes");
  const hit = page.getByRole("region", { name: "Labels" }).getByRole("link", { name: /Sunday Tapes/ });
  await expect(hit).toContainText("Label · 3 artists · 4 releases");
  await hit.click();
  await page.getByRole("button", { name: "Releases" }).click();
  const releases = page.getByRole("region", { name: /Albums and EPs/ });
  await expect(releases.getByRole("listitem").first()).toContainText("Duo EP");
  await expect(releases.getByRole("listitem")).toHaveCount(4);
  await expect(releases.getByRole("listitem").filter({ hasText: "Night Trains" })).toContainText("In your library");
  await releases.getByRole("button", { name: "Request Studio Album 1" }).click();
  await expect(releases.getByRole("button", { name: "Requested: Studio Album 1" })).toBeDisabled();
});

test("requests: with slskd set up, each row says where it stands on Soulseek", async ({ page }) => {
  const slskd = await launchFakeSlskd();
  slskd.search("Example Artist Studio Album 3");
  slskd.search("Example Artist Studio Album 4", { files: 24, users: 2 });
  slskd.search("Example Artist Studio Album 5", { state: "InProgress", hoursAgo: 0 });
  slskd.search("Example Artist Studio Album 6", { files: 10, users: 1 });
  slskd.download("peer", "Music\\Example Artist\\Studio Album 6", { state: "InProgress", size: 100, bytesTransferred: 40 });
  try {
    await connect(page, lidarr.url);
    const address = page.getByLabel("slskd URL");
    await address.fill(slskd.url);
    await address.press("Enter");
    await page.getByRole("button", { name: "Add slskd key" }).click();
    await page.getByLabel("slskd API key").fill("0123456789abcdef0123456789abcdef");
    await page.getByRole("button", { name: "Done" }).click();
    await page.goto(`${target.url}/#/music/requests`);
    await page.getByRole("searchbox").first().fill("example");
    await page.getByRole("button", { name: /^Show all/ }).first().click();
    for (const n of [3, 4, 5, 6, 7]) {
      await page.getByRole("button", { name: `Request Studio Album ${n}` }).click();
      await expect(page.getByRole("button", { name: `Requested: Studio Album ${n}` })).toBeDisabled();
    }
    await page.getByRole("searchbox").first().fill("");
    const row = (n: number) =>
      page.getByRole("region", { name: "In progress" }).getByRole("listitem").filter({ hasText: `Studio Album ${n} ·` });
    const slow = { timeout: 30_000 };
    await expect(row(3).getByText("Soulseek: nothing found · searched 2 h ago")).toBeVisible(slow);
    await expect(row(4).getByText("Soulseek: found at 2 users, nothing taken yet · searched 2 h ago")).toBeVisible(slow);
    await expect(row(5).getByText("Soulseek: searching now", { exact: true })).toBeVisible(slow);
    await expect(row(6).getByText("Soulseek: downloading from peer · 40 %")).toBeVisible(slow);
    await expect(row(7).getByText("Soulseek: no search seen yet")).toBeVisible(slow);
    await expect(row(3).getByText("Lidarr: nothing found")).toBeVisible(slow);
    await row(3).getByRole("button", { name: "Why and options for Studio Album 3" }).click();
    await expect(row(3).getByText("Soulseek: not connected.")).toHaveCount(0);
  } finally {
    await slskd.stop();
  }
});
