// Zero-dependency HiDPI 16x-MSAA borderless squircle icon generator
// Outputs 512x512 PNG + multi-resolution ICO (16, 24, 32, 48, 64, 128, 256 px)
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { fileURLToPath } from "node:url";

const PNG_SIZE = 512;
const ICO_SIZES = [16, 24, 32, 48, 64, 128, 256];
const MSAA = 4; // 4x4 = 16x supersampling for silky smooth corners at every DPI

function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}
function mix(a, b, t) {
  return a + (b - a) * t;
}

// Smooth squircle / superellipse-blended rounded rectangle (no hard border, soft organic curvature)
function sdfSquircle(px, py, half, radius) {
  const ax = Math.abs(px);
  const ay = Math.abs(py);
  // Blend standard rounded rect with subtle superellipse exponent (n=4.4) for macOS/Win11 smoothness
  const qx = ax - half + radius;
  const qy = ay - half + radius;
  const dRound = Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) + Math.min(Math.max(qx, qy), 0) - radius;
  const n = 4.4;
  const dSuper = (Math.pow(Math.pow(ax / half, n) + Math.pow(ay / half, n), 1 / n) - 1) * half * 0.72;
  return mix(dRound, dSuper, 0.35);
}

function sdfSegment(px, py, ax, ay, bx, by) {
  const pax = px - ax;
  const pay = py - ay;
  const bax = bx - ax;
  const bay = by - ay;
  const h = clamp((pax * bax + pay * bay) / (bax * bax + bay * bay), 0, 1);
  return Math.hypot(pax - bax * h, pay - bay * h);
}

function samplePixel(nx, ny, variant, pxScale) {
  // Fuller canvas (0.468) + generous smooth round corner (0.215) + ZERO hard outer rim
  const dBox = sdfSquircle(nx, ny, 0.468, 0.215);
  const alphaBox = clamp(0.5 - dBox * pxScale, 0, 1);
  if (alphaBox <= 0.0001) {
    return [0, 0, 0, 0];
  }

  // Deep smooth diagonal obsidian-slate gradient (no hard border)
  const bgT = clamp((nx * 0.7 + ny * 0.9 + 0.75) / 1.5, 0, 1);
  let r = mix(17, 10, bgT);
  let g = mix(23, 15, bgT);
  let b = mix(37, 26, bgT);

  // Subtle soft top-left internal sheen (no hard edge)
  const sheenDist = Math.hypot(nx + 0.22, ny + 0.26);
  const sheen = Math.exp(-sheenDist * sheenDist * 5.0) * 0.14;
  if (variant === "host") {
    r = mix(r, 24, sheen);
    g = mix(g, 196, sheen * 0.85);
    b = mix(b, 128, sheen * 0.8);
  } else {
    r = mix(r, 48, sheen);
    g = mix(g, 180, sheen * 0.85);
    b = mix(b, 244, sheen * 0.9);
  }

  // Balanced, plumper, optically centered rounded-cap glyphs
  let dGlyph;
  if (variant === "host") {
    // iShine: plumper vertical bar + dual balanced signal chevrons
    const dBar = sdfSegment(nx, ny, -0.205, -0.155, -0.205, 0.155) - 0.052;
    const dC1a = sdfSegment(nx, ny, -0.055, -0.165, 0.095, 0.0) - 0.047;
    const dC1b = sdfSegment(nx, ny, 0.095, 0.0, -0.055, 0.165) - 0.047;
    const dC2a = sdfSegment(nx, ny, 0.105, -0.135, 0.235, 0.0) - 0.041;
    const dC2b = sdfSegment(nx, ny, 0.235, 0.0, 0.105, 0.135) - 0.041;
    dGlyph = Math.min(dBar, dC1a, dC1b, dC2a, dC2b);
  } else {
    // iRemote: plumper vertical bar + centered forward stream chevron
    const dBar = sdfSegment(nx, ny, -0.18, -0.155, -0.18, 0.155) - 0.054;
    const dC1 = sdfSegment(nx, ny, -0.03, -0.17, 0.195, 0.0) - 0.054;
    const dC2 = sdfSegment(nx, ny, 0.195, 0.0, -0.03, 0.17) - 0.054;
    dGlyph = Math.min(dBar, dC1, dC2);
  }

  // Soft ambient glyph glow inside the dark squircle
  const glow = Math.exp(-Math.max(dGlyph, 0) * 14.0) * 0.28;
  const gT = clamp((ny + 0.22) / 0.44, 0, 1);
  const gr = variant === "host" ? mix(46, 16, gT) : mix(42, 56, gT);
  const gg = variant === "host" ? mix(232, 194, gT) : mix(226, 189, gT);
  const gb = variant === "host" ? mix(148, 102, gT) : mix(144, 248, gT);

  r = mix(r, gr, glow);
  g = mix(g, gg, glow);
  b = mix(b, gb, glow);

  const glyphAlpha = clamp(0.5 - dGlyph * pxScale, 0, 1);
  r = mix(r, gr, glyphAlpha);
  g = mix(g, gg, glyphAlpha);
  b = mix(b, gb, glyphAlpha);

  return [r, g, b, alphaBox];
}

