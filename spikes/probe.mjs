// Loads a dist directory and prints console errors / whether #spike-result shows up.
//   node spikes/probe.mjs <dist>
import { chromium } from "../e2e/node_modules/@playwright/test/index.mjs";
import { startStatic } from "../e2e/static-server.mjs";
import path from "node:path";
const { port, server } = await startStatic(path.resolve(process.argv[2]));
const b = await chromium.launch();
const p = await b.newPage();
const reqs = [];
p.on("console", (m) => console.log("console:", m.text().slice(0, 300)));
p.on("pageerror", (e) => console.log("pageerror:", e.message.slice(0, 300)));
p.on("response", (r) => reqs.push(`${r.status()} ${r.url().replace(/^http:\/\/[^/]+/, "")}`));
await p.goto(`http://127.0.0.1:${port}/`);
const ok = await p.waitForSelector("#spike-result", { timeout: 8000 }).then(() => true, () => false);
console.log("library rendered:", ok);
console.log(reqs.join("\n"));
await b.close(); server.close();
