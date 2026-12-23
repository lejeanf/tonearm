#!/usr/bin/env node
import { mkdirSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { chromium } from "@playwright/test";
import { launchFakeRadioBrowser } from "../fake-radio-browser.mjs";
import { PAGES } from "../routes.mjs";
import { startServer } from "../start-server.mjs";

async function shoot(out, routes) {
  const directory = await launchFakeRadioBrowser();
  const server = await startServer({
    library: "demo",
    music: ["Sample Artist/Sample Album/01 Track.flac"],
    env: { TONEARM_COVER_SOURCES: "false", TONEARM_RADIO_DIRECTORY_URL: directory.url },
  });
  const browser = await chromium.launch();
  mkdirSync(out, { recursive: true });
  for (const width of [390, 1280]) {
    const context = await browser.newContext({ viewport: { width, height: 1400 }, reducedMotion: "reduce", serviceWorkers: "block" });
    for (const route of routes) {
      const page = await context.newPage();
      await page.goto(`${server.url}/#/${route}`);
      await page.waitForFunction(() => performance.getEntriesByName("ta:interactive").length > 0);
      await page.waitForLoadState("networkidle");
      await page.waitForTimeout(1500);
      await page.screenshot({ path: path.join(out, `${width}-${route.replaceAll("/", "_")}.png`), animations: "disabled" });
      await page.close();
    }
    await context.close();
  }
  await browser.close();
  await server.stop();
  await directory.stop();
  console.log(`${routes.length * 2} screenshots in ${out}`);
}

async function diff(before, after) {
  const browser = await chromium.launch();
  const page = await browser.newPage();
  const names = readdirSync(before).filter((n) => n.endsWith(".png"));
  let different = 0;
  for (const name of names) {
    const urls = [before, after].map((d) => `data:image/png;base64,${readFileSync(path.join(d, name)).toString("base64")}`);
    const pixels = await page.evaluate(async (urls) => {
      const [a, b] = await Promise.all(
        urls.map(async (url) => {
          const image = new Image();
          image.src = url;
          await image.decode();
          const canvas = new OffscreenCanvas(image.width, image.height);
          const context = canvas.getContext("2d");
          context.drawImage(image, 0, 0);
          return context.getImageData(0, 0, image.width, image.height).data;
        }),
      );
      let count = a.length === b.length ? 0 : Infinity;
      for (let i = 0; count !== Infinity && i < a.length; i += 4) {
        if (a[i] !== b[i] || a[i + 1] !== b[i + 1] || a[i + 2] !== b[i + 2]) count++;
      }
      return count;
    }, urls);
    if (pixels > 0) {
      different++;
      console.log(`${name}: ${pixels} pixels differ`);
    }
  }
  await browser.close();
  console.log(`${names.length} compared, ${different} differ`);
}

const [command, first, second, ...more] = process.argv.slice(2);
if (command === "shoot" && first) await shoot(first, [...PAGES, ...[second, ...more].filter(Boolean)]);
else if (command === "diff" && first && second) await diff(first, second);
else {
  console.error("usage: route-shots.mjs shoot <dir> [route...] | diff <dir> <dir>");
  process.exitCode = 2;
}
