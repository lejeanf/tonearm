import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: ".",
  testMatch: "*.spec.ts",
  workers: 1,
  fullyParallel: false,
  retries: 0,
  timeout: 120_000,
  reporter: process.env.CI ? [["list"], ["github"]] : [["list"]],
  use: { browserName: "chromium", headless: true },
});
