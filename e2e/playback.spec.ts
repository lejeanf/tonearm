import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({ library: "demo" });
});
test.afterAll(async () => {
  await target?.stop();
});

/** The first match of `what` in a fresh connection's snapshot. */
function snapshot(page: Page, what: string): Promise<string> {
  return page.evaluate(
    (what) =>
      new Promise<string>((resolve) => {
        const ws = new WebSocket(`${location.origin.replace(/^http/, "ws")}/ws`);
        ws.onmessage = (e) => {
          const m = new RegExp(what).exec(String(e.data));
          if (m) {
            ws.close();
            resolve(m[1]);
          }
        };
      }),
    what,
  );
}

const mpdCrossfade = async (page: Page) => Number(await snapshot(page, '"crossfade_s":([0-9]+)'));

test("playback settings are saved and put back on MPD", async ({ page }) => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD");
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${target.url}/#/settings/playback`);
  const choice = (group: string, name: string) => page.getByRole("group", { name: group }).getByRole("button", { name });
  const gapless = page.getByRole("switch", { name: /Gapless albums/ });

  // The defaults, on the page and on MPD.
  await expect(choice("Crossfade", "2 s")).toHaveAttribute("aria-pressed", "true");
  await expect(choice("ReplayGain", "Off")).toHaveAttribute("aria-pressed", "true");
  await expect(gapless).toHaveAttribute("aria-checked", "true");
  await expect(page.getByText("Fake output")).toBeVisible();
  await expect(page.getByText("Preview", { exact: true })).toHaveCount(0);
  await expect.poll(() => mpdCrossfade(page)).toBe(2);
  await page.screenshot({ path: test.info().outputPath("playback.png") });

  await choice("Crossfade", "8 s").click();
  await choice("ReplayGain", "Album").click();
  await gapless.click();
  await expect.poll(() => mpdCrossfade(page)).toBe(8);
  // The switch flips before the server has it: wait for the save before reloading.
  await expect.poll(() => snapshot(page, '"playback.gapless_albums":"([a-z]+)"')).toBe("off");

  const kept = async () => {
    await page.reload();
    await expect(choice("Crossfade", "8 s")).toHaveAttribute("aria-pressed", "true");
    await expect(choice("ReplayGain", "Album")).toHaveAttribute("aria-pressed", "true");
    await expect(gapless).toHaveAttribute("aria-checked", "false");
    await expect.poll(() => mpdCrossfade(page)).toBe(8);
  };
  await kept();
  await target.stopMpd();
  await target.startMpd();
  await kept();
  await target.restart();
  await kept();
});
