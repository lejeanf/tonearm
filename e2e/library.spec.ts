import { expect, test, type Page } from "@playwright/test";
import { SAMPLE, expectNoSeriousAxe, gotoReady, libraryIn, ready, useServer } from "./helpers";

test.describe("music folder", () => {
  const target = useServer({ library: "demo", music: ["Artist/Album/01.flac", "Artist/Album/02.mp3", "empty/notes.txt"] }, { needs: "server" });

  async function open(page: Page) {
    await gotoReady(page, `${target.url}/#/settings/library`);
  }

  test("the folder in use is shown, and cannot be saved without the helper", async ({ page }) => {
    await open(page);
    await expect(page.getByLabel("Folder path")).toHaveValue(/tonearm-e2e-music/);
    await expect(page.getByText(/run the installer on the server once/)).toBeVisible();
    await page.getByLabel("Folder path").fill("/srv/elsewhere");
    await expect(page.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
  });

  test("the library list is saved on request and says how many albums it holds", async ({ page }) => {
    await open(page);
    await expect(page.getByRole("heading", { name: "Library list" })).toBeVisible();
    await page.getByRole("button", { name: "Save now" }).click();
    await expect(page.getByText(/· \d+ albums?$/)).toBeVisible();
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
    await expectNoSeriousAxe(page);
  });
});

test.describe("library (fake MPD, scale library)", () => {
  const target = useServer(SAMPLE);

  test("A-Z rail: fits above the player bar, and a tap lands on the letter's first artist", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.setViewportSize({ width: 1100, height: 560 });
    await page.addInitScript(() =>
      document.addEventListener("DOMContentLoaded", () => {
        const s = document.createElement("style");
        s.textContent = ".al a.row{padding-bottom:4px}";
        document.head.append(s);
      }),
    );
    await page.goto(`${target.url}/#/music/artists`);
    await libraryIn(page);
    await page.locator(".al a.row").nth(20).waitFor();
    const fit = await page.evaluate(() => [
      document.querySelector(".rail")!.getBoundingClientRect().bottom,
      document.querySelector(".np")!.getBoundingClientRect().top,
    ]);
    expect(fit[0]).toBeLessThanOrEqual(fit[1]);
    await expect(page.locator(".rail")).toHaveClass(/short/);
    for (const [letter, name] of [["M", "Marlowe"], ["F", "Fable"]]) {
      const i = "ABCDEFGHIJKLMNOPQRSTUVWXYZ".indexOf(letter);
      const r = (await page.locator(".rail").boundingBox())!;
      await page.mouse.click(r.x + r.width / 2, r.y + (r.height * (i + 0.5)) / 27);
      await expect
        .poll(() =>
          page.evaluate(() => {
            const under = document.querySelector(".msticky")!.getBoundingClientRect().bottom + 12;
            return document.elementFromPoint(600, under)?.closest("li")?.querySelector(".rt")?.firstChild?.textContent ?? "";
          }),
        )
        .toBe(`${name} Atlas 1`);
    }
  });

  test("the artist list scrolls with a mouse drag and glides on release; a click still opens", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.setViewportSize({ width: 1100, height: 700 });
    await page.goto(`${target.url}/#/music/artists`);
    await libraryIn(page);
    await page.locator(".al a.row").nth(20).waitFor();
    const top = () => page.evaluate(() => document.querySelector(".shell")!.scrollTop);
    await page.mouse.move(500, 600);
    await page.mouse.down();
    for (let i = 1; i <= 12; i++) {
      await page.mouse.move(500, 600 - i * 30);
      await page.waitForTimeout(10);
    }
    await page.mouse.up();
    const released = await top();
    expect(released).toBeGreaterThan(300);
    await expect.poll(top).toBeGreaterThan(released + 50);
    await expect(page).toHaveURL(/#\/music\/artists$/);
    await page.waitForTimeout(1500);
    await page.mouse.click(500, 400);
    await expect(page).toHaveURL(/#\/music\/artist\/\d+$/);
  });

  test("A-Z rail, artist page, album page, play and queue", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/music/artists`);
    await ready(page);
    await libraryIn(page);
    await expect(page.locator(".pill")).toHaveCount(0);
    const rail = page.locator(".rail span");
    await expect(rail).toHaveCount(27);
    await rail.filter({ hasText: /^M$/ }).click();
    const marlowe = page.locator(".al a.row").filter({ hasText: "Marlowe" }).first();
    await expect(marlowe).toBeInViewport();
    await expect(page.locator(".rail .on").filter({ hasText: /^M$/ })).toHaveCount(1);
    await marlowe.click();
    await expect(page.locator("#h-art")).toContainText("Marlowe");
    await expect(page.getByText(/\d+ albums · \d+ tracks/)).toBeVisible();
    await page.locator("a.tile").first().click();
    await expect(page).toHaveURL(/#\/music\/album\/\d+$/);
    const first = page.locator("ol.tracks li").first();
    await expect(first).toBeVisible();
    const title = (await first.locator(".rt").innerText()).split("\n")[0].trim();
    await page.locator(".hbtns").getByRole("button", { name: "Play", exact: true }).click();
    await page.getByRole("button", { name: "Add album to queue" }).click();
    await expect(page.getByText("Added to queue")).toBeVisible();
    await page.goto(`${target.url}/#/queue`);
    await expect(page.locator("li.split").filter({ hasText: title }).first()).toBeVisible();
  });

  test("search finds artists, albums and tracks; a track hit plays", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/music`);
    await ready(page);
    await libraryIn(page);
    await page.getByLabel("Search your library").fill("harbour");
    await expect(page.locator("#h-sa")).toBeVisible();
    await expect(page.locator("#h-sb")).toBeVisible();
    await expect(page.locator("#h-st")).toBeVisible();
    await page.locator("#h-st").locator("..").getByRole("button", { name: /^Add .* to queue$/ }).first().click();
    await expect(page.getByText("Added to queue")).toBeVisible();
    await page.getByLabel("Search your library").fill("zzzz qqqq");
    await expect(page.getByText("Nothing in your library matches.")).toBeVisible();
  });

  test("search: words in any order, five best hits, Show all for the rest", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/music`);
    await ready(page);
    await libraryIn(page);
    const box = page.getByLabel("Search your library");
    const artists = page.locator("section[aria-labelledby=h-sa]");
    await box.fill("harbour");
    await expect(artists.locator("li")).toHaveCount(5);
    await artists.getByRole("button", { name: "Show all (64)" }).click();
    await expect(artists.locator("li")).toHaveCount(64);
    await artists.locator("li a").nth(40).click();
    await expect(page).toHaveURL(/#\/music\/artist\//);
    await page.goBack();
    await expect(artists.locator("li")).toHaveCount(64);
    await box.fill("amber harbour 1");
    await expect(artists.locator("li").first()).toContainText("Amber Harbour 1");
    await box.fill("harbour amber");
    await expect(artists.locator("li").first()).toContainText("Amber Harbour");
  });

  test("the focused search box shows its whole ring under the header", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(`${target.url}/#/music`);
    await ready(page);
    await page.getByLabel("Search your library").focus();
    const top = await page.locator(".msticky .search").evaluate((box) => {
      const shadow = getComputedStyle(box).boxShadow;
      const spread = shadow.includes("inset") ? 0 : Number(shadow.match(/(-?[\d.]+)px/g)?.[3]?.slice(0, -2) ?? 0);
      const r = box.getBoundingClientRect();
      const hit = document.elementFromPoint(r.x + r.width / 2, r.y - spread + 0.5);
      return { shadow, shown: Boolean(hit && box.closest(".msticky")?.contains(hit)) };
    });
    expect(top.shadow).not.toBe("none");
    expect(top.shown, "focus ring covered at the top").toBe(true);
  });

  test("Settings > Library shows the real counts and rescans", async ({ page }) => {
    test.skip(!target.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
    await page.goto(`${target.url}/#/settings/library`);
    await ready(page);
    const value = (label: string) => page.locator(".setrow").filter({ hasText: label }).locator(".val");
    await expect(value("Albums")).toHaveText("3000", { timeout: 30_000 });
    await expect(value("Tracks")).toHaveText("40000");
    await expect(value("Artists")).toHaveText("1000");
    await page.getByRole("button", { name: "Rescan" }).click();
    await expect(page.getByText("Rescan started")).toBeVisible();
    await expect(page.getByRole("button", { name: "Rescan" })).toBeEnabled({ timeout: 30_000 });
  });
});
