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
});
