// Uygulama simgesini üretir: `node make-icon.mjs` -> icon.ico ve icon-256.png (bu klasöre).
// Motif, penceredeki sinyal yolu şemasının özeti: iki GPU, biri ekrana bağlı.
// Renkler ui/theme.slint ile aynı tutulmalı.
import { deflateSync } from 'node:zlib';
import { writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const GROUND = [0x0f, 0x12, 0x11];
const ACCENT = [0x34, 0xff, 0xbe];
const DIM = [0x1f, 0x5c, 0x48];

const disc = (x, y, cx, cy, r) => Math.hypot(x - cx, y - cy) - r;
function segment(x, y, ax, ay, bx, by, half) {
  const px = x - ax, py = y - ay, dx = bx - ax, dy = by - ay;
  const t = Math.max(0, Math.min(1, (px * dx + py * dy) / (dx * dx + dy * dy)));
  return Math.hypot(px - dx * t, py - dy * t) - half;
}
function roundedSquare(x, y, half, radius) {
  const qx = Math.abs(x - 0.5) - (half - radius), qy = Math.abs(y - 0.5) - (half - radius);
  return Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) + Math.min(Math.max(qx, qy), 0) - radius;
}

// Bir noktanın rengi: [r, g, b, a]. Küçük boyutlarda çizgiler kalınlaşır.
function sample(x, y, size) {
  const small = size <= 24;
  const wire = small ? 0.05 : 0.034;
  const node = small ? 0.115 : 0.095;
  const out = small ? 0.15 : 0.128;
  const ring = small ? 0.04 : 0.028;
  const top = 0.31, bottom = 0.69, left = 0.27, mid = 0.5, right = 0.72;

  if (roundedSquare(x, y, 0.47, 0.215) > 0) return [0, 0, 0, 0];
  let c = GROUND;
  // dGPU kolu: sönük
  if (Math.min(segment(x, y, left, bottom, mid, bottom, wire), segment(x, y, mid, bottom, mid, 0.5, wire)) < 0) c = DIM;
  const lower = disc(x, y, left, bottom, node);
  if (lower < 0) c = lower > -ring ? DIM : GROUND;
  // iGPU kolu ve ekran: yanık
  const lit = Math.min(
    segment(x, y, left, top, mid, top, wire),
    segment(x, y, mid, top, mid, 0.5, wire),
    segment(x, y, mid, 0.5, right, 0.5, wire),
    disc(x, y, left, top, node),
    disc(x, y, right, 0.5, out),
  );
  if (lit < 0) c = ACCENT;
  return [...c, 255];
}

function render(size) {
  const ss = 6, px = Buffer.alloc(size * size * 4);
  for (let j = 0; j < size; j++) for (let i = 0; i < size; i++) {
    let r = 0, g = 0, b = 0, a = 0;
    for (let v = 0; v < ss; v++) for (let u = 0; u < ss; u++) {
      const s = sample((i + (u + 0.5) / ss) / size, (j + (v + 0.5) / ss) / size, size);
      r += s[0] * s[3]; g += s[1] * s[3]; b += s[2] * s[3]; a += s[3];
    }
    const o = (j * size + i) * 4;
    if (a > 0) { px[o] = Math.round(r / a); px[o + 1] = Math.round(g / a); px[o + 2] = Math.round(b / a); }
    px[o + 3] = Math.round(a / (ss * ss));
  }
  return px;
}

