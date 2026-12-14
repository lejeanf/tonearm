import { expect, test, type Page } from "@playwright/test";
import { gotoReady, useServer } from "./helpers";

const target = useServer({ env: { TONEARM_COVER_SOURCES: "false" } }, { needs: "player" });

test.describe.configure({ mode: "serial" });

async function open(page: Page) {
  await gotoReady(page, `${target.url}/#/music/covers`);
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
  await bar.getByRole("button", { name: /^\d+ wanted$/ }).click();
  await expect(page.locator("ul.ctbl .c-meta", { hasText: "No source knows this album" }).first()).toBeVisible();
});
