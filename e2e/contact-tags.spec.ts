/**
 * Albums named with an email address or a telephone number, on a real server: Tags & names
 * lists them for a look (the folder names alone are never certain), and Covers offers no
 * search for them but a link to the fix.
 *
 * Needs TONEARM_BIN and TONEARM_FAKE_MPD.
 */
import { expect, test } from "@playwright/test";
import { startServer } from "./start-server.mjs";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({ env: { TONEARM_COVER_SOURCES: "false" }, library: "contact" });
});
test.afterAll(async () => {
  await target?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD (TONEARM_BIN, TONEARM_FAKE_MPD)");
});

test("a contact name is listed for a look, with the folder's name to write", async ({ page }) => {
  await page.goto(`${target.url}/#/music/tags`);
  const needs = page.getByRole("list", { name: "Needs you" });
  await expect(needs.getByRole("listitem")).toHaveCount(2);
  await expect(needs).toContainText("contact info");
  await expect(page.getByRole("list", { name: "Ready to fix" })).toHaveCount(0);
  await needs.getByRole("button", { name: "Review: booking@example.com" }).click();
  await expect(page.getByText("Night Train").first()).toBeVisible();
});

test("Covers does not search for a contact name and links to the fix", async ({ page }) => {
  await page.goto(`${target.url}/#/music/covers`);
  const rows = page.getByRole("list", { name: "Albums to fix" });
  await expect(rows.getByRole("listitem")).toHaveCount(2);
  await expect(rows).toContainText("Album name looks like contact info");
  await expect(rows.getByRole("button", { name: /^Search a cover/ })).toHaveCount(0);
  await expect(page.getByRole("button", { name: /^Search all/ })).toHaveCount(0);
  await rows.getByRole("link", { name: "Fix it in Tags & names" }).filter({ visible: true }).first().click();
  await expect(page).toHaveURL(/#\/music\/tags$/);
});
