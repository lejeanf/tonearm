/**
 * Music › Covers › Search all on a real server and the fake MPD's large library: the search
 * runs on the server, its progress shows in the summary bar and outlives a page reload, Stop
 * ends it, and the albums it searched say so in their row. Online sources are off
 * (TONEARM_COVER_SOURCES=false), so every album is "not found" and nothing is written.
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
 */
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({ env: { TONEARM_COVER_SOURCES: "false" } });
});
test.afterAll(async () => {
  await target?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD (TONEARM_BIN, TONEARM_FAKE_MPD)");
});

test.describe.configure({ mode: "serial" });

async function open(page: Page) {
  await page.goto(`${target.url}/#/music/covers`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  await page.locator("ul.ctbl > li").first().waitFor();
}

test("Search selected searches only the albums ticked", async ({ page }) => {
  await open(page);
  const names = await page.locator("ul.ctbl > li .c-main > span").evaluateAll((e) =>
    e.slice(0, 2).map((x) => x.textContent ?? ""),
  );
  const rowOf = (name: string) =>
    page.locator("ul.ctbl > li", { has: page.getByRole("checkbox", { name: `Select ${name}`, exact: true }) });
  for (const name of names) await rowOf(name).locator(".c-sel").check();
  await page.getByRole("region", { name: "Selection" }).getByRole("button", { name: "Search selected" }).click();
  await expect(page.getByRole("region", { name: "Selection" })).toBeHidden();
  // Missing albums no source knows go on the Wanted list.
  await page.locator(".sumbar").getByRole("button", { name: "2 wanted" }).click();
  for (const name of names) {
    await expect(rowOf(name).first().locator(".c-meta")).toHaveText("No source knows this album");
  }
  await expect(page.locator("ul.ctbl .c-meta", { hasText: "No source knows this album" })).toHaveCount(2);
});

test("Search all runs on the server, shows its progress through a reload and stops", async ({ page }) => {
  await open(page);
  const bar = page.locator(".sumbar");
  const start = bar.getByRole("button", { name: /^Search all \d+$/ });
  await start.click();
  const progress = bar.getByRole("status").filter({ hasText: /^Searching \d+ of \d+… · \d+ found$/ });
  await expect(progress).toBeVisible();

  await open(page);
  await expect(progress).toBeVisible();

  await bar.getByRole("button", { name: "Stop" }).click();
  await expect(progress).toBeHidden();
  await expect(start).toBeVisible();
  // Missing albums no source knows go on the Wanted list.
  await bar.getByRole("button", { name: /^\d+ wanted$/ }).click();
  await expect(page.locator("ul.ctbl .c-meta", { hasText: "No source knows this album" }).first()).toBeVisible();
});
