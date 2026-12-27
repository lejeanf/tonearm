import { fileURLToPath } from "node:url";
import { expect, test, type Page } from "@playwright/test";
import { startFakeGitHub } from "./fake-github.mjs";
import { launchFake } from "./fake-server.mjs";
import { expectNoSeriousAxe, gotoReady, useServer } from "./helpers";

const github = fileURLToPath(new URL("./fake-github.mjs", import.meta.url));

let stopFake: () => Promise<void> = async () => {};
const target = useServer(
  async () => {
    const gh = await launchFake(github, startFakeGitHub);
    stopFake = gh.stop;
    return {
      env: { TONEARM_UPDATE_API_URL: `${gh.url}/repos/lejeanf/tonearm/releases` },
      files: { "update-status.json": JSON.stringify({ helper: 1, previous: "0.0.1", at: 0 }) },
    };
  },
  { needs: "server" },
);
test.afterAll(async () => {
  await stopFake();
});

async function open(page: Page) {
  await gotoReady(page, `${target.url}/#/settings/updates`);
  await expect(page.locator("#conn-state, .vers")).not.toHaveCount(0);
}

const versions = (page: Page) => page.locator("li.ver .vn");
const settingsRow = (page: Page) => page.getByRole("button", { name: /Update settings/ });

async function expectSaved(page: Page, summary: string) {
  const other = await page.context().newPage();
  await open(other);
  await expect(settingsRow(other)).toContainText(summary);
  await other.close();
}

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
  const other = await page.context().newPage();
  await open(other);
  await expect(settingsRow(other)).toContainText("Weekly · auto install");
  await other.close();
  await page.reload();
  await open(page);
  await expect(settingsRow(page)).toContainText("Weekly · auto install");
  await settingsRow(page).click();
  await expect(page.getByRole("switch", { name: /Install updates automatically/ })).toHaveAttribute("aria-checked", "true");
  await expect(page.getByRole("button", { name: "Weekly", exact: true })).toHaveAttribute("aria-pressed", "true");
  await page.getByRole("switch", { name: /Install updates automatically/ }).click();
  await page.getByRole("switch", { name: /Check for updates automatically/ }).click();
  await expect(page.getByRole("button", { name: "Weekly", exact: true })).toHaveCount(0);
  await expect(settingsRow(page)).toContainText("Checks off");
  await expect(page.getByRole("switch", { name: /Install updates automatically/ })).toBeDisabled();
  await page.getByRole("switch", { name: /Check for updates automatically/ }).click();
  await expect(page.getByRole("switch", { name: /Check for updates automatically/ })).toHaveAttribute("aria-checked", "true");
});

