// Renders the PNG icons from the SVG sources with Playwright's Chromium.
// Run by hand after changing an SVG: `npm --prefix e2e run icons`; the PNGs are committed.
//
// Every PNG is an opaque, full-bleed square: no transparency and no rounded corners. iOS
// (home screen, lock screen Now Playing) and Android apply their own corner mask; a
// pre-rounded icon with transparent corners shows white corners there.
import { chromium } from "@playwright/test";
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import path from "node:path";

const ui = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../crates/tonearm-ui");
// icons/icon-app.svg is the full design; icons/icon-maskable.svg the same glyph inside the
// maskable safe zone; public/icon.svg (the favicon) the simplified small variant.
const app = readFileSync(path.join(ui, "icons/icon-app.svg"), "utf8");
const maskable = readFileSync(path.join(ui, "icons/icon-maskable.svg"), "utf8");

// [svg, size, file]
const jobs = [
  [app, 180, "apple-touch-icon.png"],
  [app, 192, "icon-192.png"],
  // Also the Media Session artwork (lock screen), see src/media.rs.
  [app, 512, "icon-512.png"],
  [maskable, 512, "icon-maskable-512.png"],
];

const browser = await chromium.launch();
for (const [svg, size, file] of jobs) {
  const page = await browser.newPage({ viewport: { width: size, height: size } });
  await page.setContent(
    `<style>html,body{margin:0;background:#f5b731}svg{display:block;width:${size}px;height:${size}px}</style>${svg}`,
  );
  // omitBackground: false, so the PNG has no alpha channel at all.
  const png = await page.screenshot({ omitBackground: false });
  writeFileSync(path.join(ui, "public", file), png);
  await page.close();
  console.log("wrote", file, png.length, "bytes");
}
await browser.close();
