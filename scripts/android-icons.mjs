#!/usr/bin/env node
// android-icons.mjs - regenerate the Android launcher icons (and the splash
// logo) from the Bebok logo, `client/src-tauri/icons/icon.png`.
//
//   npm run icons:android
//
// Writes, for every density bucket under client/android/app/src/main/res:
//   mipmap-<density>/ic_launcher_foreground.png  adaptive-icon foreground
//                                                (108dp canvas, logo in the
//                                                safe circle)
//   mipmap-<density>/ic_launcher.png             legacy launcher icon (API<26)
//   mipmap-<density>/ic_launcher_round.png       legacy round icon
// plus drawable-nodpi/splash_logo.png for drawable/splash.xml.
//
// Zero dependencies: a small PNG decoder/encoder + area-average resizer lives
// below. Re-run this after the logo changes; the PNGs it writes are committed.
import fs from 'node:fs';
import zlib from 'node:zlib';

const SRC = 'client/src-tauri/icons/icon.png';
const RES = 'client/android/app/src/main/res';
// --bg from client/src/styles.css: the dark surface behind the orange logo.
const BRAND_DARK = [0x15, 0x16, 0x1a, 255];

// ---------------------------------------------------------------------------
// PNG (8-bit, non-interlaced) decode / encode
// ---------------------------------------------------------------------------

function decodePng(buf) {
  if (buf.readUInt32BE(0) !== 0x89504e47) throw new Error('not a PNG file');
  let pos = 8;
  let width = 0;
  let height = 0;
  let bitDepth = 0;
  let colorType = 0;
  let palette = null;
  let trns = null;
  const idat = [];
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos);
    const type = buf.toString('ascii', pos + 4, pos + 8);
    const data = buf.subarray(pos + 8, pos + 8 + len);
    pos += 12 + len;
    if (type === 'IHDR') {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      bitDepth = data[8];
      colorType = data[9];
      if (data[12] !== 0) throw new Error('interlaced PNG is not supported');
    } else if (type === 'PLTE') palette = data;
    else if (type === 'tRNS') trns = data;
    else if (type === 'IDAT') idat.push(data);
    else if (type === 'IEND') break;
  }
  if (bitDepth !== 8) throw new Error(`PNG bit depth ${bitDepth} is not supported`);
  const channels = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 }[colorType];
  const raw = zlib.inflateSync(Buffer.concat(idat));
  const stride = width * channels;
  const flat = Buffer.alloc(stride * height);
  let prev = Buffer.alloc(stride);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)];
    const line = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    const cur = Buffer.alloc(stride);
    for (let x = 0; x < stride; x++) {
      const a = x >= channels ? cur[x - channels] : 0;
      const b = prev[x];
      const c = x >= channels ? prev[x - channels] : 0;
      let v = line[x];
      if (filter === 1) v += a;
      else if (filter === 2) v += b;
      else if (filter === 3) v += (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a);
        const pb = Math.abs(p - b);
        const pc = Math.abs(p - c);
        v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      cur[x] = v & 0xff;
    }
    cur.copy(flat, y * stride);
    prev = cur;
  }
  const rgba = Buffer.alloc(width * height * 4);
  for (let i = 0; i < width * height; i++) {
    let r;
    let g;
    let b;
    let a = 255;
    if (colorType === 6) {
      r = flat[i * 4];
      g = flat[i * 4 + 1];
      b = flat[i * 4 + 2];
      a = flat[i * 4 + 3];
    } else if (colorType === 2) {
      r = flat[i * 3];
      g = flat[i * 3 + 1];
      b = flat[i * 3 + 2];
    } else if (colorType === 0) {
      r = g = b = flat[i];
    } else if (colorType === 4) {
      r = g = b = flat[i * 2];
      a = flat[i * 2 + 1];
    } else {
      const idx = flat[i];
      r = palette[idx * 3];
      g = palette[idx * 3 + 1];
      b = palette[idx * 3 + 2];
      a = trns && idx < trns.length ? trns[idx] : 255;
    }
    rgba[i * 4] = r;
    rgba[i * 4 + 1] = g;
    rgba[i * 4 + 2] = b;
    rgba[i * 4 + 3] = a;
  }
  return { width, height, data: rgba };
}

const CRC_TABLE = (() => {
  const t = new Int32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c;
  }
  return t;
})();

function crc32(buf) {
  let c = -1;
  for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ -1) >>> 0;
}

function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body));
  return Buffer.concat([len, body, crc]);
}

