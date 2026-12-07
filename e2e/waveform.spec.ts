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
  const bars = seek.locator("svg.wv").first();
  await expect(bars.locator("path")).toHaveAttribute("d", /^M/);
  await expect(bars).toBeHidden();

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
  await expect(bars).toBeVisible();
  await page.mouse.up();
  await expect(dialog.locator(".seek-tip")).toHaveCount(0);
  await near(50);

  await seek.focus();
  await page.keyboard.press("ArrowRight");
  await near(55);
  await expect(bars).toBeHidden();

  // The album under the controls, the playing track marked.
  await dialog.getByRole("button", { name: "Show album" }).click();
  const rows = dialog.locator(".p-alb .row");
  await expect(rows).toHaveCount(5);
  await expect(rows.nth(0)).toHaveAttribute("aria-current", "true");
  await expect(rows.nth(0)).toBeInViewport();
  await rows.nth(1).click();
  await expect(rows.nth(1)).toHaveAttribute("aria-current", "true");
  await expect(dialog.locator(".p-title")).toHaveText("Harbour");
  await rows.nth(0).click();
  await expect(dialog.locator(".p-title")).toHaveText("Opening");
  await dialog.getByRole("button", { name: "Pause", exact: true }).click();

  // The now-playing bar scrubs too, and shows the waveform only meanwhile.
  await dialog.getByRole("button", { name: "Close player" }).click();
  const bar = page.getByRole("region", { name: "Now playing" });
  const mini = bar.getByRole("slider", { name: "Seek" });
  const miniBars = mini.locator("svg.wv").first();
  await expect(mini).toHaveClass(/wf/);
  await expect(miniBars).toBeHidden();
  const m = (await mini.boundingBox())!;
  expect(m.height).toBeGreaterThanOrEqual(24);
  await page.mouse.move(m.x + m.width * 0.25, m.y + m.height / 2);
  await page.mouse.down();
  await page.mouse.move(m.x + m.width * 0.6, m.y + m.height / 2, { steps: 4 });
  await expect(miniBars).toBeVisible();
  await expect(bar.locator(".seek-tip")).toHaveText(/^(1:59|2:00|2:01)$/);
  await page.mouse.up();
  await expect(miniBars).toBeHidden();
  await expect.poll(async () => Math.abs(Number(await mini.getAttribute("aria-valuenow")) - 120)).toBeLessThanOrEqual(2);
  await expect(page).not.toHaveURL(/#\/player/);
  await bar.locator(".np-open").click();
  await expect(dialog).toBeVisible();

  // Holding a finger on a top button names it, and letting go does not press it.
  const queue = dialog.getByRole("link", { name: "Queue" });
  await queue.dispatchEvent("pointerdown", { pointerType: "touch", bubbles: true });
  await expect(queue).toHaveAttribute("data-held", "");
  await queue.dispatchEvent("pointerup", { pointerType: "touch", bubbles: true });
  await queue.dispatchEvent("click", { bubbles: true, cancelable: true });
  await expect(page).toHaveURL(/#\/player/);
});
