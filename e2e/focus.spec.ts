import { expect, test, type Locator, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({ library: "demo" });
});
test.afterAll(async () => {
  await target?.stop();
});

/** The focused element when it draws a ring, else "". */
const ringed = (page: Page) =>
  page.evaluate(() => {
    const el = document.activeElement;
    if (!el || el === document.body || getComputedStyle(el).outlineStyle === "none") return "";
    return el.getAttribute("aria-label") || el.className || el.tagName;
  });

const outline = (el: Locator) => el.evaluate((e) => getComputedStyle(e).outlineStyle);

test("the mouse leaves no focus ring; the keyboard shows one", async ({ page }) => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD");
  await page.goto(`${target.url}/`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  const bar = page.getByRole("region", { name: "Now playing" });
  const open = bar.locator(".np-open");
  const dialog = page.getByRole("dialog", { name: "Player" });
  const close = dialog.getByRole("button", { name: "Close player" });
  // A key after a click is what used to draw the ring.
  const none = async () => {
    expect(await ringed(page)).toBe("");
    await page.keyboard.press("Shift");
    await page.keyboard.press("x");
    expect(await ringed(page)).toBe("");
  };

  await open.click();
  await expect(dialog).toBeVisible();
  await none();
  expect(await outline(close)).toBe("none");
  await dialog.getByRole("button", { name: "Shuffle" }).click();
  await none();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(await outline(open)).toBe("none");

  await open.click();
  await close.click();
  await expect(dialog).toHaveCount(0);
  await none();
  expect(await outline(open)).toBe("none");

  const next = bar.getByRole("button", { name: "Next track" });
  await next.click();
  await none();
  await page.getByRole("link", { name: "Settings", exact: true }).click();
  await none();

  await open.focus();
  await page.keyboard.press("Enter");
  await expect(close).toBeFocused();
  expect(await outline(close)).toBe("solid");
  await page.keyboard.press("Tab");
  expect(await ringed(page)).not.toBe("");
  await page.keyboard.press("Escape");
  await expect(open).toBeFocused();
  expect(await outline(open)).toBe("solid");
});