test("a setting changed back before the server answers keeps the last tap", async ({ page }) => {
  const held: (string | Buffer)[] = [];
  let holding = false;
  let release = () => {};
  await page.routeWebSocket(/\/ws$/, (socket) => {
    const server = socket.connectToServer();
    server.onMessage((m) => (holding ? held.push(m) : socket.send(m)));
    release = () => {
      holding = false;
      for (const m of held.splice(0)) socket.send(m);
    };
  });
  const settingsSeen = () => held.filter((m) => JSON.parse(String(m)).type === "settings").length;
  await open(page);
  await settingsRow(page).click();
  const check = page.getByRole("switch", { name: /Check for updates automatically/ });
  const weekly = page.getByRole("button", { name: "Weekly", exact: true });
  const often = page.getByRole("button", { name: "6 h", exact: true });
  await expect(check).toHaveAttribute("aria-checked", "true");
  await weekly.click();
  await expectSaved(page, "Weekly · manual install");

  holding = true;
  await often.click();
  await weekly.click();
  await check.click();
  await expect(check).toHaveAttribute("aria-checked", "false");
  await check.click();
  await expect.poll(settingsSeen).toBeGreaterThan(0);
  release();

  await expectSaved(page, "Weekly · manual install");
  await expect(check).toHaveAttribute("aria-checked", "true");
  await expect(weekly).toHaveAttribute("aria-pressed", "true");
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
  const betas = page.getByRole("button", { name: "Betas" });
  await betas.click();
  await expect(betas).toHaveAttribute("aria-pressed", "true");
  await expect(versions(page)).toHaveText(["9.1.0-rc.1", "9.0.0", "0.0.1"]);
  await expect(page.locator("li.ver", { hasText: "9.1.0-rc.1" }).locator(".tag.beta")).toHaveText("Beta");
  await betas.click();
  await expect(versions(page)).toHaveText(["9.0.0", "0.0.1"]);
  const kept = page.locator("li.ver", { hasText: "0.0.1" });
  await expect(page.getByText(/Restarts Tonearm/)).toHaveCount(0);
  await kept.getByRole("button", { name: "Roll back to 0.0.1" }).click();
  await expect(kept.getByRole("button", { name: "Tap again to roll back to 0.0.1" })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(kept.getByText(/Restarts Tonearm/)).toBeVisible();
  await expect(page.getByText(/installer helper is not set up/)).toHaveCount(0);
});

test("the notes of a newer version are open and formatted, those of an older one open on a tap", async ({ page }) => {
  await open(page);
  await page.getByRole("button", { name: "Check now" }).click();
  const newest = page.locator("li.ver", { hasText: "9.0.0" });
  const notes = newest.locator(".vnotes");
  await expect(notes.getByRole("heading")).toHaveText(["Added", "Fixed"]);
  await expect(notes.getByRole("listitem")).toHaveCount(5);
  await expect(notes.locator("strong").first()).toHaveText("Sleep timer.");
  await expect(notes.getByRole("link", { name: "the guide" })).toHaveAttribute("href", "https://example.com/guide");
  await expect(notes.locator("code")).toHaveText("<b>Live</b>");
  await expect(notes).not.toContainText("**");
  const row = newest.getByRole("button", { name: /^9\.0\.0/ });
  await expect(row).toHaveAttribute("aria-expanded", "true");
  await newest.getByRole("button", { name: "Install 9.0.0" }).click();
  await expect(newest.getByRole("button", { name: "Tap again to install 9.0.0" })).toBeVisible();
  await expect(notes.getByRole("heading")).toHaveCount(2);
  await expectNoSeriousAxe(page);
  await row.click();
  await expect(row).toHaveAttribute("aria-expanded", "false");
  await expect(notes).toBeHidden();
  const old = page.locator("li.ver", { hasText: "0.0.1" });
  await expect(old.getByText("An old release")).toHaveCount(0);
  await old.getByRole("button", { name: /^0\.0\.1/ }).click();
  await expect(old.getByText("An old release")).toBeVisible();
});

test("notes that could not be fetched can be asked for again", async ({ page }) => {
  let broken = true;
  await page.route("**/api/updates/notes/9.0.0", (route) => (broken ? route.abort() : route.continue()));
  await open(page);
  await page.getByRole("button", { name: "Check now" }).click();
  const notes = page.locator("li.ver", { hasText: "9.0.0" }).locator(".vnotes");
  await expect(notes.getByRole("alert")).toHaveText("Tonearm could not be reached");
  broken = false;
  await notes.getByRole("button", { name: "Try again" }).click();
  await expect(notes.getByRole("heading")).toHaveText(["Added", "Fixed"]);
});

test("install asks for a second tap, then shows its progress and why it stopped", async ({ page }) => {
  await open(page);
  await expect(versions(page)).toHaveText(["9.0.0", "0.0.1"]);
  await page.getByRole("button", { name: "Install 9.0.0" }).click();
  await page.getByRole("button", { name: "Roll back to 0.0.1" }).click();
  await expect(page.getByRole("button", { name: "Install 9.0.0" })).toBeVisible();
  await page.getByRole("button", { name: "Install 9.0.0" }).click();
  await page.getByRole("button", { name: "Tap again to install 9.0.0" }).click();
  const sheet = page.getByRole("dialog", { name: "Install 9.0.0" });
  await expect(sheet.getByRole("alert")).toContainText("Not installed", { timeout: 10_000 });
  await expect(sheet.getByRole("alert")).toContainText(/release key|signature/);
  await expect(sheet.getByRole("listitem")).toHaveCount(0);
  await sheet.locator("button.btn", { hasText: "Close" }).click();
  await expect(sheet).toBeHidden();
  await expect(page.getByRole("button", { name: "Install 9.0.0" })).toBeVisible();
});
