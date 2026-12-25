import fs from "node:fs";
import path from "node:path";
import sharp from "sharp";

const UPLOAD_DIR =
  "C:/Users/Shaurya Deep Rai/.gemini/antigravity/brain/3fca9924-58ac-4b86-a9fc-3986bb22761a/.user_uploaded";
const OUT_DIR = path.resolve(import.meta.dirname, "../public/assets/orbit-cinematic");

fs.mkdirSync(OUT_DIR, { recursive: true });

const ASSET_MAP = [
  { src: "media_1798049637043_9337ebfd.jpg", out: "hero-reference.png", mode: "png-opt" },
  { src: "media_1798049643765_fc84d57a.png", out: "mountain-foreground.png", mode: "mountain-alpha" },
  { src: "media_1798049649776_2f58901c.jpg", out: "sky-horizon-bg.png", mode: "clean-corner" },
  { src: "media_1798049656871_8899624d.jpg", out: "terrain-heightmap.png", mode: "clean-corner-gray" },
  { src: "media_1798049663833_b8325b89.jpg", out: "benchmark-gauntlet.png", mode: "clean-corner" },
  { src: "media_1798049669624_d77cca03.jpg", out: "benchmark-swarm.png", mode: "clean-corner" },
  { src: "media_1798049887480_bb9291e9.jpg", out: "benchmark-chaos-kill.png", mode: "clean-corner" },
  { src: "media_1798049911079_33d0aa4b.jpg", out: "cloud-golden-flare.png", mode: "clean-corner" },
  { src: "media_1798049945404_1d8b1415.jpg", out: "services-ridge-flythrough.png", mode: "clean-corner" },
  { src: "media_1798049952566_e83c824d.jpg", out: "terrain-albedo-texture.png", mode: "clean-corner" },
  { src: "media_1798049957425_e7417e7c.jpg", out: "thumb-swarm-dag.png", mode: "clean-corner" },
  { src: "media_1798049964808_a9a473c0.jpg", out: "thumb-budget-meter.png", mode: "clean-corner" },
  { src: "media_1798049971008_d554fde8.jpg", out: "thumb-trace-waterfall.png", mode: "clean-corner" },
];

function patchCornerWatermark(data, width, height, channels) {
  // Subtle patch over bottom-right corner badge area (~96x96px) by blending neighboring pixels
  const boxW = Math.min(110, Math.floor(width * 0.08));
  const boxH = Math.min(110, Math.floor(height * 0.12));
  const startX = Math.max(boxW, width - boxW);
  const startY = Math.max(boxH, height - boxH);

  for (let y = startY; y < height; y++) {
    for (let x = startX; x < width; x++) {
      const dstIdx = (y * width + x) * channels;
      // Mirror sample cleanly from just left/above the badge region with soft blend
      const sampleX = Math.max(0, startX - 16 - ((x - startX) % Math.max(8, Math.floor(boxW * 0.6))));
      const sampleY = Math.max(0, y - Math.floor(boxH * 0.15));
      const srcIdx = (sampleY * width + sampleX) * channels;
      const dx = (x - startX) / Math.max(1, boxW * 0.25);
      const dy = (y - startY) / Math.max(1, boxH * 0.25);
      const alpha = Math.min(1, Math.min(dx, dy));
      for (let c = 0; c < Math.min(3, channels); c++) {
        data[dstIdx + c] = Math.round(data[dstIdx + c] * (1 - alpha) + data[srcIdx + c] * alpha);
      }
    }
  }
}

