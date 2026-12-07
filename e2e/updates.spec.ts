/**
 * Settings > Updates against a fake GitHub (fake-github.mjs): the collapsed settings are saved
 * on the server, "Check now" fills the card and the list, the Betas chip shows or hides
 * pre-releases, and Install asks for a second tap, then shows its progress until the signature check refuses the
 * (unsigned) release. The installer helper is faked by its status file (set up, keeping 0.0.1
 * for a rollback); installing for real needs the root helper and a signed release, which the
 * Rust tests cover (crates/tonearm/tests/update.rs).
 *
 * Needs the Tonearm binary (TONEARM_BIN). With TONEARM_WSL the fake GitHub runs inside the
 * same distro as the server, so the server can reach it.
 */
import { spawn, type ChildProcess } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test, type Page } from "@playwright/test";
import { startFakeGitHub } from "./fake-github.mjs";
import { startServer } from "./start-server.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));

let target: Awaited<ReturnType<typeof startServer>>;
let stopFake: () => Promise<void> = async () => {};

/** The fake GitHub where the server can reach it: here, or inside the WSL distro. */
async function fakeGitHub(): Promise<string> {
  const wsl = process.env.TONEARM_WSL;
  if (!wsl) {
    const fake = await startFakeGitHub();
    stopFake = fake.stop;
    return fake.url;
  }
  const script = path.join(here, "fake-github.mjs").replace(/^([A-Za-z]):/, (_, d: string) => `/mnt/${d.toLowerCase()}`).replace(/\\/g, "/");
  const child: ChildProcess = spawn("wsl", ["-d", wsl, "--", "node", script, "0"], { stdio: ["ignore", "pipe", "inherit"] });
  stopFake = async () => {
    child.kill();
    await new Promise((r) => spawn("wsl", ["-d", wsl, "--", "pkill", "-f", "fake-github.mjs"]).on("exit", r));
  };
  const port = await new Promise<number>((resolve, reject) => {
    child.stdout!.on("data", (d: Buffer) => {
      const m = d.toString().match(/listening (\d+)/);
      if (m) resolve(Number(m[1]));
    });
    child.on("exit", () => reject(new Error("the fake GitHub did not start")));
  });
  return `http://127.0.0.1:${port}`;
}

test.beforeAll(async () => {
  if (!process.env.TONEARM_BIN) return;
  const gh = await fakeGitHub();
  target = await startServer({
    env: { TONEARM_UPDATE_API_URL: `${gh}/repos/lejeanf/tonearm/releases` },
    // What the installer helper writes when it is set up: it keeps 0.0.1 for a rollback.
    files: { "update-status.json": JSON.stringify({ helper: 1, previous: "0.0.1", at: 0 }) },
  });
});
test.afterAll(async () => {
  await target?.stop();
  await stopFake();
});
test.beforeEach(() => {
  test.skip(!target?.hasServer, "needs the Tonearm server (TONEARM_BIN)");
});

async function open(page: Page) {
  await page.goto(`${target.url}/#/settings/updates`);
  await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
  await expect(page.locator("#conn-state, .vers")).not.toHaveCount(0);
}

const versions = (page: Page) => page.locator("li.ver .vn");
const settingsRow = (page: Page) => page.getByRole("button", { name: /Update settings/ });

test("the schedule is collapsed, and saved on the server", async ({ page }) => {
  await open(page);
  await expect(page.getByRole("switch")).toHaveCount(0);
  await expect(settingsRow(page)).toContainText("Daily · manual install");
  await settingsRow(page).click();
  const check = page.getByRole("switch", { name: /Check for updates automatically/ });
  const auto = page.getByRole("switch", { name: /Install updates automatically/ });
  await expect(check).toHaveAttribute("aria-checked", "true");
  await expect(auto).toHaveAttribute("aria-checked", "false");
  await page.getByRole("button", { name: "Weekly", exact: true }).click();
  await auto.click();
  await expect(auto).toHaveAttribute("aria-checked", "true");
  // Another page load (another device) sees the same.
  await page.reload();
  await open(page);
  await expect(settingsRow(page)).toContainText("Weekly · auto install");
  await settingsRow(page).click();
  await expect(page.getByRole("switch", { name: /Install updates automatically/ })).toHaveAttribute("aria-checked", "true");
  await expect(page.getByRole("button", { name: "Weekly", exact: true })).toHaveAttribute("aria-pressed", "true");
  // Without scheduled checks, automatic installs cannot be switched on.
  await page.getByRole("switch", { name: /Install updates automatically/ }).click();
  await page.getByRole("switch", { name: /Check for updates automatically/ }).click();
  await expect(page.getByRole("button", { name: "Weekly", exact: true })).toHaveCount(0);
  await expect(settingsRow(page)).toContainText("Checks off");
  await expect(page.getByRole("switch", { name: /Install updates automatically/ })).toBeDisabled();
  await page.getByRole("switch", { name: /Check for updates automatically/ }).click();
  await expect(page.getByRole("switch", { name: /Check for updates automatically/ })).toHaveAttribute("aria-checked", "true");
});

