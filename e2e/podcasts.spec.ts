import { expect, test } from "@playwright/test";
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

    await page.getByRole("button", { name: "Download: First one" }).click();
    await expect(page.getByRole("button", { name: "Play: First one" })).toBeVisible();
    await page.getByRole("button", { name: "Resume: Second one" }).click();
    await page.getByRole("button", { name: "Remove the download: Third one" }).click();
    await expect.poll(() => posts.length).toBe(3);
    expect(posts[0]).toContain('"id":"0123456789abcdef"');
    expect(posts[1]).toContain('play {"feed_id":11,"id":"1123456789abcdef","from_start":false}');
    expect(posts[2]).toContain("remove-download");

    await page.getByRole("button", { name: "Podcasts" }).click();
    await expect(page.getByRole("searchbox")).toBeVisible();
  });
});
