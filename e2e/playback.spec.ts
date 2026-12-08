import { expect, test, type Page } from "@playwright/test";
import { startServer } from "./start-server.mjs";

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({ library: "demo" });
});
test.afterAll(async () => {
  await target?.stop();
});

/** The crossfade MPD reports, read from a fresh snapshot. */
function mpdCrossfade(page: Page): Promise<number> {
  return page.evaluate(
    () =>
      new Promise<number>((resolve) => {
        const ws = new WebSocket(`${location.origin.replace(/^http/, "ws")}/ws`);
        ws.onmessage = (e) => {
          const m = /"crossfade_s":(\d+)/.exec(String(e.data));
          if (m) {
            ws.close();
            resolve(Number(m[1]));
          }
        };
      }),
  );
}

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
