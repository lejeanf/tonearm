// Needs TONEARM_BIN; the live tests also need E2E_CUEMIX_URL (a cuemix-web 0.10.x).
import { expect, test, type Page } from "@playwright/test";
import { chmodSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { startFakeCuemix } from "./fake-cuemix.mjs";
import { startServer } from "./start-server.mjs";

const live = process.env.E2E_CUEMIX_URL;

let target: Awaited<ReturnType<typeof startServer>>;
test.beforeAll(async () => {
  target = await startServer();
});
test.afterAll(async () => {
  await target?.stop();
});
test.beforeEach(() => {
  test.skip(!target.hasServer, "needs the Tonearm server (TONEARM_BIN)");
});

async function open(page: Page, hash: string) {
  await page.goto(`${target.url}/${hash}`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
}

const summary = async () => (await fetch(`${live}/api/v1/summary`)).json();
const cuemix = async (body: unknown) =>
  (await fetch(`${live}/api/v1/command`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  })).json();

test.describe("without a room", () => {
  test.skip(!!live, "a room is configured for the live tests");

  test("Settings has one volume, and the cuemix-web address is applied on Enter", async ({ page }) => {
    await open(page, "#/settings");
    await expect(page.getByRole("slider", { name: "Volume" })).toBeVisible();
    await expect(page.getByRole("slider", { name: "Monitors" })).toHaveCount(0);
    await page.getByRole("button", { name: "Advanced settings" }).click();
    await page.getByRole("link", { name: /cuemix-web/ }).first().click();
    await expect(page).toHaveURL(/#\/settings\/room-audio$/);
    await expect(page.getByText("Not set up")).toBeVisible();

    const field = page.getByLabel("Address");
    await field.fill("192.0.2.9");
    await field.press("Enter");
    await expect(page.getByRole("alert")).toContainText("http://");
    await expect(field).toHaveValue("");

    await field.fill("http://127.0.0.1:8080");
    await field.press("Enter");
    await expect(page.getByRole("alert")).toContainText("isn't allowed");
    await expect(field).toHaveValue("");

    // A documentation address: nothing answers there.
    await field.fill("http://192.0.2.1:9");
    await field.press("Enter");
    await expect(page.locator(".saved.show")).toBeVisible();
    await expect(page.getByText(/Can't reach it/)).toBeVisible({ timeout: 15_000 });
    await page.goBack();
    await expect(page.getByRole("slider", { name: "Monitors" })).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByText(/The room isn't reachable/)).toBeVisible();
    await expect(page.getByRole("slider", { name: "Volume" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Monitors power" })).toBeDisabled();

    // The boxes sit centred in the column; in each, the meter is right of the dial, then the
    // level and the On/Off button follow underneath, big enough to touch.
    const box = (sel: string) => page.locator(sel).first().evaluate((e) => {
      const r = e.getBoundingClientRect();
      return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, height: r.height };
    });
    const cards = await box(".levels");
    const advanced = await box(".disclose");
    expect(Math.abs(cards.left - advanced.left - (advanced.right - cards.right))).toBeLessThanOrEqual(1);
    const [card, dial, meter, level, button] = await Promise.all(
      [".lvl", ".lvl .dial", ".lvl .mtr", ".lvl .dbv", ".lvl .onoff"].map(box),
    );
    expect(meter.left).toBeGreaterThanOrEqual(dial.right);
    expect(meter.right).toBeLessThanOrEqual(card.right);
    expect(level.top).toBeGreaterThanOrEqual(dial.bottom);
    expect(button.top).toBeGreaterThanOrEqual(level.bottom);
    expect(button.height).toBeGreaterThanOrEqual(44);
    await expect(page.locator(".lvl .mbar")).toHaveCount(4);

    // "Advanced settings" is still open from before.
    await page.getByRole("link", { name: /cuemix-web/ }).first().click();
    await page.getByLabel("Address").fill("");
    await page.getByLabel("Address").press("Enter");
    await page.goBack();
    await expect(page.getByRole("slider", { name: "Volume" })).toBeVisible();
  });
});

test.describe("with a live cuemix-web", () => {
  test.skip(!live, "set E2E_CUEMIX_URL to a running cuemix-web to run these");

  test("knobs and buttons drive the room, and the room drives them", async ({ page }) => {
    await cuemix({ cmd: "set", param: "main_vol", db: -18 });
    await cuemix({ cmd: "power", channel: "main", on: true });
    await open(page, "#/settings");
    const dial = page.getByRole("slider", { name: "Monitors" });
    await expect(dial).toHaveAttribute("aria-valuenow", "-18");
    await expect(dial).not.toHaveAttribute("aria-disabled", "true");

    await dial.focus();
    await dial.press("ArrowDown");
    await expect.poll(async () => (await summary()).main.db).toBe(-19);

    await cuemix({ cmd: "set", param: "main_vol", db: -30 });
    await expect(dial).toHaveAttribute("aria-valuenow", "-30");

    const onoff = page.getByRole("button", { name: "Monitors power" });
    await onoff.click();
    await expect(onoff).toHaveAttribute("aria-pressed", "false");
    // Grey at once, and the value keeps the level the next On returns to (it does not fall
    // with the fade).
    await expect(dial).toHaveClass(/grey/);
    await expect(dial).toHaveAttribute("aria-valuenow", "-30");
    await expect.poll(async () => (await summary()).main.on, { timeout: 10_000 }).toBe(false);
    await expect(dial).toHaveAttribute("aria-valuenow", "-30");
    await dial.focus();
    await dial.press("ArrowUp");
    await expect.poll(async () => (await summary()).main.return_db).not.toBeNull();
    expect((await summary()).main.db).toBe(-100);
    await onoff.click();
    await expect(onoff).toHaveAttribute("aria-pressed", "true");
    await expect.poll(async () => (await summary()).main.on, { timeout: 10_000 }).toBe(true);
    await expect.poll(async () => (await summary()).main.fading, { timeout: 10_000 }).toBeNull();
    await expect(dial).toHaveAttribute("aria-valuenow", /^-\d+$/);
  });

  test("Advanced > cuemix-web shows the address, the status and the version", async ({ page }) => {
    await open(page, "#/settings/room-audio");
    await expect(page.getByLabel("Address")).toHaveValue(live!);
    await expect(page.getByText("Connected", { exact: true })).toBeVisible();
    await expect(page.getByText(/^0\.\d+\.\d+/)).toBeVisible();
  });
});

test.describe("the player's own volume", () => {
  let server: Awaited<ReturnType<typeof startServer>>;
  test.beforeAll(async () => {
    server = await startServer({ env: { TONEARM_CUEMIX_URL: "" } });
  });
  test.afterAll(async () => {
    await server?.stop();
  });
  test.beforeEach(() => {
    test.skip(!server.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
  });

  test("one dial turns it, and On mutes and returns to the same level", async ({ page }) => {
    await page.goto(`${server.url}/#/settings`);
    const dial = page.getByRole("slider", { name: "Volume" });
    await expect(dial).toHaveAttribute("aria-valuetext", "100 %");
    await expect(page.locator(".lvl")).toHaveCount(1);
    await expect(page.locator(".mbar")).toHaveCount(0);

    await dial.press("PageDown");
    await expect(dial).toHaveAttribute("aria-valuenow", "90");
    await page.reload();
    await expect(dial).toHaveAttribute("aria-valuenow", "90");

    const power = page.getByRole("button", { name: "Volume power" });
    await power.click();
    await expect(power).toHaveAttribute("aria-pressed", "false");
    await expect(power).toHaveText("Muted");
    await expect(dial).toHaveAttribute("aria-valuenow", "90");
    await power.click();
    await expect(power).toHaveAttribute("aria-pressed", "true");
    await expect(dial).toHaveAttribute("aria-valuenow", "90");

    await page.goto(`${server.url}/#/settings/playback`);
    const headphones = page.getByRole("switch", { name: /Show headphones/ });
    await expect(headphones).toBeDisabled();
    await expect(headphones).toContainText("Needs cuemix-web");
  });
});

/** An `amixer` with one PCM control (volume and mute switch) whose state is kept in `state`. */
function fakeAmixer() {
  const dir = mkdtempSync(path.join(os.tmpdir(), "tonearm-e2e-amixer-"));
  const script = `#!/bin/sh
state="${dir}/state"
[ -f "$state" ] || echo "60 on" > "$state"
read vol sw < "$state"
case "$3" in
  scontents) printf "Simple mixer control 'PCM',0\\n  Capabilities: pvolume pswitch\\n" ;;
  sget) echo "  Front Left: Playback 60 [$vol%] [-8.00dB] [$sw]" ;;
  sset) case "$5" in
    mute) sw=off ;;
    unmute) sw=on ;;
    *%) vol=$(echo "$5" | tr -d %) ;;
  esac
  echo "$vol $sw" > "$state" ;;
esac
`;
  writeFileSync(path.join(dir, "amixer"), script);
  chmodSync(path.join(dir, "amixer"), 0o755);
  return { dir, card: () => readFileSync(path.join(dir, "state"), "utf8").trim() };
}

test.describe("a second sound card", () => {
  let server: Awaited<ReturnType<typeof startServer>>;
  const amixer = fakeAmixer();
  test.beforeAll(async () => {
    const status = { job: null, bundled_mpd: true, output: { kind: "alsa", device: "hw:0,0", headphones: "hw:1,0" }, devices: [] };
    server = await startServer({
      env: { TONEARM_CUEMIX_URL: "", PATH: `${amixer.dir}:${process.env.PATH}` },
      files: { "host-status.json": JSON.stringify(status) },
    });
  });
  test.afterAll(async () => {
    await server?.stop();
  });
  test.beforeEach(() => {
    test.skip(!server.hasPlayer, "needs the fake MPD (TONEARM_FAKE_MPD)");
  });

  test("a Headphones dial turns the card itself, and the switch hides it", async ({ page }) => {
    await page.goto(`${server.url}/#/settings`);
    const dial = page.getByRole("slider", { name: "Headphones" });
    await expect(page.locator(".lvl")).toHaveCount(2);
    await expect(dial).toHaveAttribute("aria-valuenow", "60");

    await dial.press("PageDown");
    await expect(dial).toHaveAttribute("aria-valuenow", "50");
    await expect.poll(amixer.card).toBe("50 on");
    // The player's own volume is a different dial.
    await expect(page.getByRole("slider", { name: "Volume" })).toHaveAttribute("aria-valuenow", "100");

    const power = page.getByRole("button", { name: "Headphones power" });
    await power.click();
    await expect(power).toHaveAttribute("aria-pressed", "false");
    await expect.poll(amixer.card).toBe("50 off");
    await power.click();
    await expect.poll(amixer.card).toBe("50 on");

    await page.goto(`${server.url}/#/settings/playback`);
    const shown = page.getByRole("switch", { name: /Show headphones/ });
    await expect(shown).toBeEnabled();
    await shown.click();
    await page.goto(`${server.url}/#/settings`);
    await expect(page.locator(".lvl")).toHaveCount(1);
  });
});

test.describe("with a fake room", () => {
  let fake: Awaited<ReturnType<typeof startFakeCuemix>>;
  let server: Awaited<ReturnType<typeof startServer>>;
  test.beforeAll(async () => {
    fake = await startFakeCuemix();
    fake.room.meters = "still";
    server = await startServer({ env: { TONEARM_CUEMIX_URL: fake.url } });
  });
  test.afterAll(async () => {
    await server?.stop();
    await fake?.stop();
  });

  /** How much of the channel's left bar is filled, 0..1. */
  const fill = (page: Page, name: string) =>
    page.getByRole("slider", { name }).locator("xpath=ancestor::div[contains(@class,'lvl')]").evaluate((box) => {
      return Number((box.querySelector(".mbar") as HTMLElement).style.getPropertyValue("--l") || 0);
    });

  test("meters follow the signal, and an off channel turns grey", async ({ page }) => {
    await page.goto(`${server.url}/#/settings`);
    const monitors = page.getByRole("button", { name: "Monitors power" });
    await expect(monitors).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByRole("slider", { name: "Volume" })).toHaveCount(0);
    await expect.poll(() => fill(page, "Monitors")).toBeGreaterThan(0.5);

    const bars = page.locator(".lvl").first().locator(".mbar").first();
    await expect(bars).toHaveCSS("filter", "none");
    const arc = page.getByRole("slider", { name: "Monitors" }).locator(".arc");
    const colour = () => arc.evaluate((e) => getComputedStyle(e).stroke);
    const accent = await colour();
    await monitors.click();
    await expect(monitors).toHaveAttribute("aria-pressed", "false");
    await expect.poll(colour).not.toBe(accent);
    await expect(page.getByRole("slider", { name: "Monitors" })).toHaveAttribute("aria-valuenow", "-33");
    await expect(bars).toHaveCSS("filter", "grayscale(1)");
    expect(await fill(page, "Monitors")).toBeGreaterThan(0.5);

    fake.room.meters = "silent";
    await expect.poll(() => fill(page, "Monitors")).toBeLessThan(0.05);
    await expect.poll(() => fill(page, "Headphones")).toBeLessThan(0.05);
  });

  test("Show headphones takes the second box away, and brings it back", async ({ page }) => {
    await page.goto(`${server.url}/#/settings/playback`);
    const toggle = page.getByRole("switch", { name: "Show headphones" });
    await expect(toggle).toHaveAttribute("aria-checked", "true");
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-checked", "false");
    await page.goto(`${server.url}/#/settings`);
    await expect(page.getByRole("slider", { name: "Monitors" })).toBeVisible();
    await expect(page.getByRole("slider", { name: "Headphones" })).toHaveCount(0);
    await page.goto(`${server.url}/#/settings/room-audio`);
    await expect(page.getByLabel("Address")).toBeVisible();
    await expect(page.getByText("When headphones turn off")).toHaveCount(0);
    await page.goto(`${server.url}/#/settings/playback`);
    await toggle.click();
    await page.goto(`${server.url}/#/settings`);
    await expect(page.getByRole("slider", { name: "Headphones" })).toBeVisible();
  });

  test("the meter stream stops while the card is scrolled out of view", async ({ page }) => {
    fake.room.meters = "music";
    let readings = 0;
    page.on("websocket", (ws) =>
      ws.on("framereceived", (f) => String(f.payload).includes('"room_meters"') && readings++),
    );
    const inASecond = async () => {
      const before = readings;
      await page.waitForTimeout(1000);
      return readings - before;
    };
    await page.setViewportSize({ width: 390, height: 240 });
    await page.goto(`${server.url}/#/settings`);
    const meter = page.locator(".mtr").first();
    await expect.poll(inASecond).toBeGreaterThan(5);
    const scrollTo = (top: number) =>
      meter.evaluate((e, top) => {
        let box: Element | null = e;
        while (box && !(box.scrollHeight > box.clientHeight && /auto|scroll/.test(getComputedStyle(box).overflowY)))
          box = box.parentElement;
        (box ?? document.scrollingElement!).scrollTop = top;
      }, top);

    await scrollTo(100_000);
    await expect(meter).not.toBeInViewport();
    await expect.poll(inASecond).toBe(0);

    await scrollTo(0);
    await expect(meter).toBeInViewport();
    await expect.poll(inASecond).toBeGreaterThan(5);
    fake.room.meters = "still";
  });
});