const CRC = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
function chunk(type, data) {
  const body = Buffer.concat([Buffer.from(type), data]);
  let crc = 0xffffffff;
  for (const byte of body) crc = CRC[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  const head = Buffer.alloc(4), tail = Buffer.alloc(4);
  head.writeUInt32BE(data.length); tail.writeUInt32BE((crc ^ 0xffffffff) >>> 0);
  return Buffer.concat([head, body, tail]);
}
function png(size, px) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0); ihdr.writeUInt32BE(size, 4); ihdr[8] = 8; ihdr[9] = 6;
  const raw = Buffer.alloc((size * 4 + 1) * size);
  for (let j = 0; j < size; j++) px.copy(raw, j * (size * 4 + 1) + 1, j * size * 4, (j + 1) * size * 4);
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', ihdr), chunk('IDAT', deflateSync(raw, { level: 9 })), chunk('IEND', Buffer.alloc(0))]);
}
// ICO içindeki klasik biçim: başlık + alttan üste BGRA + boş AND maskesi.
function dib(size, px) {
  const head = Buffer.alloc(40), maskRow = Math.ceil(size / 32) * 4;
  head.writeUInt32LE(40, 0); head.writeInt32LE(size, 4); head.writeInt32LE(size * 2, 8);
  head.writeUInt16LE(1, 12); head.writeUInt16LE(32, 14); head.writeUInt32LE(size * size * 4 + maskRow * size, 20);
  const body = Buffer.alloc(size * size * 4);
  for (let j = 0; j < size; j++) for (let i = 0; i < size; i++) {
    const s = (j * size + i) * 4, d = ((size - 1 - j) * size + i) * 4;
    body[d] = px[s + 2]; body[d + 1] = px[s + 1]; body[d + 2] = px[s]; body[d + 3] = px[s + 3];
  }
  return Buffer.concat([head, body, Buffer.alloc(maskRow * size)]);
}

const here = dirname(fileURLToPath(import.meta.url));
const sizes = [16, 20, 24, 32, 40, 48, 64, 256];
const images = sizes.map((size) => { const px = render(size); return { size, data: size === 256 ? png(size, px) : dib(size, px), px }; });
const dir = Buffer.alloc(6 + 16 * images.length);
dir.writeUInt16LE(1, 2); dir.writeUInt16LE(images.length, 4);
let offset = dir.length;
images.forEach(({ size, data }, n) => {
  const e = 6 + 16 * n;
  dir[e] = size % 256; dir[e + 1] = size % 256; dir.writeUInt16LE(1, e + 4); dir.writeUInt16LE(32, e + 6);
  dir.writeUInt32LE(data.length, e + 8); dir.writeUInt32LE(offset, e + 12);
  offset += data.length;
});
writeFileSync(join(here, 'icon.ico'), Buffer.concat([dir, ...images.map((i) => i.data)]));
writeFileSync(join(here, 'icon-256.png'), images.at(-1).data);
// Küçük boyutların okunurluğunu gözle denetlemek için: 16/24/32/48 yan yana, 8 kat büyütülmüş.
const strip = [16, 24, 32, 48], scale = 6, H = 48 * scale, W = strip.reduce((w, s) => w + s * scale + 24, 24);
const sheet = Buffer.alloc(W * H * 4);
for (let k = 0; k < W * H; k++) { sheet[k * 4] = 0x2a; sheet[k * 4 + 1] = 0x2e; sheet[k * 4 + 2] = 0x33; sheet[k * 4 + 3] = 255; }
let x0 = 24;
for (const s of strip) {
  const px = images.find((i) => i.size === s).px;
  for (let j = 0; j < s * scale; j++) for (let i = 0; i < s * scale; i++) {
    const src = (Math.floor(j / scale) * s + Math.floor(i / scale)) * 4, dst = ((j + (H - s * scale)) * W + x0 + i) * 4, a = px[src + 3] / 255;
    for (let c = 0; c < 3; c++) sheet[dst + c] = Math.round(px[src + c] * a + sheet[dst + c] * (1 - a));
  }
  x0 += s * scale + 24;
}
// Yalnızca kare PNG yazıcı var; şeridi kare tuvale yerleştir.
const side = Math.max(W, H), square = Buffer.alloc(side * side * 4);
for (let k = 0; k < side * side; k++) { square[k * 4] = 0x2a; square[k * 4 + 1] = 0x2e; square[k * 4 + 2] = 0x33; square[k * 4 + 3] = 255; }
for (let j = 0; j < H; j++) sheet.copy(square, ((j + Math.floor((side - H) / 2)) * side) * 4, j * W * 4, (j + 1) * W * 4);
if (process.argv[2]) writeFileSync(process.argv[2], png(side, square));
console.log('icon.ico', sizes.join('/'), offset, 'bayt');
