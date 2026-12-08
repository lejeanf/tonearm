// The Discover filter sheet ends in a list, an empty state or an error, whatever the
// directory does. The server's answer is stubbed, so no directory is needed.
import { expect, test, type Page, type Route } from "@playwright/test";
import { startServer } from "./start-server.mjs";

const LISTS = {
  tags: [{ value: "jazz", label: "jazz", count: 4 }],
  countries: [{ value: "NO", label: "Norway", count: 3 }],
  languages: [],
};

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer();
});
test.afterAll(async () => {
  await target?.stop();
});
test.use({ serviceWorkers: "block", viewport: { width: 390, height: 844 } });

async function discover(page: Page, filters: (route: Route) => unknown) {
  await page.route("**/api/radio/filters", filters);
  await page.route("**/api/radio/search**", (r) => r.fulfill({ json: { hits: [], from_url: false } }));
  await page.goto(`${target.url}/#/radios/discover`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
}

test("radios: a filter sheet opened before the lists arrive fills in", async ({ page }) => {
  let answer = () => {};
  const held = new Promise<void>((r) => (answer = r));
  await discover(page, async (r) => {
    await held;
    await r.fulfill({ json: LISTS });
  });
  await page.getByRole("button", { name: /^Country/ }).click();
  const sheet = page.getByRole("dialog", { name: "Country" });
  await expect(sheet.getByRole("status")).toHaveText("Loading…");
  answer();
  await expect(sheet.getByRole("button", { name: "Norway" })).toBeVisible();
});

test("radios: a directory that fails shows an error with Try again", async ({ page }) => {
  let down = true;
  await discover(page, (r) =>
    down ? r.fulfill({ status: 502, body: "the station directory did not answer" }) : r.fulfill({ json: LISTS }),
  );
  await page.getByRole("button", { name: /^Genre/ }).click();
  const sheet = page.getByRole("dialog", { name: "Genre" });
  await expect(sheet.getByRole("alert")).toContainText("did not answer");
  down = false;
  await sheet.getByRole("button", { name: "Try again" }).click();
  await expect(sheet.getByRole("button", { name: "jazz" })).toBeVisible();
});

test("radios: an empty filter list says so", async ({ page }) => {
  await discover(page, (r) => r.fulfill({ json: LISTS }));
  await page.getByRole("button", { name: /^Language/ }).click();
  const sheet = page.getByRole("dialog", { name: "Language" });
  await expect(sheet.getByRole("alert")).toContainText("listed no languages");
});