function encodePng({ width, height, data }) {
  const stride = width * 4;
  const raw = Buffer.alloc((stride + 1) * height);
  for (let y = 0; y < height; y++) {
    raw[y * (stride + 1)] = 0;
    data.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', zlib.deflateSync(raw, { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

// ---------------------------------------------------------------------------
// Image helpers
// ---------------------------------------------------------------------------

/** Area-average downscale (premultiplied alpha). */
function resize(img, sw, sh) {
  const { width: w, height: h, data } = img;
  const out = Buffer.alloc(sw * sh * 4);
  const xr = w / sw;
  const yr = h / sh;
  for (let y = 0; y < sh; y++) {
    const y0 = Math.floor(y * yr);
    const y1 = Math.min(h, Math.ceil((y + 1) * yr));
    for (let x = 0; x < sw; x++) {
      const x0 = Math.floor(x * xr);
      const x1 = Math.min(w, Math.ceil((x + 1) * xr));
      let r = 0;
      let g = 0;
      let b = 0;
      let a = 0;
      let n = 0;
      for (let yy = y0; yy < y1; yy++) {
        for (let xx = x0; xx < x1; xx++) {
          const i = (yy * w + xx) * 4;
          const al = data[i + 3] / 255;
          r += data[i] * al;
          g += data[i + 1] * al;
          b += data[i + 2] * al;
          a += al;
          n++;
        }
      }
      const o = (y * sw + x) * 4;
      if (a > 0) {
        out[o] = Math.round(r / a);
        out[o + 1] = Math.round(g / a);
        out[o + 2] = Math.round(b / a);
      }
      out[o + 3] = Math.round((a / n) * 255);
    }
  }
  return { width: sw, height: sh, data: out };
}

/** Bounding box of the non-transparent pixels. */
function contentBox(img) {
  const { width: w, height: h, data } = img;
  let x0 = w;
  let y0 = h;
  let x1 = -1;
  let y1 = -1;
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      if (data[(y * w + x) * 4 + 3] > 8) {
        if (x < x0) x0 = x;
        if (x > x1) x1 = x;
        if (y < y0) y0 = y;
        if (y > y1) y1 = y;
      }
    }
  }
  return { x0, y0, x1, y1 };
}

function crop(img, x0, y0, w, h) {
  const out = Buffer.alloc(w * h * 4);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const sx = x0 + x;
      const sy = y0 + y;
      if (sx < 0 || sy < 0 || sx >= img.width || sy >= img.height) continue;
      img.data.copy(out, (y * w + x) * 4, (sy * img.width + sx) * 4, (sy * img.width + sx) * 4 + 4);
    }
  }
  return { width: w, height: h, data: out };
}

const blank = (w, h) => ({ width: w, height: h, data: Buffer.alloc(w * h * 4) });

/** Fill a circle or rounded square of `color` into `out`. */
function fillShape(out, color, shape, radius) {
  const { width: w, height: h, data } = out;
  const cx = (w - 1) / 2;
  const cy = (h - 1) / 2;
  const inside = (x, y) => {
    if (shape === 'circle') return Math.hypot(x - cx, y - cy) <= w / 2;
    const rx = Math.min(x, w - 1 - x);
    const ry = Math.min(y, h - 1 - y);
    if (rx >= radius || ry >= radius) return true;
    return Math.hypot(radius - rx, radius - ry) <= radius;
  };
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      if (!inside(x, y)) continue;
      const i = (y * w + x) * 4;
      data[i] = color[0];
      data[i + 1] = color[1];
      data[i + 2] = color[2];
      data[i + 3] = 255;
    }
  }
}

/** Draw `src` over `dst` at (0, 0), alpha-composited. */
function blit(dst, src) {
  for (let y = 0; y < Math.min(dst.height, src.height); y++) {
    for (let x = 0; x < Math.min(dst.width, src.width); x++) {
      const si = (y * src.width + x) * 4;
      const a = src.data[si + 3] / 255;
      if (a === 0) continue;
      const di = (y * dst.width + x) * 4;
      const da = dst.data[di + 3] / 255;
      const oa = a + da * (1 - a);
      if (oa === 0) continue;
      for (let c = 0; c < 3; c++) {
        dst.data[di + c] = Math.round(
          (src.data[si + c] * a + dst.data[di + c] * da * (1 - a)) / oa,
        );
      }
      dst.data[di + 3] = Math.round(oa * 255);
    }
  }
}

function writePng(file, img) {
  fs.mkdirSync(file.slice(0, file.lastIndexOf('/')), { recursive: true });
  fs.writeFileSync(file, encodePng(img));
}

// ---------------------------------------------------------------------------
// Generation
// ---------------------------------------------------------------------------

const src = decodePng(fs.readFileSync(SRC));
const box = contentBox(src);
const bw = box.x1 - box.x0 + 1;
const bh = box.y1 - box.y0 + 1;
const cx = (box.x0 + box.x1 + 1) / 2;
const cy = (box.y0 + box.y1 + 1) / 2;

/** Square crop centred on the logo, logo occupying `frac` of the side. */
function framed(frac, size) {
  const side = Math.max(bw, bh) / frac;
  const x0 = Math.round(cx - side / 2);
  const y0 = Math.round(cy - side / 2);
  return resize(crop(src, x0, y0, Math.round(side), Math.round(side)), size, size);
}

const DENSITIES = [
  ['mdpi', 1],
  ['hdpi', 1.5],
  ['xhdpi', 2],
  ['xxhdpi', 3],
  ['xxxhdpi', 4],
];

for (const [density, k] of DENSITIES) {
  const dir = `${RES}/mipmap-${density}`;

  // Adaptive foreground: 108dp canvas; 0.6 keeps the logo inside the 66dp
  // safe circle that launchers guarantee to show.
  writePng(`${dir}/ic_launcher_foreground.png`, framed(0.6, Math.round(108 * k)));

  // Legacy launcher icon (API < 26, and launchers ignoring adaptive icons).
  const size = Math.round(48 * k);
  const square = blank(size, size);
  fillShape(square, BRAND_DARK, 'rounded', Math.round(size * 0.22));
  blit(square, framed(0.68, size));
  writePng(`${dir}/ic_launcher.png`, square);

  const round = blank(size, size);
  fillShape(round, BRAND_DARK, 'circle', 0);
  blit(round, framed(0.64, size));
  writePng(`${dir}/ic_launcher_round.png`, round);

  console.log(`${density}: foreground ${Math.round(108 * k)}px, icon ${size}px`);
}

writePng(`${RES}/drawable-nodpi/splash_logo.png`, framed(0.9, 512));
console.log('splash logo written');
