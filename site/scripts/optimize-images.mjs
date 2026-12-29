import fs from "node:fs";
import path from "node:path";
import sharp from "sharp";

const assetsDir = path.resolve(import.meta.dirname, "../public/assets");
const MAX_KB = 55;

function walkWebp(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkWebp(full));
    } else if (entry.name.endsWith(".webp") && !entry.name.endsWith("-mobile.webp")) {
      out.push(full);
    }
  }
  return out;
}

const files = walkWebp(assetsDir);
let optimized = 0;

for (const full of files) {
  const stat = fs.statSync(full);
  const kb = stat.size / 1024;
  if (kb <= MAX_KB) continue;

  const inputBuf = fs.readFileSync(full);
  const buf = await sharp(inputBuf)
    .resize({ width: 1280, withoutEnlargement: true })
    .webp({ quality: 70, effort: 5 })
    .toBuffer();

  if (buf.length < inputBuf.length) {
    fs.writeFileSync(full, buf);
    optimized++;
    console.log(
      `Optimized ${path.relative(assetsDir, full)}: ${(inputBuf.length / 1024).toFixed(1)} KB -> ${(buf.length / 1024).toFixed(1)} KB`,
    );
  }
}

console.log(`Image optimization complete (${optimized} oversized WebPs reduced).`);
