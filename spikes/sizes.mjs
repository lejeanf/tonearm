// Prints raw / gzip / brotli sizes of every file in a trunk dist directory.
//   node spikes/sizes.mjs <dist> [more dists...]
import { readdirSync, readFileSync } from "node:fs";
import { brotliCompressSync, gzipSync, constants } from "node:zlib";
import path from "node:path";

for (const dir of process.argv.slice(2)) {
  console.log(`\n${dir}`);
  console.log("file".padEnd(48), "raw".padStart(9), "gzip-9".padStart(9), "brotli-11".padStart(10));
  let total = [0, 0, 0];
  // The directory entry says what it is: no separate stat before the read.
  const entries = readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name));
  for (const e of entries) {
    const f = e.name;
    if (!e.isFile() || f.startsWith(".") || f.endsWith(".png") || f === "sw.js") continue;
    const raw = readFileSync(path.join(dir, f));
    const gz = gzipSync(raw, { level: 9 }).length;
    const br = brotliCompressSync(raw, { params: { [constants.BROTLI_PARAM_QUALITY]: 11, [constants.BROTLI_PARAM_SIZE_HINT]: raw.length } }).length;
    if (/\.(wasm|js|html|css)$/.test(f)) total = [total[0] + raw.length, total[1] + gz, total[2] + br];
    console.log(f.padEnd(48), String(raw.length).padStart(9), String(gz).padStart(9), String(br).padStart(10));
  }
  console.log("TOTAL wasm+js+html+css".padEnd(48), ...total.map((n) => String(n).padStart(9)));
}
