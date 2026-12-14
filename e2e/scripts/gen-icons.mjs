import { chromium } from "@playwright/test";
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import path from "node:path";

const ui = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../crates/tonearm-ui");
const app = readFileSync(path.join(ui, "icons/icon-app.svg"), "utf8");
const maskable = readFileSync(path.join(ui, "icons/icon-maskable.svg"), "utf8");

const jobs = [
  [app, 180, "apple-touch-icon.png"],
  [app, 192, "icon-192.png"],
  [app, 512, "icon-512.png"],
  [maskable, 512, "icon-maskable-512.png"],
];

const browser = await chromium.launch();
for (const [svg, size, file] of jobs) {
  const page = await browser.newPage({ viewport: { width: size, height: size } });
  await page.setContent(
    `<style>html,body{margin:0;background:#f5b731}svg{display:block;width:${size}px;height:${size}px}</style>${svg}`,
  );
  const png = await page.screenshot({ omitBackground: false });
  writeFileSync(path.join(ui, "public", file), png);
  await page.close();
  console.log("wrote", file, png.length, "bytes");
}
await browser.close();
