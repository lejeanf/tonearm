import { expect, test, type Locator, type Page } from "@playwright/test";
import { gotoReady, useServer } from "./helpers";
import { startFakeCuemix } from "./fake-cuemix.mjs";
import { startFakeMixer } from "./fake-mixer.mjs";

const live = process.env.E2E_CUEMIX_URL;

const target = useServer({}, { needs: "server" });

async function open(page: Page, hash: string) {
  await gotoReady(page, `${target.url}/${hash}`);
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

    await field.fill("http://192.0.2.1:9");
    await field.press("Enter");
    await expect(page.locator(".saved.show")).toBeVisible();
    await expect(page.getByText(/Can't reach it/)).toBeVisible({ timeout: 15_000 });
    await page.goBack();
    await expect(page.getByRole("slider", { name: "Monitors" })).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByText(/The room isn't reachable/)).toBeVisible();
    await expect(page.getByRole("slider", { name: "Volume" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Monitors power" })).toBeDisabled();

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
  const server = useServer({ env: { TONEARM_CUEMIX_URL: "" } }, { needs: "player" });

  test("a quick turn of the player's volume always sends its last value", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto(`${server.url}/#/settings`);
    const dial = page.getByRole("slider", { name: "Volume" });
    await expect(dial).toHaveAttribute("aria-valuenow", "100");
    await dial.evaluate((e) => {
      for (let i = 0; i < 8; i++) e.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    });
    await page.waitForTimeout(1500);
    await page.reload();
    await expect(dial).toHaveAttribute("aria-valuenow", "92");
    expect(errors).toEqual([]);
    await dial.press("End");
    await expect(dial).toHaveAttribute("aria-valuenow", "100");
    await page.waitForTimeout(500);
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

test.describe("a second sound card", () => {
  let mixer: Awaited<ReturnType<typeof startFakeMixer>>;
  const server = useServer(
    async () => {
      mixer = await startFakeMixer();
      const status = { job: null, bundled_mpd: true, output: { kind: "alsa", device: "hw:0,0", headphones: "hw:1,0" }, devices: [] };
      return {
        env: { TONEARM_CUEMIX_URL: "", TONEARM_MIXER_SOCKET: mixer.socket },
        files: { "host-status.json": JSON.stringify(status) },
      };
    },
    { needs: "player" },
  );
  test.afterAll(async () => {
    await mixer?.stop();
  });

  test("a Headphones dial turns the card itself, and the switch hides it", async ({ page }) => {
    await page.goto(`${server.url}/#/settings`);
    const dial = page.getByRole("slider", { name: "Headphones" });
    await expect(page.locator(".lvl")).toHaveCount(2);
    await expect(dial).toHaveAttribute("aria-valuenow", "60");

    await dial.press("PageDown");
    await expect(dial).toHaveAttribute("aria-valuenow", "50");
    await expect.poll(mixer.card).toBe("50 on");
    await expect(page.getByRole("slider", { name: "Volume" })).toHaveAttribute("aria-valuenow", "100");

    const power = page.getByRole("button", { name: "Headphones power" });
    await power.click();
    await expect(power).toHaveAttribute("aria-pressed", "false");
    await expect.poll(mixer.card).toBe("50 off");
    await power.click();
    await expect.poll(mixer.card).toBe("50 on");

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
  const server = useServer(async () => {
    fake = await startFakeCuemix();
    fake.room.meters = "still";
    return { env: { TONEARM_CUEMIX_URL: fake.url } };
  });
  test.afterAll(async () => {
    await fake?.stop();
  });

  const fill = (page: Page, name: string) =>
    page.getByRole("slider", { name }).locator("xpath=ancestor::div[contains(@class,'lvl')]").evaluate((box) => {
      return Number((box.querySelector(".mbar") as HTMLElement).style.getPropertyValue("--l") || 0);
    });

  test("the switch is read again when the room is opened, focused and every half minute", async ({ page }) => {
    const asked = () => fake.refreshes.length;
    await page.clock.install();
    let before = asked();
    await page.goto(`${server.url}/#/settings`);
    await expect.poll(asked).toBeGreaterThan(before);

    await page.waitForTimeout(2500);
    before = asked();
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await expect.poll(asked).toBeGreaterThan(before);

    await page.waitForTimeout(2500);
    before = asked();
    await page.clock.fastForward(31_000);
    await expect.poll(asked).toBeGreaterThan(before);
  });

  const watchDial = (page: Page, name: string) =>
    page.getByRole("slider", { name }).evaluate((dial) => {
      const seen = [Number(dial.getAttribute("aria-valuenow"))];
      (window as unknown as { dialSeen: number[] }).dialSeen = seen;
      new MutationObserver(() => seen.push(Number(dial.getAttribute("aria-valuenow")))).observe(dial, {
        attributeFilter: ["aria-valuenow"],
      });
    });
  const dialSeen = (page: Page) => page.evaluate(() => (window as unknown as { dialSeen: number[] }).dialSeen);

  const pressDown = (page: Page, name: string, times: number) =>
    page.getByRole("slider", { name }).evaluate((dial, times) => {
      for (let i = 0; i < times; i++) dial.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    }, times);

  test("a quick turn always sends its last value", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    fake.command({ cmd: "set", param: "main_vol", db: -33 });
    await page.goto(`${server.url}/#/settings`);
    await expect(page.getByRole("slider", { name: "Monitors" })).toHaveAttribute("aria-valuenow", "-33");
    await pressDown(page, "Monitors", 8);
    await expect.poll(() => fake.room.main.db).toBe(-41);
    expect(errors).toEqual([]);
  });

  test("a slow room never pulls the dial back to an older value", async ({ page }) => {
    fake.command({ cmd: "set", param: "main_vol", db: -33 });
    await page.goto(`${server.url}/#/settings`);
    const dial = page.getByRole("slider", { name: "Monitors" });
    await expect(dial).toHaveAttribute("aria-valuenow", "-33");
    await watchDial(page, "Monitors");
    fake.delay = 1500;
    try {
      await pressDown(page, "Monitors", 1);
      await page.waitForTimeout(100);
      await pressDown(page, "Monitors", 3);
      await expect.poll(() => fake.room.main.db, { timeout: 10_000 }).toBe(-37);
      await page.waitForTimeout(1500);
    } finally {
      fake.delay = 0;
    }
    const seen = await dialSeen(page);
    expect(seen).toEqual([...seen].sort((a, b) => b - a));
    expect(seen.at(-1)).toBe(-37);
  });

  test("a finger resting on the dial keeps it, and the room takes over after", async ({ page }) => {
    fake.command({ cmd: "set", param: "main_vol", db: -33 });
    await page.goto(`${server.url}/#/settings`);
    const dial = page.getByRole("slider", { name: "Monitors" });
    await expect(dial).toHaveAttribute("aria-valuenow", "-33");
    const box = (await dial.boundingBox())!;
    const x = box.x + box.width / 2;
    const y = box.y + box.height / 2;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x, y + 20, { steps: 5 });
    await page.waitForTimeout(200);
    const held = (await dial.getAttribute("aria-valuenow"))!;
    expect(Number(held)).toBeLessThan(-33);
    await page.waitForTimeout(1200);
    fake.command({ cmd: "set", param: "main_vol", db: -60 });
    await page.waitForTimeout(500);
    await expect(dial).toHaveAttribute("aria-valuenow", held);
    await page.mouse.up();
    await expect(dial).toHaveAttribute("aria-valuenow", "-60");
  });

  test("lifting the finger, hiding the page and leaving it all send the last value at once", async ({ page }) => {
    fake.command({ cmd: "set", param: "main_vol", db: -33 });
    await page.clock.install();
    await page.goto(`${server.url}/#/settings`);
    const dial = page.getByRole("slider", { name: "Monitors" });
    await expect(dial).toHaveAttribute("aria-valuenow", "-33");
    await page.clock.pauseAt(Date.now() + 60_000);

    const box = (await dial.boundingBox())!;
    const x = box.x + box.width / 2;
    const y = box.y + box.height / 2;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x, y + 10);
    await page.mouse.move(x, y + 20);
    await page.mouse.up();
    const lifted = Number(await dial.getAttribute("aria-valuenow"));
    await expect.poll(() => fake.room.main.db).toBe(lifted);

    await page.clock.runFor(1000);
    await pressDown(page, "Monitors", 2);
    await page.evaluate(() => {
      Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
      document.dispatchEvent(new Event("visibilitychange", { bubbles: true }));
    });
    await expect.poll(() => fake.room.main.db).toBe(lifted - 2);
    await page.evaluate(() => {
      delete (document as unknown as { hidden?: boolean }).hidden;
      document.dispatchEvent(new Event("visibilitychange", { bubbles: true }));
    });

    await page.clock.runFor(1000);
    await pressDown(page, "Monitors", 2);
    await page.evaluate(() => (location.hash = "#/settings/playback"));
    await expect.poll(() => fake.room.main.db).toBe(lifted - 4);
  });

  test("a refused level says why and returns the dial to the real value", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    fake.command({ cmd: "set", param: "main_vol", db: -33 });
    await page.goto(`${server.url}/#/settings`);
    const dial = page.getByRole("slider", { name: "Monitors" });
    await expect(dial).toHaveAttribute("aria-valuenow", "-33");
    fake.refusal = "the interface is busy";
    try {
      await pressDown(page, "Monitors", 4);
      await expect(page.getByText("The room said: the interface is busy")).toBeVisible();
      await expect(dial).toHaveAttribute("aria-valuenow", "-33");
    } finally {
      fake.refusal = null;
    }
    expect(errors).toEqual([]);
  });

  test("a level that is never answered gives the dial back and says so", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.routeWebSocket(/\/ws/, (ws) => {
      const server = ws.connectToServer();
      ws.onMessage((m) => {
        if (!String(m).includes('"room_set"')) server.send(m);
      });
    });
    fake.command({ cmd: "set", param: "main_vol", db: -33 });
    await page.clock.install();
    await page.goto(`${server.url}/#/settings`);
    const dial = page.getByRole("slider", { name: "Monitors" });
    await expect(dial).toHaveAttribute("aria-valuenow", "-33");
    await pressDown(page, "Monitors", 3);
    await page.clock.runFor(5000);
    await expect(dial).toHaveAttribute("aria-valuenow", "-36");
    await page.clock.runFor(7000);
    await expect(page.getByText("The server did not answer")).toBeVisible();
    await expect(dial).toHaveAttribute("aria-valuenow", "-33");
    expect(errors).toEqual([]);
  });

  test("a fade sweeps the dial live, and it turns grey only once off", async ({ page }) => {
    fake.command({ cmd: "set", param: "main_vol", db: -33 });
    await page.goto(`${server.url}/#/settings`);
    const dial = page.getByRole("slider", { name: "Monitors" });
    const box = page.locator(".lvl").first();
    const power = page.getByRole("button", { name: "Monitors power" });
    const colour = (of: Locator, property: "stroke" | "color") => of.evaluate((e, p) => getComputedStyle(e)[p], property);
    const arc = dial.locator(".arc");
    const number = box.locator(".dbv");
    const returns = box.locator(".ret");
    await expect(dial).toHaveAttribute("aria-valuenow", "-33");
    const lit = await colour(arc, "stroke");
    const bright = await colour(number, "color");
    const accent = await colour(power, "color");

    fake.room.main.return_db = -33;
    fake.fade("main", -60, "out");
    await expect(dial).toHaveAttribute("aria-valuenow", "-60");
    await expect(number).toContainText("60");
    await expect(returns).toHaveText("");
    await expect(power).toHaveAttribute("aria-pressed", "false");
    await expect.poll(() => colour(power, "color")).not.toBe(accent);
    expect(await colour(arc, "stroke")).toBe(lit);
    expect(await colour(number, "color")).toBe(bright);
    fake.fade("main", -90, "out");
    await expect(dial).toHaveAttribute("aria-valuenow", "-90");

    fake.fade("main", -100, null);
    await expect(dial).toHaveAttribute("aria-valuenow", "-33");
    await expect.poll(() => colour(arc, "stroke")).not.toBe(lit);
    await expect.poll(() => colour(number, "color")).not.toBe(bright);
    await expect(number).toHaveText("Off");
    await expect(returns).toHaveText("returns to −33 dB");
    await pressDown(page, "Monitors", 2);
    await expect(number).toHaveText("Off");
    await expect(returns).toHaveText("returns to −35 dB");
    await expect.poll(() => fake.room.main.return_db).toBe(-35);

    fake.room.main.return_db = null;
    fake.fade("main", -80, "in");
    await expect(dial).toHaveAttribute("aria-valuenow", "-80");
    await expect.poll(() => colour(arc, "stroke")).toBe(lit);
    await expect(power).toHaveAttribute("aria-pressed", "true");

    fake.fade("main", -60, "out");
    await expect(dial).toHaveAttribute("aria-valuenow", "-60");
    await pressDown(page, "Monitors", 1);
    await expect.poll(() => fake.room.main.db).toBe(-61);
    fake.command({ cmd: "set", param: "main_vol", db: -33 });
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

test.describe("a setting this device may not change", () => {
  let fake: Awaited<ReturnType<typeof startFakeCuemix>>;
  const server = useServer(async () => {
    fake = await startFakeCuemix();
    return { env: { TONEARM_CUEMIX_URL: fake.url, TONEARM_ADMIN_TOKEN: "true" } };
  });
  test.afterAll(async () => {
    await fake?.stop();
  });

  test("a refused switch says why, goes back and raises no error", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto(`${server.url}/#/settings/playback`);
    const toggle = page.getByRole("switch", { name: "Show headphones" });
    await expect(toggle).toHaveAttribute("aria-checked", "true");
    await toggle.click();
    await expect(page.getByText(/pair/i).first()).toBeVisible();
    await expect(toggle).toHaveAttribute("aria-checked", "true");
    expect(errors).toEqual([]);
  });
});
