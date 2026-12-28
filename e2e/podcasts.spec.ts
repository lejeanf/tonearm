import { expect, test, type Page } from "@playwright/test";
import { launchFakePodcastIndex } from "./fake-podcast-index.mjs";
import { gotoReady, SAMPLE, useServer } from "./helpers";

let directory: Awaited<ReturnType<typeof launchFakePodcastIndex>> | undefined;

const target = useServer(async () => {
  directory = process.env.TONEARM_BIN ? await launchFakePodcastIndex() : undefined;
  const env = { ...SAMPLE.env, ...(directory ? { TONEARM_PODCASTS_DIRECTORY_URL: directory.url } : {}) };
  return { ...SAMPLE, env };
});

test.afterAll(async () => {
  await directory?.stop();
});

const menu = (page: Page, name: string) => page.getByRole("button", { name: new RegExp(`^(Any )?${name}(:|$)`, "i") });

async function withKey(page: Page) {
  const saved = await page.request.post(`${target.url}/api/podcasts/keys`, {
    data: { key: "test-key", secret: "test-secret" },
    headers: { origin: target.url },
  });
  expect(saved.status()).toBe(200);
}

async function choose(page: Page, name: string, value: string) {
  await menu(page, name).click();
  const sheet = page.getByRole("dialog", { name });
  await sheet.getByRole("button", { name: value, exact: true }).click();
  await expect(sheet).toBeHidden();
}

