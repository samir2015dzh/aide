// The Mac app's icon, Aide.icns (工单 #232 P1): build/AppIcon.icon's mark on its
// fill, in the macOS icon grid (an 824 px rounded square on a 1024 px canvas,
// corner radius 185), at every size an .icns holds, as PNGs. Icon Composer's
// .icon needs Xcode to compile; this needs nothing but Node, so the icon is the
// same wherever the app is built. No image library: PNGs are read and written
// with zlib.
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { readPNG } from "./windows-icons.mjs";

const desktop = path.resolve(import.meta.dirname, "..");
const SIZE = 1024;
const INSET = 100;
const RADIUS = 185;

/** Encodes an RGBA image as a PNG. */
export function writePNG(width, height, px) {
  const raw = Buffer.alloc((width * 4 + 1) * height);
  for (let y = 0; y < height; y++) px.copy(raw, y * (width * 4 + 1) + 1, y * width * 4, (y + 1) * width * 4);
  const chunk = (type, data) => {
    const len = Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    const td = Buffer.concat([Buffer.from(type, "latin1"), data]);
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(zlib.crc32(td));
    return Buffer.concat([len, td, crc]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr.set([8, 6, 0, 0, 0], 8);
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk("IHDR", ihdr), chunk("IDAT", zlib.deflateSync(raw, { level: 9 })), chunk("IEND", Buffer.alloc(0))]);
}

/** Coverage (0–1) of a pixel by the rounded square, 4×4 supersampled for a smooth edge. */
function cover(x, y) {
  let n = 0;
  for (let sy = 0; sy < 4; sy++) {
    for (let sx = 0; sx < 4; sx++) {
      const px = x + (sx + 0.5) / 4, py = y + (sy + 0.5) / 4;
      const lo = INSET + RADIUS, hi = SIZE - INSET - RADIUS;
      const dx = px < lo ? lo - px : px > hi ? px - hi : 0;
      const dy = py < lo ? lo - py : py > hi ? py - hi : 0;
      if (px >= INSET && px <= SIZE - INSET && py >= INSET && py <= SIZE - INSET && dx * dx + dy * dy <= RADIUS * RADIUS) n++;
    }
  }
  return n / 16;
}

/** The 1024 px icon: the fill as a rounded square, the mark over it (scaled into the square). */
export function macIcon() {
  const iconDir = path.join(desktop, "build/AppIcon.icon");
  const spec = JSON.parse(fs.readFileSync(path.join(iconDir, "icon.json"), "utf8"));
  const m = /srgb:([\d.]+),([\d.]+),([\d.]+)/.exec(spec.fill?.solid ?? "");
  const fill = m ? [1, 2, 3].map((i) => Math.round(Number(m[i]) * 255)) : [11, 11, 14];
  const mark = readPNG(fs.readFileSync(path.join(iconDir, "Assets", spec.groups[0].layers[0]["image-name"])));
  const px = Buffer.alloc(SIZE * SIZE * 4);
  const inner = SIZE - 2 * INSET;
  for (let y = 0; y < SIZE; y++) {
    for (let x = 0; x < SIZE; x++) {
      const a = cover(x, y);
      if (a === 0) continue;
      let [r, g, b] = fill;
      if (x >= INSET && x < SIZE - INSET && y >= INSET && y < SIZE - INSET) {
        // The mark's pixels under this one, 3×3 supersampled: a smooth edge at 0.8× its size.
        let mr = 0, mg = 0, mb = 0, ma = 0;
        for (let sy = 0; sy < 3; sy++) {
          for (let sx = 0; sx < 3; sx++) {
            const mx = Math.min(mark.width - 1, Math.floor(((x - INSET + (sx + 0.5) / 3) / inner) * mark.width));
            const my = Math.min(mark.height - 1, Math.floor(((y - INSET + (sy + 0.5) / 3) / inner) * mark.height));
            const i = (my * mark.width + mx) * 4;
            const w = mark.px[i + 3] / 255;
            mr += mark.px[i] * w;
            mg += mark.px[i + 1] * w;
            mb += mark.px[i + 2] * w;
            ma += w;
          }
        }
        const k = ma / 9;
        if (ma > 0) {
          r = Math.round((mr / ma) * k + r * (1 - k));
          g = Math.round((mg / ma) * k + g * (1 - k));
          b = Math.round((mb / ma) * k + b * (1 - k));
        }
      }
      const o = (y * SIZE + x) * 4;
      px[o] = r;
      px[o + 1] = g;
      px[o + 2] = b;
      px[o + 3] = Math.round(a * 255);
    }
  }
  return px;
}

/** A square RGBA image scaled down by an integer factor (box filter, alpha-weighted). */
function shrink(px, size, by) {
  const out = Buffer.alloc((size / by) ** 2 * 4);
  const n = size / by;
  for (let y = 0; y < n; y++) {
    for (let x = 0; x < n; x++) {
      let r = 0, g = 0, b = 0, a = 0;
      for (let sy = 0; sy < by; sy++) {
        for (let sx = 0; sx < by; sx++) {
          const i = ((y * by + sy) * size + x * by + sx) * 4;
          const w = px[i + 3];
          r += px[i] * w;
          g += px[i + 1] * w;
          b += px[i + 2] * w;
          a += w;
        }
      }
      const o = (y * n + x) * 4;
      if (a > 0) {
        out[o] = Math.round(r / a);
        out[o + 1] = Math.round(g / a);
        out[o + 2] = Math.round(b / a);
      }
      out[o + 3] = Math.round(a / (by * by));
    }
  }
  return out;
}

/** Writes Aide.icns: PNG entries for 16–1024 px (and their @2x types). */
export function macIcons(icnsPath) {
  const full = macIcon();
  const png = new Map([[1024, writePNG(SIZE, SIZE, full)]]);
  for (const s of [512, 256, 128, 64, 32, 16]) png.set(s, writePNG(s, s, shrink(full, SIZE, SIZE / s)));
  // The types, by the pixels each holds (Apple's icns: ic04 16, ic05 32, ic07 128, ic08 256, ic09 512, ic10 1024 = 512@2x,
  // ic11 32 = 16@2x, ic12 64 = 32@2x, ic13 256 = 128@2x, ic14 512 = 256@2x).
  const entries = [["ic04", 16], ["ic05", 32], ["ic11", 32], ["ic12", 64], ["ic07", 128], ["ic13", 256], ["ic08", 256], ["ic14", 512], ["ic09", 512], ["ic10", 1024]];
  const body = entries.map(([type, s]) => {
    const data = png.get(s);
    const head = Buffer.alloc(8);
    head.write(type, 0, "latin1");
    head.writeUInt32BE(data.length + 8, 4);
    return Buffer.concat([head, data]);
  });
  const total = 8 + body.reduce((n, b) => n + b.length, 0);
  const head = Buffer.alloc(8);
  head.write("icns", 0, "latin1");
  head.writeUInt32BE(total, 4);
  fs.writeFileSync(icnsPath, Buffer.concat([head, ...body]));
  return png.get(1024);
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const out = process.argv[2] || "Aide.icns";
  const big = macIcons(out);
  if (process.argv[3]) fs.writeFileSync(process.argv[3], big);
  console.log(`✓ ${out}`);
}
