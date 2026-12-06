/**
 * The room card (Monitors and Headphones) and its address page.
 *
 * - Without a cuemix-web server (always runs): the card invites to connect, the address field
 *   applies on Enter with the "Saved" check, and an address nobody answers on is reported.
 * - Live (runs only with E2E_CUEMIX_URL=http://host:port of a cuemix-web 0.10.x, e.g. in its
 *   demo mode): knobs and buttons drive the real server, and changes made there show here.
 *
 * Needs the Tonearm binary (TONEARM_BIN), as the connection tests do.
 */
import { expect, test, type Page } from "@playwright/test";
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

  test("Settings offers to connect, and the address is applied on Enter", async ({ page }) => {
    await open(page, "#/settings");
    await expect(page.getByRole("slider", { name: "Monitors" })).toHaveCount(0);
    await page.getByRole("link", { name: /Connect cuemix-web/ }).click();
    await expect(page).toHaveURL(/#\/settings\/room-audio$/);
    await expect(page.getByText("Not set up")).toBeVisible();

    const field = page.getByLabel("Address");
    // Invalid: shown inline, the field goes back to its old value.
    await field.fill("192.0.2.9");
    await field.press("Enter");
    await expect(page.getByRole("alert")).toContainText("http://");
    await expect(field).toHaveValue("");

    // This machine itself is not a place to connect to.
    await field.fill("http://127.0.0.1:8080");
    await field.press("Enter");
    await expect(page.getByRole("alert")).toContainText("isn't allowed");
    await expect(field).toHaveValue("");

    // Valid but nobody answers: saved, and the status says why it is not connected.
    // A documentation address: nothing answers there.
    await field.fill("http://192.0.2.1:9");
    await field.press("Enter");
    await expect(page.locator(".saved.show")).toBeVisible();
    await expect(page.getByText(/Can't reach it/)).toBeVisible({ timeout: 15_000 });
    // The card is now there but disabled, with a status line.
    await page.goBack();
    await expect(page.getByRole("slider", { name: "Monitors" })).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByText(/The room isn't reachable/)).toBeVisible();
    await expect(page.getByRole("button", { name: "Monitors power" })).toBeDisabled();

    // Cleared again: back to the invitation.
    await page.getByRole("button", { name: "Advanced settings" }).click();
    await page.getByRole("link", { name: /cuemix-web/ }).first().click();
    await page.getByLabel("Address").fill("");
    await page.getByLabel("Address").press("Enter");
    await page.goBack();
    await expect(page.getByRole("link", { name: /Connect cuemix-web/ })).toBeVisible();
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

    // A key press on the dial lowers the real level.
    await dial.focus();
    await dial.press("ArrowDown");
    await expect.poll(async () => (await summary()).main.db).toBe(-19);

    // A change made on the other side moves the dial.
    await cuemix({ cmd: "set", param: "main_vol", db: -30 });
    await expect(dial).toHaveAttribute("aria-valuenow", "-30");

    // Off fades out, On fades back to the level it had.
    const onoff = page.getByRole("button", { name: "Monitors power" });
    await onoff.click();
    await expect(onoff).toHaveAttribute("aria-pressed", "false");
    await expect.poll(async () => (await summary()).main.on, { timeout: 10_000 }).toBe(false);
    // An off channel's dial sets the return level, not the live one.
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
