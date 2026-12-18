// Draws Lane's icon from code: the dark rounded tile with a small board on it, three columns of
// cards in the app's colour, and the one card that has reached the last column in white.
// Writes platforms/windows/res/app.ico, assets/icon.png and assets/icon.svg.
// Run with: node scripts/gen_icon.mjs
import { writeFileSync } from "node:fs";
import { crc32, deflateSync } from "node:zlib";

const at = (p) => new URL(`../${p}`, import.meta.url);

// The design, in a 1024 × 1024 box. Each shape gives the distance from a point to its edge,
// negative inside, and writes itself as SVG.
// A line with round ends.
const bar = (x1, y1, x2, y2, w) => ({
  sd: (x, y) => {
    const dx = x2 - x1;
    const dy = y2 - y1;
    const t = Math.max(0, Math.min(1, ((x - x1) * dx + (y - y1) * dy) / (dx * dx + dy * dy)));
    return Math.hypot(x - x1 - dx * t, y - y1 - dy * t) - w / 2;
  },
  svg: (fill) => `<path d="M${x1} ${y1}L${x2} ${y2}" stroke="${fill}" stroke-width="${w}" stroke-linecap="round"/>`,
});

// The tile is a neutral graphite. The mark is the app's colour, light
// at the top and deep at the bottom, with one part in white.
const TILE = [[0x2f, 0x2f, 0x36], [0x19, 0x19, 0x1d]];
const WHITE = [0xf4, 0xf4, 0xf5];
const COLOUR = [[0xf0, 0xab, 0xfc], [0xd9, 0x46, 0xef]];
// A card: a bar with round ends, from `left` to `right` at height `y`.
const card = (left, right, y, w) => bar(left + w / 2, y, right - w / 2, y, w);
// Each part of the mark, and whether it is the white one. Three columns, hanging from the same
// line like a board's: three cards, two, and one that is done.
const MARK = [
  [card(292, 412, 392, 76), false],
  [card(292, 412, 512, 76), false],
  [card(292, 412, 632, 76), false],
  [card(452, 572, 392, 76), false],
  [card(452, 572, 512, 76), false],
  [card(612, 732, 392, 76), true],
];
// Six cards blur together below 32px, so the smallest sizes keep two columns, heavier.
const SMALL_MARK = [
  [card(288, 480, 400, 128), false],
  [card(288, 480, 624, 128), false],
  [card(544, 736, 400, 128), true],
];

// How the tile sits in the square, and how big the mark is drawn.
const LAYOUTS = {
  normal: { inset: 72, scale: 1.1, hairlines: true, mark: MARK },
  // 24px and below: the tile fills more of the square and the mark is bolder, with no hairlines.
  small: { inset: 28, scale: 1.22, hairlines: false, mark: SMALL_MARK },
};

const clamp = (v) => Math.max(0, Math.min(1, v));
const mix = (a, b, t) => a.map((v, i) => v + (b[i] - v) * clamp(t));
const hex = (c) => `#${c.map((v) => v.toString(16).padStart(2, "0")).join("")}`;

// The distance from (x, y) to the edge of a rounded box, negative inside.
function boxSd(x, y, left, top, right, bottom, radius) {
  const qx = Math.abs(x - (left + right) / 2) - ((right - left) / 2 - radius);
  const qy = Math.abs(y - (top + bottom) / 2) - ((bottom - top) / 2 - radius);
  return Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) + Math.min(Math.max(qx, qy), 0) - radius;
}

// One point of the app icon, at (x, y) in its 1024 box, where one pixel is `unit` of the box:
// its colour and coverage, or null outside the tile.
function tilePixel(x, y, unit, l) {
  const side = 1024 - l.inset * 2;
  const radius = Math.round(side * 0.25);
  const edge = boxSd(x, y, l.inset, l.inset, 1024 - l.inset, 1024 - l.inset, radius);
  const inside = clamp(0.5 - edge * unit);
  if (inside === 0) return null;
  let c = mix(TILE[0], TILE[1], (y - l.inset) / side);
  if (l.hairlines) {
    // A thin band just inside the edge: faint all round, brighter at the top, gone by half way down.
    const band = inside - clamp(0.5 - (edge + 4) * unit);
    const lit = 0.16 * (1 - clamp((y - l.inset - 2) / ((side - 4) / 2)));
    c = mix(mix(c, [255, 255, 255], band * 0.07), [255, 255, 255], band * lit);
  }
  // The mark is drawn larger than its numbers, about the middle of the square.
  const mx = (x - 512) / l.scale + 512;
  const my = (y - 512) / l.scale + 512;
  const colour = mix(COLOUR[0], COLOUR[1], (my - 230) / 570);
  for (const [shape, white] of l.mark) c = mix(c, white ? WHITE : colour, 0.5 - shape.sd(mx, my) * l.scale * unit);
  return [c, inside];
}

// The app icon at `size` pixels, as RGBA with straight alpha.
function render(size) {
  const l = size <= 24 ? LAYOUTS.small : LAYOUTS.normal;
  const unit = size / 1024;
  const out = new Uint8Array(size * size * 4);
  for (let row = 0; row < size; row++) {
    for (let col = 0; col < size; col++) {
      const p = tilePixel((col + 0.5) / unit, (row + 0.5) / unit, unit, l);
      if (p) out.set([...p[0].map(Math.round), Math.round(p[1] * 255)], (row * size + col) * 4);
    }
  }
  return out;
}

