import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";

const WIDTH = 1200;
const HEIGHT = 630;

// Dark Obsidian Aerospace Palette
const BG = [0x08, 0x09, 0x0c, 0xff];
const SURFACE = [0x11, 0x13, 0x18, 0xff];
const BORDER = [0x1f, 0x23, 0x2d, 0xff];
const INK = [0xf5, 0xf6, 0xf8, 0xff];
const MUTED = [0x8f, 0x99, 0xad, 0xff];
const TITANIUM = [0x24, 0x28, 0x33, 0xff];
const AMBER = [0xf5, 0x9e, 0x0b, 0xff];
const EMBER = [0xff, 0x6b, 0x2b, 0xff];

const buf = Buffer.alloc(WIDTH * HEIGHT * 4);
for (let i = 0; i < WIDTH * HEIGHT; i++) {
  buf[i * 4] = BG[0];
  buf[i * 4 + 1] = BG[1];
  buf[i * 4 + 2] = BG[2];
  buf[i * 4 + 3] = BG[3];
}

function setPixel(x, y, rgba, alpha = 1) {
  const ix = Math.round(x);
  const iy = Math.round(y);
  if (ix < 0 || ix >= WIDTH || iy < 0 || iy >= HEIGHT) return;
  const idx = (iy * WIDTH + ix) * 4;
  if (alpha >= 1) {
    buf[idx] = rgba[0];
    buf[idx + 1] = rgba[1];
    buf[idx + 2] = rgba[2];
    buf[idx + 3] = 255;
  } else {
    const inv = 1 - alpha;
    buf[idx] = Math.round(buf[idx] * inv + rgba[0] * alpha);
    buf[idx + 1] = Math.round(buf[idx + 1] * inv + rgba[1] * alpha);
    buf[idx + 2] = Math.round(buf[idx + 2] * inv + rgba[2] * alpha);
  }
}

function fillRect(x, y, w, h, rgba) {
  for (let py = y; py < y + h; py++) {
    for (let px = x; px < x + w; px++) {
      setPixel(px, py, rgba);
    }
  }
}

function strokeCircle(cx, cy, r, thickness, rgba, alpha = 1) {
  const rMin = r - thickness / 2;
  const rMax = r + thickness / 2;
  for (let y = Math.floor(cy - rMax - 2); y <= Math.ceil(cy + rMax + 2); y++) {
    for (let x = Math.floor(cx - rMax - 2); x <= Math.ceil(cx + rMax + 2); x++) {
      const d = Math.hypot(x - cx, y - cy);
      if (d >= rMin && d <= rMax) {
        setPixel(x, y, rgba, alpha);
      }
    }
  }
}

function fillCircle(cx, cy, r, rgba, alpha = 1) {
  for (let y = Math.floor(cy - r - 1); y <= Math.ceil(cy + r + 1); y++) {
    for (let x = Math.floor(cx - r - 1); x <= Math.ceil(cx + r + 1); x++) {
      const d = Math.hypot(x - cx, y - cy);
      if (d <= r) {
        setPixel(x, y, rgba, alpha);
      }
    }
  }
}

const FONT = {
  A: ["01110", "10001", "10001", "11111", "10001", "10001", "10001"],
  B: ["11110", "10001", "10001", "11110", "10001", "10001", "11110"],
  C: ["01110", "10001", "10000", "10000", "10000", "10001", "01110"],
  D: ["11110", "10001", "10001", "10001", "10001", "10001", "11110"],
  E: ["11111", "10000", "10000", "11110", "10000", "10000", "11111"],
  F: ["11111", "10000", "10000", "11110", "10000", "10000", "10000"],
  G: ["01110", "10001", "10000", "10111", "10001", "10001", "01110"],
  H: ["10001", "10001", "10001", "11111", "10001", "10001", "10001"],
  I: ["01110", "00100", "00100", "00100", "00100", "00100", "01110"],
  K: ["10001", "10010", "10100", "11000", "10100", "10010", "10001"],
  L: ["10000", "10000", "10000", "10000", "10000", "10000", "11111"],
  M: ["10001", "11011", "10101", "10101", "10001", "10001", "10001"],
  N: ["10001", "11001", "10101", "10011", "10001", "10001", "10001"],
  O: ["01110", "10001", "10001", "10001", "10001", "10001", "01110"],
  P: ["11110", "10001", "10001", "11110", "10000", "10000", "10000"],
  R: ["11110", "10001", "10001", "11110", "10100", "10010", "10001"],
  S: ["01111", "10000", "10000", "01110", "00001", "00001", "11110"],
  T: ["11111", "00100", "00100", "00100", "00100", "00100", "00100"],
  U: ["10001", "10001", "10001", "10001", "10001", "10001", "01110"],
  V: ["10001", "10001", "10001", "10001", "10001", "01010", "00100"],
  X: ["10001", "10001", "01010", "00100", "01010", "10001", "10001"],
  Y: ["10001", "10001", "01010", "00100", "00100", "00100", "00100"],
  Z: ["11111", "00001", "00010", "00100", "01000", "10000", "11111"],
  "0": ["01110", "10011", "10101", "10101", "11001", "10001", "01110"],
  "1": ["00100", "01100", "00100", "00100", "00100", "00100", "01110"],
  "3": ["11110", "00001", "00001", "01110", "00001", "00001", "11110"],
  "6": ["01110", "10000", "11110", "10001", "10001", "10001", "01110"],
  ".": ["00000", "00000", "00000", "00000", "00000", "01100", "01100"],
  ":": ["00000", "01100", "01100", "00000", "01100", "01100", "00000"],
  "/": ["00001", "00010", "00010", "00100", "01000", "01000", "10000"],
  "-": ["00000", "00000", "00000", "11111", "00000", "00000", "00000"],
  "$": ["00100", "01111", "10100", "01110", "00101", "11110", "00100"],
  "^": ["00100", "01010", "10001", "00000", "00000", "00000", "00000"],
  " ": ["00000", "00000", "00000", "00000", "00000", "00000", "00000"],
};

