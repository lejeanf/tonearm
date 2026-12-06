// Renders the PNG icons from the SVG sources with Playwright's Chromium.
// Run by hand after changing an SVG: `npm --prefix e2e run icons`; the PNGs are committed.
import { chromium } from "@playwright/test";
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import path from "node:path";

const ui = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../crates/tonearm-ui");
// public/icon.svg is the simplified favicon; the app icons use the full design.
const app = readFileSync(path.join(ui, "icons/icon-app.svg"), "utf8");
const appRounded = readFileSync(path.join(ui, "icons/icon-app-rounded.svg"), "utf8");
const maskable = readFileSync(path.join(ui, "icons/icon-maskable.svg"), "utf8");

// [svg, size, file, opaque background?]  Apple ignores transparency, so its icon is opaque.
const jobs = [
  [appRounded, 192, "icon-192.png", false],
  [appRounded, 512, "icon-512.png", false],
  [maskable, 512, "icon-maskable-512.png", true],
  // Full bleed: iOS applies its own rounded mask.
  [app, 180, "apple-touch-icon.png", true],
];

const browser = await chromium.launch();
for (const [svg, size, file, opaque] of jobs) {
  const page = await browser.newPage({ viewport: { width: size, height: size } });
  const bg = opaque ? "#121214" : "transparent";
  await page.setContent(
    `<style>html,body{margin:0;background:${bg}}svg{display:block;width:${size}px;height:${size}px}</style>${svg}`,
  );
  const png = await page.screenshot({ omitBackground: !opaque });
  writeFileSync(path.join(ui, "public", file), png);
  await page.close();
  console.log("wrote", file);
}
await browser.close();
