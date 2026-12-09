// Settings > Library: the music folder and its Test button, against the real server. Without
// the root helper (as here) the server tests the folder itself and nothing can be saved.
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

let target: Awaited<ReturnType<typeof startServer>>;

test.beforeAll(async () => {
  target = await startServer({ library: "demo", music: ["Artist/Album/01.flac", "Artist/Album/02.mp3", "empty/notes.txt"] });
});

test.afterAll(async () => {
  await target?.stop();
});

async function open(page: Page) {
  await page.goto(`${target.url}/#/settings/library`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
}

test.describe("music folder", () => {
  test.beforeEach(() => {
    test.skip(!target.hasServer, "needs the server (TONEARM_BIN)");
  });

  test("the folder in use is shown, and cannot be saved without the helper", async ({ page }) => {
    await open(page);
    await expect(page.getByLabel("Folder path")).toHaveValue(/tonearm-e2e-music/);
    await expect(page.getByText(/run the installer on the server once/)).toBeVisible();
    await page.getByLabel("Folder path").fill("/srv/elsewhere");
    await expect(page.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  test("Test says what is wrong with a folder", async ({ page }) => {
    await open(page);
    const path = page.getByLabel("Folder path");
    const run = page.getByRole("button", { name: "Test", exact: true });
    await path.fill("/srv/surely-not-there");
    await run.click();
    await expect(page.getByText("Not found: /srv/surely-not-there")).toBeVisible();
    await path.fill("/etc");
    await run.click();
    await expect(page.getByText(/That is a system folder/)).toBeVisible();
    await path.fill("music");
    await run.click();
    await expect(page.getByText("Enter a full path, starting with /")).toBeVisible();
  });

  test("Test counts the audio files of a folder, and says when there are none", async ({ page }) => {
    await open(page);
    const path = page.getByLabel("Folder path");
    const run = page.getByRole("button", { name: "Test", exact: true });
    await expect(path).toHaveValue(/tonearm-e2e-music/);
    const music = await path.inputValue();
    await run.click();
    await expect(page.getByText("2 audio files found")).toBeVisible();
    await path.fill(`${music}/empty`);
    await run.click();
    await expect(page.getByText("0 audio files found")).toBeVisible();
    const results = await new AxeBuilder({ page }).analyze();
    const bad = results.violations.filter((v) => v.impact === "serious" || v.impact === "critical");
    expect(bad, JSON.stringify(bad.map((v) => [v.id, v.nodes.map((n) => n.target)]))).toEqual([]);
  });
});