function drawText(text, x, y, scale, rgba) {
  let cursor = x;
  for (const ch of text.toUpperCase()) {
    const glyph = FONT[ch] || FONT[" "];
    for (let row = 0; row < glyph.length; row++) {
      for (let col = 0; col < glyph[row].length; col++) {
        if (glyph[row][col] === "1") {
          fillRect(cursor + col * scale, y + row * scale, scale, scale, rgba);
        }
      }
    }
    cursor += 6 * scale;
  }
}

// Elevated obsidian architectural frame
fillRect(48, 48, WIDTH - 96, HEIGHT - 96, SURFACE);
fillRect(48, 48, WIDTH - 96, 1, BORDER);
fillRect(48, HEIGHT - 49, WIDTH - 96, 1, BORDER);
fillRect(48, 48, 1, HEIGHT - 96, BORDER);
fillRect(WIDTH - 49, 48, 1, HEIGHT - 96, BORDER);

// Top hairline divider
fillRect(48, 122, WIDTH - 96, 1, BORDER);

// Brand mark top-left
strokeCircle(94, 85, 13, 2, MUTED);
strokeCircle(94, 85, 7, 2, INK);
fillCircle(94, 85, 3, EMBER);
drawText("ORBIT", 122, 75, 3, INK);
drawText("KERNEL V1.0.0", 900, 78, 2, MUTED);

// Monumental dark titanium ORBIT watermark behind gyroscope
drawText("ORBIT", 545, 235, 16, TITANIUM);

// Smoked-glass gyroscope centerpiece on right
const ocx = 875;
const ocy = 345;
strokeCircle(ocx, ocy, 150, 2, BORDER);
strokeCircle(ocx, ocy, 118, 2.5, MUTED, 0.65);
strokeCircle(ocx, ocy, 88, 2, AMBER, 0.8);
fillCircle(ocx, ocy, 48, BG, 0.92);
strokeCircle(ocx, ocy, 48, 1.5, INK, 0.35);
fillCircle(ocx + 118, ocy, 7, AMBER);
fillCircle(ocx - 62, ocy - 62, 5, INK);

// Left editorial headline & stats
drawText("ZERO-TRUST", 92, 196, 6, INK);
drawText("EXECUTION", 92, 254, 6, INK);
drawText("KERNEL", 92, 312, 6, AMBER);

drawText("FOR PRODUCTION AI AGENTS", 92, 392, 2.5, MUTED);

// Bottom telemetry strip
fillRect(48, 468, WIDTH - 96, 1, BORDER);
fillCircle(98, 514, 5, EMBER);
drawText("ACTIVE", 118, 504, 3, AMBER);
drawText("6/6 PASS^3", 350, 504, 3, INK);
drawText("$0.00 OVERSHOOT", 680, 504, 3, INK);

function crc32(bytes) {
  let c = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) {
    c ^= bytes[i];
    for (let k = 0; k < 8; k++) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
  }
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const typeBuf = Buffer.from(type, "ascii");
  const crcBuf = Buffer.alloc(4);
  const combined = Buffer.concat([typeBuf, data]);
  crcBuf.writeUInt32BE(crc32(combined), 0);
  return Buffer.concat([len, typeBuf, data, crcBuf]);
}

const ihdr = Buffer.alloc(13);
ihdr.writeUInt32BE(WIDTH, 0);
ihdr.writeUInt32BE(HEIGHT, 4);
ihdr[8] = 8;
ihdr[9] = 6;
ihdr[10] = 0;
ihdr[11] = 0;
ihdr[12] = 0;

const raw = Buffer.alloc(HEIGHT * (1 + WIDTH * 4));
for (let y = 0; y < HEIGHT; y++) {
  const rowStart = y * (1 + WIDTH * 4);
  raw[rowStart] = 0;
  buf.copy(raw, rowStart + 1, y * WIDTH * 4, (y + 1) * WIDTH * 4);
}

const idat = zlib.deflateSync(raw, { level: 9 });
const png = Buffer.concat([
  Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
  chunk("IHDR", ihdr),
  chunk("IDAT", idat),
  chunk("IEND", Buffer.alloc(0)),
]);

const outPath = path.resolve(import.meta.dirname, "../public/og-image.png");
fs.writeFileSync(outPath, png);
console.log(`Generated ${outPath} (${WIDTH}x${HEIGHT}, ${png.length} bytes)`);
