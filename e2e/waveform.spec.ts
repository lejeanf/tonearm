import { expect, test } from "@playwright/test";
import { startServer } from "./start-server.mjs";

// The first track of the fake MPD's demo library: 200 s as far as MPD says.
const TRACK = "The Example Band/First Light/01 Opening.flac";

/** A WAV (the decoder goes by content, not by name): quiet, then loud. */
function wav(seconds = 4, rate = 8000) {
  const n = seconds * rate;
  const b = Buffer.alloc(44 + n * 2);
  b.write("RIFF", 0);
  b.writeUInt32LE(36 + n * 2, 4);
  b.write("WAVEfmt ", 8);
  b.writeUInt32LE(16, 16);
  b.writeUInt16LE(1, 20);
  b.writeUInt16LE(1, 22);
  b.writeUInt32LE(rate, 24);
  b.writeUInt32LE(rate * 2, 28);
  b.writeUInt16LE(2, 32);
  b.writeUInt16LE(16, 34);
  b.write("data", 36);
  b.writeUInt32LE(n * 2, 40);
  for (let i = 0; i < n; i++) b.writeInt16LE(i < n / 2 ? 500 : 20000, 44 + i * 2);
  return b;
}

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer({ library: "demo", audio: { [TRACK]: wav() } });
});
test.afterAll(async () => {
  await target?.stop();
});

test("the waveform seeks by tap, drag and arrow keys", async ({ page }) => {
  test.skip(!target.hasPlayer, "needs the Tonearm server and the fake MPD");
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${target.url}/`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  await page.locator(".np-open").click();
  const dialog = page.getByRole("dialog", { name: "Player" });
  const seek = dialog.getByRole("slider", { name: "Seek" });
  // Preloaded and stopped: start it, then hold still so the positions are exact.
  await dialog.getByRole("button", { name: "Play", exact: true }).click();
  await dialog.getByRole("button", { name: "Pause", exact: true }).click();
  await expect(seek).toHaveClass(/\bwf\b/, { timeout: 30_000 });
  await expect(seek.locator("path").first()).toHaveAttribute("d", /^M/);

  let box = (await seek.boundingBox())!;
  const at = (f: number) => ({ x: box.x + box.width * f, y: box.y + box.height / 2 });
  const value = async () => Number(await seek.getAttribute("aria-valuenow"));
  const near = async (secs: number) => {
    await expect.poll(async () => Math.abs((await value()) - secs)).toBeLessThanOrEqual(2);
  };

  await page.mouse.click(at(0.75).x, at(0.75).y);
  await near(150);
  // A fresh page asks the server, so the seek really was sent.
  await page.reload();
  await near(150);

  await expect(seek).toHaveClass(/wf/);
  // The sheet slides in: measure once it stands still.
  await seek.hover();
  box = (await seek.boundingBox())!;
  await page.mouse.move(at(0.75).x, at(0.75).y);
  await page.mouse.down();
  await page.mouse.move(at(0.25).x, at(0.25).y, { steps: 4 });
  await expect(dialog.locator(".seek-tip")).toHaveText(/^0:(49|50|51)$/);
  await page.mouse.up();
  await expect(dialog.locator(".seek-tip")).toHaveCount(0);
  await near(50);

  await seek.focus();
  await page.keyboard.press("ArrowRight");
  await near(55);
});
