#!/usr/bin/env node
// The brotli size of every WASM module of a built interface, and what each tab downloads
// before its first frame (docs/ARCHITECTURE.md, "Chunks"). Prints Markdown.
//
//   node scripts/wasm-sizes.mjs [crates/tonearm-ui/dist]
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { brotliCompressSync } from "node:zlib";

const root = join(import.meta.dirname, "..");
const dist = process.argv[2] ?? join(root, "crates/tonearm-ui/dist");
const budget = JSON.parse(readFileSync(join(root, "e2e/budgets.json"), "utf8")).wasmBrotliBytes;
const files = readdirSync(dist);
const size = (file) => brotliCompressSync(readFileSync(join(dist, file))).length;
const sizes = new Map(files.filter((f) => f.endsWith(".wasm")).map((f) => [f, size(f)]));
const name = (file) => file.replace(/-[0-9a-f]{16}(_bg)?\.wasm$/, "");
const kb = (bytes) => `${(bytes / 1000).toFixed(1)} KB`;

const main = [...sizes.keys()].find((f) => f.endsWith("_bg.wasm"));
const loader = files.find((f) => /^wasm-split-[0-9a-f]{16}\.js$/.test(f));
if (!main || !loader) throw new Error(`no split build in ${dist}: run trunk build --release`);

// The generated loader: `const X = makeLoad(... "./file.wasm" ..., [dependencies])`.
const loads = new Map();
const js = readFileSync(join(dist, loader), "utf8");
for (const [, id, file, deps] of js.matchAll(
  /const (\w+) = (?:wrapAsyncCb\()?makeLoad\([\s\S]*?new URL\("\.\/([^"]+\.wasm)"[\s\S]*?\n, \[([^\]]*)\]/g,
)) {
  loads.set(id.replace("__wasm_split_load_", ""), { file, deps: deps.match(/\w+/g) ?? [] });
}
const needs = (id) => {
  const load = loads.get(id);
  if (!load) throw new Error(`no chunk "${id}" in ${loader}`);
  return [load.file, ...load.deps.flatMap(needs)];
};

console.log("### Interface WASM, brotli\n");
console.log(`| First load of | Size | Left of the ${kb(budget)} budget |\n|---|---|---|`);
for (const entry of ["radios", "music", "settings", "player"]) {
  const total = [main, ...needs(entry)].reduce((sum, f) => sum + sizes.get(f), 0);
  console.log(`| ${entry} | ${kb(total)} | ${kb(budget - total)} |`);
}
console.log("\n| Module | Size |\n|---|---|");
for (const [file, bytes] of [...sizes].sort((a, b) => b[1] - a[1])) {
  console.log(`| ${file === main ? "first module" : name(file)} | ${kb(bytes)} |`);
}
