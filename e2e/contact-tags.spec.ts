import { expect, test } from "@playwright/test";
import { useServer } from "./helpers";

const target = useServer({ env: { TONEARM_COVER_SOURCES: "false" }, library: "contact" }, { needs: "player" });

test("a contact name is listed for a look, with the folder's name to write", async ({ page }) => {
  await page.goto(`${target.url}/#/music/tags`);
  const needs = page.getByRole("list", { name: "Needs you" });
  await expect(needs.getByRole("listitem")).toHaveCount(2);
  await expect(needs).toContainText("contact info");
  await expect(page.getByRole("list", { name: "Ready to fix" })).toHaveCount(0);
  await needs.getByRole("button", { name: /^booking@example\.com/ }).click();
  const step = page.getByRole("region", { name: "Needs you" });
  await expect(step.getByRole("textbox", { name: "Album", exact: true })).toHaveValue("Night Train");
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