function floodFillMountainAlpha(data, width, height) {
  const total = width * height;
  const isSky = new Uint8Array(total);
  const queue = new Int32Array(total);
  let head = 0;
  let tail = 0;

  const isNearWhiteSky = (idx) => {
    const p = idx * 4;
    const r = data[p];
    const g = data[p + 1];
    const b = data[p + 2];
    const minC = Math.min(r, g, b);
    const maxC = Math.max(r, g, b);
    return r >= 232 && g >= 232 && b >= 232 && (maxC - minC) <= 22;
  };

  // Seed BFS from the entire top row (sky) and upper left/right margins
  for (let x = 0; x < width; x++) {
    const idx = x;
    if (!isSky[idx] && isNearWhiteSky(idx)) {
      isSky[idx] = 1;
      queue[tail++] = idx;
    }
  }
  for (let y = 0; y < Math.floor(height * 0.65); y++) {
    for (const x of [0, width - 1]) {
      const idx = y * width + x;
      if (!isSky[idx] && isNearWhiteSky(idx)) {
        isSky[idx] = 1;
        queue[tail++] = idx;
      }
    }
  }

  while (head < tail) {
    const curr = queue[head++];
    const x = curr % width;
    const y = (curr - x) / width;

    const neighbors = [
      x > 0 ? curr - 1 : -1,
      x + 1 < width ? curr + 1 : -1,
      y > 0 ? curr - width : -1,
      y + 1 < height ? curr + width : -1,
    ];
    for (const nb of neighbors) {
      if (nb >= 0 && !isSky[nb] && isNearWhiteSky(nb)) {
        isSky[nb] = 1;
        queue[tail++] = nb;
      }
    }
  }

  // Zero alpha on sky and compute soft feather on 2px ridge boundary to prevent white halos
  const distToSky = new Uint8Array(total);
  distToSky.fill(255);
  for (let i = 0; i < total; i++) {
    if (isSky[i]) {
      data[i * 4 + 3] = 0;
      distToSky[i] = 0;
    }
  }

  // 2-pass distance check for crisp anti-aliased edge + de-fringe
  for (let i = 0; i < total; i++) {
    if (isSky[i]) continue;
    const x = i % width;
    const y = (i - x) / width;
    let touchesSky = false;
    for (let dy = -1; dy <= 1 && !touchesSky; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        const nx = x + dx;
        const ny = y + dy;
        if (nx >= 0 && nx < width && ny >= 0 && ny < height) {
          if (isSky[ny * width + nx]) {
            touchesSky = true;
            break;
          }
        }
      }
    }
    if (touchesSky) {
      const p = i * 4;
      const lum = (data[p] + data[p + 1] + data[p + 2]) / 3;
      if (lum > 180) {
        const factor = Math.max(0.15, Math.min(1, (255 - lum) / 75));
        data[p + 3] = Math.round(data[p + 3] * factor);
        // Darken bright fringe slightly toward warm ridge shadow so it sits naturally on blue sky
        data[p] = Math.round(data[p] * 0.78);
        data[p + 1] = Math.round(data[p + 1] * 0.74);
        data[p + 2] = Math.round(data[p + 2] * 0.70);
      }
    }
  }

  // Also clean bottom-right corner mark if opaque rock
  patchCornerWatermark(data, width, height, 4);
}

for (const item of ASSET_MAP) {
  const srcPath = path.join(UPLOAD_DIR, item.src);
  const outPath = path.join(OUT_DIR, item.out);
  if (!fs.existsSync(srcPath)) {
    throw new Error(`Missing uploaded asset: ${srcPath}`);
  }

  if (item.mode === "mountain-alpha") {
    const { data, info } = await sharp(srcPath)
      .resize({ width: 1920, withoutEnlargement: true })
      .ensureAlpha()
      .raw()
      .toBuffer({ resolveWithObject: true });

    const buf = Buffer.from(data);
    floodFillMountainAlpha(buf, info.width, info.height);
    await sharp(buf, {
      raw: { width: info.width, height: info.height, channels: 4 },
    })
      .png({ compressionLevel: 9, palette: false })
      .toFile(outPath);
    console.log(`Processed mountain alpha cutout -> ${item.out} (${info.width}x${info.height})`);
  } else if (item.mode === "clean-corner-gray") {
    const { data, info } = await sharp(srcPath)
      .resize({ width: 1024, withoutEnlargement: true })
      .ensureAlpha()
      .raw()
      .toBuffer({ resolveWithObject: true });
    const buf = Buffer.from(data);
    patchCornerWatermark(buf, info.width, info.height, 4);
    await sharp(buf, {
      raw: { width: info.width, height: info.height, channels: 4 },
    })
      .grayscale()
      .png({ compressionLevel: 9 })
      .toFile(outPath);
    console.log(`Processed heightmap -> ${item.out} (${info.width}x${info.height})`);
  } else if (item.mode === "clean-corner") {
    const targetWidth = item.out.startsWith("thumb-") ? 1024 : 1920;
    const { data, info } = await sharp(srcPath)
      .resize({ width: targetWidth, withoutEnlargement: true })
      .ensureAlpha()
      .raw()
      .toBuffer({ resolveWithObject: true });
    const buf = Buffer.from(data);
    patchCornerWatermark(buf, info.width, info.height, 4);
    await sharp(buf, {
      raw: { width: info.width, height: info.height, channels: 4 },
    })
      .removeAlpha()
      .png({ compressionLevel: 9, quality: 90 })
      .toFile(outPath);
    console.log(`Processed plate -> ${item.out} (${info.width}x${info.height})`);
  } else {
    await sharp(srcPath)
      .resize({ width: 1920, withoutEnlargement: true })
      .png({ compressionLevel: 9 })
      .toFile(outPath);
    console.log(`Copied reference -> ${item.out}`);
  }
}
