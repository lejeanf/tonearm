import { expect, test } from "@playwright/test";
import { expectNoSeriousAxe, gotoReady, useServer } from "./helpers";

const DAY = 86_400;
const now = Math.floor(Date.now() / 1000);
const BAND = "The Example Band/First Light";
const QUARTET = "Sample Quartet/Night Trains";
const MIX = "Compilations/Station Mix";

const dated = (uris: string[], at: number) => uris.map((uri) => [uri, { at, print: 1, ms: 1 }]);
const added = {
  files: Object.fromEntries([
    ...dated(["01 Opening", "02 Harbour", "03 Paper Moon", "04 Long Way Round", "05 Closing"].map((t) => `${BAND}/${t}.flac`), now - 400 * DAY),
    ...dated(["01 Platform", "02 Signal", "03 Midnight Express", "04 Siding"].map((t) => `${QUARTET}/${t}.flac`), now - 300 * DAY),
    ...dated([`${QUARTET}/05 Terminus.flac`], now),
    ...dated(["CD1/01 Arrivals", "CD1/02 Overpass", "CD2/01 Departures"].map((t) => `${MIX}/${t}.flac`), now - 10 * DAY),
  ]),
};

const target = useServer(
  { library: "demo", env: { TONEARM_COVER_SOURCES: "false" }, files: { "library-added.json": JSON.stringify(added) } },
  { needs: "player" },
);

test("Recent lists the newest albums first, by when they were added", async ({ page }) => {
  await gotoReady(page, `${target.url}/#/music`);
  await page.getByRole("navigation", { name: "Music sections" }).getByRole("link", { name: "Recent" }).click();
  await expect(page).toHaveURL(/#\/music\/recent$/);
  await expect(page.locator("main .tile .tt")).toHaveText(["Night Trains", "Station Mix", "First Light"]);
  await expect(page.locator("main h2")).toHaveText(["Added today", "Added in the last 30 days", "Added earlier"]);
  await expectNoSeriousAxe(page);
});

test("an album opened from Recent goes back to Recent", async ({ page }) => {
  await gotoReady(page, `${target.url}/#/music/recent`);
  await page.getByRole("link", { name: /Night Trains/ }).click();
  await expect(page).toHaveURL(/#\/music\/album\/\d+$/);
  await expect(page.locator("a.back")).toHaveText("Recent");
  await page.locator("a.back").click();
  await expect(page).toHaveURL(/#\/music\/recent$/);
});

test("the four sections fit a small phone, and a search from Recent searches the library", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  await gotoReady(page, `${target.url}/#/music/recent`);
  const links = page.getByRole("navigation", { name: "Music sections" }).getByRole("link");
  await expect(links).toHaveText(["Artists", "Recent", "Playlists", "Requests"]);
  expect(await links.evaluateAll((all) => all.every((a) => a.scrollWidth <= a.clientWidth))).toBe(true);
  await page.getByLabel("Search your library").fill("first light");
  await expect(page.getByRole("region", { name: "Albums" }).getByRole("link", { name: /First Light/ })).toBeVisible();
});