function renderIcon(variant, size) {
  const rgba = Buffer.alloc(size * size * 4);
  const invN = 1 / MSAA;
  const invSamples = 1 / (MSAA * MSAA);

  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      let sr = 0, sg = 0, sb = 0, sa = 0;
      for (let sy = 0; sy < MSAA; sy++) {
        const ny = (y + (sy + 0.5) * invN) / size - 0.5;
        for (let sx = 0; sx < MSAA; sx++) {
          const nx = (x + (sx + 0.5) * invN) / size - 0.5;
          const [r, g, b, a] = samplePixel(nx, ny, variant, size);
          // Premultiplied accumulation for clean alpha anti-aliasing on rounded corners
          sr += r * a;
          sg += g * a;
          sb += b * a;
          sa += a;
        }
      }
      const avgA = sa * invSamples;
      const idx = (y * size + x) * 4;
      if (avgA > 0.0001) {
        const invA = 1 / sa;
        rgba[idx] = Math.round(clamp(sr * invA, 0, 255));
        rgba[idx + 1] = Math.round(clamp(sg * invA, 0, 255));
        rgba[idx + 2] = Math.round(clamp(sb * invA, 0, 255));
        rgba[idx + 3] = Math.round(clamp(avgA * 255, 0, 255));
      } else {
        rgba[idx] = 0;
        rgba[idx + 1] = 0;
        rgba[idx + 2] = 0;
        rgba[idx + 3] = 0;
      }
    }
  }
  return rgba;
}

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c ^= buf[i];
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  }
  return (c ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const typeBuf = Buffer.from(type, "ascii");
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0);
  return Buffer.concat([len, typeBuf, data, crcBuf]);
}
function encodePng(width, height, rawRgba) {
  const stride = width * 4;
  const raw = Buffer.alloc((stride + 1) * height);
  for (let y = 0; y < height; y++) {
    raw[y * (stride + 1)] = 0;
    rawRgba.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  return Buffer.concat([
    sig,
    chunk("IHDR", ihdr),
    chunk("IDAT", zlib.deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}
function encodeMultiIco(entries) {
  const count = entries.length;
  const header = Buffer.alloc(6 + count * 16);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(count, 4);
  let offset = header.length;
  for (let i = 0; i < count; i++) {
    const { size, png } = entries[i];
    const base = 6 + i * 16;
    header[base] = size >= 256 ? 0 : size;
    header[base + 1] = size >= 256 ? 0 : size;
    header[base + 2] = 0;
    header[base + 3] = 0;
    header.writeUInt16LE(1, base + 4);
    header.writeUInt16LE(32, base + 6);
    header.writeUInt32LE(png.length, base + 8);
    header.writeUInt32LE(offset, base + 12);
    offset += png.length;
  }
  return Buffer.concat([header, ...entries.map((e) => e.png)]);
}

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const desktopRoot = path.resolve(scriptDir, "..");

for (const [variant, dir] of [
  ["client", path.join(desktopRoot, "src-tauri", "icons")],
  ["host", path.join(desktopRoot, "src-host-tauri", "icons")],
]) {
  fs.mkdirSync(dir, { recursive: true });
  const png512 = encodePng(PNG_SIZE, PNG_SIZE, renderIcon(variant, PNG_SIZE));
  fs.writeFileSync(path.join(dir, "icon.png"), png512);
  const icoEntries = ICO_SIZES.map((sz) => ({
    size: sz,
    png: encodePng(sz, sz, renderIcon(variant, sz)),
  }));
  const ico = encodeMultiIco(icoEntries);
  fs.writeFileSync(path.join(dir, "icon.ico"), ico);
  console.log(
    `Generated ${variant} HiDPI borderless squircle icons -> ${dir} (PNG 512px=${png512.length}B, ICO 7-size=${ico.length}B)`,
  );
}