test.describe("podcasts", () => {
  test("search needs a key, then finds shows, subscribes and unsubscribes", async ({ page }) => {
    test.skip(!target.hasServer, "needs the Tonearm server (TONEARM_BIN)");
    await gotoReady(page, `${target.url}/#/podcasts`);
    await expect(page.getByRole("link", { name: "Podcasts" }).first()).toBeVisible();
    await expect(page.getByText("Add your free Podcast Index key")).toBeVisible();

    await page.getByRole("link", { name: "Settings", exact: true }).first().click();
    await page.goto(`${target.url}/#/settings/podcasts`);
    await page.getByRole("button", { name: "Add" }).first().click();
    await page.getByLabel("Podcast Index key").fill("test-key");
    await page.getByRole("button", { name: "Done" }).click();
    await page.getByRole("button", { name: "Add" }).first().click();
    await page.getByLabel("Podcast Index secret").fill("test-secret");
    await page.getByRole("button", { name: "Done" }).click();
    await expect(page.getByText("Set", { exact: true })).toHaveCount(2);

    await page.goto(`${target.url}/#/podcasts`);
    await page.getByRole("searchbox").fill("studio");
    const subscribe = page.getByRole("button", { name: "Subscribe: Studio Notes" });
    await expect(subscribe).toBeVisible();
    await expect(page.getByText("Long Drive")).toHaveCount(0);
    await subscribe.click();
    await expect(page.getByRole("button", { name: "Subscribed: Studio Notes" }).first()).toBeVisible();

    await page.reload();
    await page.getByRole("searchbox").fill("synth");
    await expect(page.getByText("Synth Hour")).toBeVisible();
    await expect(page.getByText("Your podcasts")).toHaveCount(0);
    await page.getByRole("searchbox").fill("");
    await expect(page.getByRole("heading", { name: "Your podcasts" })).toBeVisible();
    await page.getByRole("button", { name: "Subscribed: Studio Notes" }).click();
    await expect(page.getByText("Studio Notes")).toHaveCount(0);

    const asked = await (await fetch(`${directory!.url}/__seen`)).json();
    expect(asked.some((u: string) => u.startsWith("/search/byterm?q=studio"))).toBe(true);
    expect(asked.join(" ")).not.toContain("test-key");
    expect(asked.join(" ")).not.toContain("test-secret");
  });

  test("a show lists its episodes, downloads, plays and removes them", async ({ page }) => {
    test.skip(!target.hasServer, "needs the Tonearm server (TONEARM_BIN)");
    const episode = (over: Record<string, unknown>) => ({
      id: "0123456789abcdef",
      title: "First one",
      published_ms: 1749520800000,
      duration_s: 3723,
      state: "remote",
      ...over,
    });
    let episodes = [
      episode({}),
      episode({ id: "1123456789abcdef", title: "Second one", state: "downloaded", position_ms: 61000 }),
      episode({ id: "2123456789abcdef", title: "Third one", state: "downloaded", played: true }),
    ];
    const posts: string[] = [];
    await page.route("**/api/podcasts/episodes*", (route) =>
      route.fulfill({
        json: { show: { feed_id: 11, title: "Studio Notes", feed_url: "https://f.example.com/a.xml", subscribed: true }, episodes },
      }),
    );
    for (const name of ["download", "play", "remove-download"]) {
      await page.route(`**/api/podcasts/${name}`, async (route) => {
        posts.push(`${name} ${route.request().postData()}`);
        if (name === "download") episodes = [episode({ state: "downloaded" }), ...episodes.slice(1)];
        await route.fulfill({ status: name === "download" ? 202 : 204 });
      });
    }
    await gotoReady(page, `${target.url}/#/podcasts`);
    await page.getByRole("searchbox").fill("studio");
    await page.getByRole("button", { name: "Subscribe: Studio Notes" }).click();
    await page.getByRole("searchbox").fill("");
    await page.getByRole("list", { name: "Your podcasts" }).getByRole("button", { name: "Episodes of Studio Notes" }).click();

    await expect(page.getByRole("heading", { name: "Studio Notes" })).toBeVisible();
    await expect(page.getByText("2025-06-10 · 1:02:03 · Stopped at 1:01")).toBeVisible();
    await expect(page.getByText("2025-06-10 · 1:02:03 · Played")).toBeVisible();
    await expect(page.getByRole("button", { name: "Resume: Second one" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Play: Third one" })).toBeVisible();

    await page.getByRole("button", { name: "Play online: First one" }).click();
    await page.getByRole("button", { name: "Download: First one" }).click();
    await expect(page.getByRole("button", { name: "Play: First one" })).toBeVisible();
    await page.getByRole("button", { name: "Resume: Second one" }).click();
    await page.getByRole("button", { name: "Remove the download: Third one" }).click();
    await expect.poll(() => posts.length).toBe(4);
    expect(posts[0]).toContain('play {"feed_id":11,"id":"0123456789abcdef","from_start":false}');
    expect(posts[1]).toContain('download {"feed_id":11,"id":"0123456789abcdef"}');
    expect(posts[2]).toContain('play {"feed_id":11,"id":"1123456789abcdef","from_start":false}');
    expect(posts[3]).toContain("remove-download");

    await page.getByRole("button", { name: "Podcasts" }).click();
    await expect(page.getByRole("searchbox")).toBeVisible();
  });

  test("episodes of every show can be filtered and grouped", async ({ page }) => {
    test.skip(!target.hasServer, "needs the Tonearm server (TONEARM_BIN)");
    const entry = (feed_id: number, show: string, id: string, over: Record<string, unknown>) => ({
      feed_id,
      show,
      episode: { id, title: `${show} ${id}`, published_ms: 1749520800000, duration_s: 1200, state: "remote", ...over },
    });
    const resumed = entry(1, "Studio Notes", "0123456789abcdef", { state: "downloaded", position_ms: 61000 });
    const long = entry(1, "Studio Notes", "1123456789abcdef", { duration_s: 4000 });
    const short = entry(2, "Long Drive", "2123456789abcdef", { duration_s: 300 });
    const asked: string[] = [];
    await page.route("**/api/podcasts/browse*", (route) => {
      const url = new URL(route.request().url());
      asked.push(url.search);
      const p = url.searchParams;
      let groups = [{ title: "Continue listening", items: [resumed] }];
      if (p.get("group") === "topic") {
        groups = [
          { title: "Music", items: [resumed, long] },
          { title: "Travel", items: [short] },
        ];
      }
      if (p.get("length") === "short") groups = [{ title: "Travel", items: [short] }];
      if (p.get("downloaded") === "1") groups = [{ title: "Music", items: [resumed] }];
      return route.fulfill({ json: { groups, categories: ["Music", "Travel"], languages: ["en"], total: 3 } });
    });
    await gotoReady(page, `${target.url}/#/podcasts`);
    await page.getByRole("button", { name: "Episodes", exact: true }).click();

    await expect(page.getByRole("heading", { name: "Continue listening" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Resume: Studio Notes 0123456789abcdef" })).toBeVisible();

    await page.getByLabel("Group by").selectOption("By topic");
    await expect(page.getByRole("heading", { name: "Music" })).toBeVisible();
    await expect(page.getByRole("heading", { name: "Travel" })).toBeVisible();

    await page.getByLabel("Length").selectOption("Under 15 min");
    await expect(page.getByRole("heading", { name: "Music" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Download: Long Drive 2123456789abcdef" })).toBeVisible();

    await page.getByLabel("Length").selectOption("Any length");
    await page.getByRole("button", { name: "Downloaded", exact: true }).click();
    await expect(page.getByRole("heading", { name: "Travel" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Resume: Studio Notes 0123456789abcdef" })).toBeVisible();
    const last = new URLSearchParams(asked[asked.length - 1]);
    expect(last.get("group")).toBe("topic");
    expect(last.get("downloaded")).toBe("1");
    expect(last.get("length")).toBe("any");
  });

  test("discover lists trending and new shows, filters them, and subscribing opens the show", async ({ page }) => {
    test.skip(!target.hasServer, "needs the Tonearm server (TONEARM_BIN)");
    await gotoReady(page, `${target.url}/#/podcasts`);
    await page.getByRole("button", { name: "Discover", exact: true }).click();
    await expect(page.getByRole("heading", { name: "Trending" })).toBeVisible();
    await expect(page.getByText("Studio Notes")).toBeVisible();
    await expect(page.getByText("Long Drive")).toBeVisible();

    const [category, language] = await Promise.all(["Category", "Language"].map((name) => menu(page, name).boundingBox()));
    expect(language!.y - (category!.y + category!.height), "space between the menus").toBe(12);
    expect(Math.min(category!.height, language!.height), "height of a menu").toBeGreaterThanOrEqual(44);

    await choose(page, "Language", "French");
    await expect(page.getByText("Studio Notes")).toHaveCount(0);
    await expect(page.getByText("Long Drive")).toBeVisible();
    await choose(page, "Language", "Any");
    await choose(page, "Category", "Music");
    await expect(page.getByText("Long Drive")).toHaveCount(0);
    await expect(page.getByText("Synth Hour")).toBeVisible();

    await page.getByRole("button", { name: "New shows" }).click();
    await expect(page.getByRole("heading", { name: "New shows" })).toBeVisible();

    await page.getByRole("button", { name: "Subscribe: Synth Hour" }).click();
    await expect(page.getByRole("heading", { name: "Synth Hour" })).toBeVisible();
    const back = page.getByRole("button", { name: "Podcasts" });
    await expect(back).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    await back.click();
    await choose(page, "Category", "Any");
    const wide = async (name: string) => (await page.getByRole("button", { name }).boundingBox())!.width;
    for (const size of ["", "20px"]) {
      await page.evaluate((s) => (document.body.style.fontSize = s), size);
      expect(await wide("Subscribed: Synth Hour"), `text size ${size || "normal"}`).toBe(await wide("Subscribe: Long Drive"));
    }
    await page.evaluate(() => (document.body.style.fontSize = ""));
    await page.getByRole("button", { name: "Subscribed: Synth Hour" }).click();

    const asked: string[] = await (await fetch(`${directory!.url}/__seen`)).json();
    expect(asked).toContain("/podcasts/trending?max=30&lang=fr");
    expect(asked).toContain("/podcasts/trending?max=30&cat=Music");
    expect(asked.some((u) => u.startsWith("/recent/feeds?max=30"))).toBe(true);
    expect(asked.join(" ")).not.toContain("test-key");
  });

  test("the discover menus say what was chosen, also after the answer, a show and another view", async ({ page }) => {
    test.skip(!target.hasServer, "needs the Tonearm server (TONEARM_BIN)");
    await withKey(page);
    await page.setViewportSize({ width: 390, height: 844 });
    await gotoReady(page, `${target.url}/#/podcasts`);
    await page.getByRole("button", { name: "Discover", exact: true }).click();
    await expect(page.getByText("Long Drive")).toBeVisible();
    await expect(menu(page, "Category")).toHaveText("Any category");
    await expect(menu(page, "Language")).toHaveText("Any language");

    await choose(page, "Category", "Music");
    await expect(page.getByText("Long Drive")).toHaveCount(0);
    await expect(page.getByText("Synth Hour")).toBeVisible();
    await expect(menu(page, "Category")).toHaveText("Category: Music");
    await choose(page, "Language", "English");
    await expect(page.getByText("Synth Hour")).toBeVisible();
    await expect(menu(page, "Language")).toHaveText("Language: English");

    await page.getByRole("button", { name: "Episodes of Synth Hour" }).click();
    await page.getByRole("button", { name: "Podcasts", exact: true }).click();
    await expect(menu(page, "Category")).toHaveText("Category: Music");
    await page.getByRole("button", { name: "Shows", exact: true }).click();
    await page.getByRole("button", { name: "Discover", exact: true }).click();
    await expect(menu(page, "Category")).toHaveText("Category: Music");
    await expect(menu(page, "Language")).toHaveText("Language: English");
    await menu(page, "Category").click();
    const rows = page.getByRole("dialog", { name: "Category" }).getByRole("listitem");
    const [first, second] = [(await rows.nth(0).boundingBox())!, (await rows.nth(1).boundingBox())!];
    expect(first.height, "height of a choice").toBeGreaterThanOrEqual(44);
    expect(second.y - (first.y + first.height), "space between choices").toBeGreaterThanOrEqual(8);
  });

  test("discover searches by keywords within the chosen category and language", async ({ page }) => {
    test.skip(!target.hasServer, "needs the Tonearm server (TONEARM_BIN)");
    await withKey(page);
    await gotoReady(page, `${target.url}/#/podcasts`);
    await page.getByRole("button", { name: "Discover", exact: true }).click();
    await page.getByRole("searchbox").fill("o");
    await expect(page.getByRole("heading", { name: "Results" })).toBeVisible();
    await expect(page.getByText("Long Drive")).toBeVisible();
    await expect(page.getByText("Studio Notes")).toBeVisible();
    await expect(page.getByRole("button", { name: "Trending" })).toHaveCount(0);
    await choose(page, "Language", "French");
    await expect(page.getByText("Studio Notes")).toHaveCount(0);
    await expect(page.getByText("Long Drive")).toBeVisible();
    await page.getByRole("searchbox").fill("nothing like it");
    await expect(page.getByText("Nothing listed for these choices.")).toBeVisible();
    await page.getByRole("searchbox").fill("");
    await expect(page.getByRole("heading", { name: "Trending" })).toBeVisible();
    await expect(page.getByText("Long Drive")).toBeVisible();
  });

  test("a show opens and plays without a subscription, and offers one", async ({ page }) => {
    test.skip(!target.hasServer, "needs the Tonearm server (TONEARM_BIN)");
    await withKey(page);
    let subscribed = false;
    const played: unknown[] = [];
    await page.route("**/api/podcasts/episodes?*", (route) =>
      route.fulfill({
        json: {
          show: { feed_id: 12, title: "Long Drive", feed_url: "https://feeds.example.com/12.xml", subscribed },
          episodes: [{ id: "0123456789abcdef", title: "On the road", state: "remote" }],
        },
      }),
    );
    await page.route("**/api/podcasts/play", (route) => {
      played.push(route.request().postDataJSON());
      return route.fulfill({ status: 204 });
    });
    await page.route("**/api/podcasts/subscribe", (route) => {
      subscribed = true;
      return route.continue();
    });
    await gotoReady(page, `${target.url}/#/podcasts`);
    await page.getByRole("button", { name: "Discover", exact: true }).click();
    await page.getByRole("button", { name: "Episodes of Long Drive" }).click();
    await page.getByRole("button", { name: "Play online: On the road" }).click();
    await expect.poll(() => played).toEqual([{ feed_id: 12, id: "0123456789abcdef", from_start: false }]);
    expect(subscribed).toBe(false);
    await expect(page.getByRole("button", { name: "Download: On the road" })).toHaveCount(0);
    await page.getByRole("button", { name: "Subscribe: Long Drive" }).click();
    await expect(page.getByRole("button", { name: "Subscribed: Long Drive" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Download: On the road" })).toBeVisible();
    await page.getByRole("button", { name: "Subscribed: Long Drive" }).click();
    await expect(page.getByRole("button", { name: "Subscribe: Long Drive" })).toBeVisible();
  });

  test("the search bar keeps its distance from the switch above it", async ({ page }) => {
    test.skip(!target.hasServer, "needs the Tonearm server (TONEARM_BIN)");
    await withKey(page);
    await gotoReady(page, `${target.url}/#/podcasts`);
    for (const view of ["Shows", "Discover"]) {
      await page.getByRole("button", { name: view, exact: true }).click();
      const above = (await page.getByRole("group", { name: "Podcasts view" }).boundingBox())!;
      const search = (await page.getByRole("searchbox").locator("..").boundingBox())!;
      expect(search.y - (above.y + above.height), view).toBe(12);
    }
  });
});