test("check now lists the releases, and the chip shows pre-releases", async ({ page }) => {
  await open(page);
  await expect(page.getByText("Not checked yet")).toBeVisible();
  await page.getByRole("button", { name: "Check now" }).click();
  await expect(versions(page)).toHaveText(["9.0.0", "0.0.1"]);
  const card = page.getByRole("region", { name: "Installed version" });
  await expect(card.getByRole("heading")).toHaveText(/Tonearm \d|Development build/);
  await expect(card.getByRole("status")).toHaveText("9.0.0 available · checked just now");
  const newest = page.locator("li.ver", { hasText: "9.0.0" });
  await expect(newest.locator(".tag")).toHaveText("Latest");
  await expect(newest.getByRole("button", { name: "Install 9.0.0" })).toBeVisible();
  // Release notes open under the version.
  await expect(page.getByText("The newest stable release")).toBeHidden();
  await newest.locator("summary").click();
  await expect(page.getByText("The newest stable release")).toBeVisible();
  // Pre-releases only on request.
  const betas = page.getByRole("button", { name: "Betas" });
  await betas.click();
  await expect(betas).toHaveAttribute("aria-pressed", "true");
  await expect(versions(page)).toHaveText(["9.1.0-rc.1", "9.0.0", "0.0.1"]);
  await expect(page.locator("li.ver", { hasText: "9.1.0-rc.1" }).locator(".tag.beta")).toHaveText("Beta");
  await betas.click();
  await expect(versions(page)).toHaveText(["9.0.0", "0.0.1"]);
  // The version the helper keeps is the rollback target.
  const kept = page.locator("li.ver", { hasText: "0.0.1" });
  // The first tap only arms the button and says what the second one does; nothing starts.
  await expect(page.getByText(/Restarts Tonearm/)).toHaveCount(0);
  await kept.getByRole("button", { name: "Roll back to 0.0.1" }).click();
  await expect(kept.getByRole("button", { name: "Tap again to roll back to 0.0.1" })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(kept.getByText(/Restarts Tonearm/)).toBeVisible();
  await expect(page.getByText(/installer helper is not set up/)).toHaveCount(0);
});

test("install asks for a second tap, then shows its progress and why it stopped", async ({ page }) => {
  await open(page);
  // The list from the previous test is cached on the server.
  await expect(versions(page)).toHaveText(["9.0.0", "0.0.1"]);
  await page.getByRole("button", { name: "Install 9.0.0" }).click();
  // Arming another version disarms this one.
  await page.getByRole("button", { name: "Roll back to 0.0.1" }).click();
  await expect(page.getByRole("button", { name: "Install 9.0.0" })).toBeVisible();
  await page.getByRole("button", { name: "Install 9.0.0" }).click();
  await page.getByRole("button", { name: "Tap again to install 9.0.0" }).click();
  const sheet = page.getByRole("dialog", { name: "Install 9.0.0" });
  // Unsigned files (and no release key on a test build): nothing is installed.
  await expect(sheet.getByRole("alert")).toContainText("Not installed", { timeout: 10_000 });
  await expect(sheet.getByRole("alert")).toContainText(/release key|signature/);
  // A failed job lists no steps, so none is ticked that never happened.
  await expect(sheet.getByRole("listitem")).toHaveCount(0);
  await sheet.locator("button.btn", { hasText: "Close" }).click();
  await expect(sheet).toBeHidden();
  await expect(page.getByRole("button", { name: "Install 9.0.0" })).toBeVisible();
});