function png(size, draw = render) {
  const rgba = draw(size);
  const n = 4; // bytes per pixel
  const stride = size * n + 1;
  const rows = Buffer.alloc(size * stride);
  for (let row = 0; row < size; row++) {
    for (let col = 0; col < size; col++) {
      for (let k = 0; k < n; k++) rows[row * stride + 1 + col * n + k] = rgba[(row * size + col) * 4 + k];
    }
  }
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type, "latin1"), data]);
    const whole = Buffer.alloc(body.length + 8);
    whole.writeUInt32BE(data.length, 0);
    body.copy(whole, 4);
    whole.writeUInt32BE(crc32(body), body.length + 4);
    return whole;
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(size, 0);
  head.writeUInt32BE(size, 4);
  head[8] = 8; // bits per channel
  head[9] = 6; // RGBA
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk("IHDR", head), chunk("IDAT", deflateSync(rows, { level: 9 })), chunk("IEND", Buffer.alloc(0))]);
}

// One .ico image as a 32-bit bitmap: header, pixels bottom-up as BGRA, then a 1-bit transparency mask.
function bitmap(size, draw) {
  const rgba = draw(size);
  const maskRow = Math.ceil(size / 32) * 4;
  const head = Buffer.alloc(40);
  head.writeUInt32LE(40, 0);
  head.writeInt32LE(size, 4);
  head.writeInt32LE(size * 2, 8);
  head.writeUInt16LE(1, 12);
  head.writeUInt16LE(32, 14);
  head.writeUInt32LE(size * size * 4 + maskRow * size, 20);
  const colour = Buffer.alloc(size * size * 4);
  const mask = Buffer.alloc(maskRow * size);
  for (let y = 0; y < size; y++) {
    const row = size - 1 - y;
    for (let x = 0; x < size; x++) {
      const s = (y * size + x) * 4;
      const d = (row * size + x) * 4;
      colour[d] = rgba[s + 2];
      colour[d + 1] = rgba[s + 1];
      colour[d + 2] = rgba[s];
      colour[d + 3] = rgba[s + 3];
      if (rgba[s + 3] === 0) mask[row * maskRow + (x >> 3)] |= 0x80 >> (x & 7);
    }
  }
  return Buffer.concat([head, colour, mask]);
}

// 256px is stored as PNG and the rest as bitmaps, which is what Windows tools expect.
function ico(sizes, draw = render) {
  const images = sizes.map((size) => (size >= 256 ? png(size, draw) : bitmap(size, draw)));
  const head = Buffer.alloc(6 + 16 * sizes.length);
  head.writeUInt16LE(1, 2);
  head.writeUInt16LE(sizes.length, 4);
  let offset = head.length;
  sizes.forEach((size, i) => {
    const e = 6 + 16 * i;
    head[e] = size >= 256 ? 0 : size;
    head[e + 1] = size >= 256 ? 0 : size;
    head.writeUInt16LE(1, e + 4);
    head.writeUInt16LE(32, e + 6);
    head.writeUInt32LE(images[i].length, e + 8);
    head.writeUInt32LE(offset, e + 12);
    offset += images[i].length;
  });
  return Buffer.concat([head, ...images]);
}

// The same drawing as an SVG, for the README and anywhere else that wants a vector.
function svg() {
  const l = LAYOUTS.normal;
  const side = 1024 - l.inset * 2;
  const radius = Math.round(side * 0.25);
  const hairline = `x="${l.inset + 2}" y="${l.inset + 2}" width="${side - 4}" height="${side - 4}" rx="${radius - 2}"`;
  return `<svg width="1024" height="1024" viewBox="0 0 1024 1024" fill="none" xmlns="http://www.w3.org/2000/svg">
  <defs>
    <linearGradient id="lane-bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${hex(TILE[0])}"/><stop offset="1" stop-color="${hex(TILE[1])}"/></linearGradient>
    <linearGradient id="lane-hi" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".16"/><stop offset=".5" stop-color="#fff" stop-opacity="0"/></linearGradient>
    <linearGradient id="lane-mk" gradientUnits="userSpaceOnUse" x1="0" y1="230" x2="0" y2="800"><stop offset="0" stop-color="${hex(COLOUR[0])}"/><stop offset="1" stop-color="${hex(COLOUR[1])}"/></linearGradient>
  </defs>
  <rect x="${l.inset}" y="${l.inset}" width="${side}" height="${side}" rx="${radius}" fill="url(#lane-bg)"/>
  <rect ${hairline} stroke="#fff" stroke-opacity=".07" stroke-width="4"/>
  <rect ${hairline} stroke="url(#lane-hi)" stroke-width="4"/>
  <g transform="translate(512 512) scale(${l.scale}) translate(-512 -512)">
    ${l.mark.map(([shape, white]) => shape.svg(white ? hex(WHITE) : "url(#lane-mk)")).join("\n    ")}
  </g>
</svg>
`;
}

const SIZES = [16, 20, 24, 32, 40, 48, 64, 256];
writeFileSync(at("platforms/windows/res/app.ico"), ico(SIZES));
writeFileSync(at("assets/icon.png"), png(256));
writeFileSync(at("assets/icon.svg"), svg());
// PREVIEW=<folder> also writes each size as a PNG there, to look at.
if (process.env.PREVIEW) for (const size of [16, 24, 32, 48, 256, 1024]) writeFileSync(`${process.env.PREVIEW}/icon-${size}.png`, png(size));
console.log("wrote platforms/windows/res/app.ico, assets/icon.png, assets/icon.svg");
