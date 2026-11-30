import { execFileSync } from "node:child_process";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { inflateSync } from "node:zlib";
import opentype from "opentype.js";
import { chromium } from "playwright-core";

const ROOT = new URL("..", import.meta.url).pathname;
const OUT = join(ROOT, "brand");
const WORDMARK = join(ROOT, "packaging/icons/sikemux.icon/Assets/wordmark.svg");
const FIGTREE = join(ROOT, "helpers/notch/Fonts/Figtree_600SemiBold.ttf");

const shapes = readFileSync(WORDMARK, "utf8")
  .match(/<g transform="translate\(-4\.5, 53\.5\)">([\s\S]*?)<\/g>/)[1]
  .replace(/ fill="#FFFFFF"/g, "")
  .replace(/\s+/g, " ")
  .trim();

const COLORS = { white: "#ffffff", black: "#000000", purple: "#a277ff" };
const GROUNDS = {
  dark: ["#1a1a26", "#0c0b14", "#040408"],
  dev: ["#452f80", "#24184a", "#140c2a"],
};

const markSvg = (fill) =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="82 24 265 265"><g fill="${fill}">${shapes}</g></svg>\n`;

// Places the mark as the Dock icon does: the wordmark's 420-point canvas at Icon Composer's 1.6 scale.
const iconSvg = (ground, { rounded }) => {
  const [top, middle, bottom] = GROUNDS[ground];
  const corner = rounded ? ` rx="230" ry="230"` : "";
  return `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
<defs><linearGradient id="ground" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${top}"/><stop offset="0.55" stop-color="${middle}"/><stop offset="1" stop-color="${bottom}"/></linearGradient></defs>
<rect width="1024" height="1024"${corner} fill="url(#ground)"/>
<svg x="176" y="176" width="672" height="672" viewBox="0 0 420 420"><g transform="translate(-4.5, 53.5)" fill="#ffffff">${shapes}</g></svg>
</svg>
`;
};

// The name is lettered as the site's nav sets it: Figtree SemiBold, tracked 0.16em, MUX dimmed.
const font = opentype.loadSync(FIGTREE);
const LETTER = 100;
const capHeight = (font.tables.os2.sCapHeight / font.unitsPerEm) * LETTER;
const letter = (text, start) => {
  let x = start;
  const paths = [];
  for (const char of text) {
    const glyph = font.charToGlyph(char);
    paths.push(glyph.getPath(x, 0, LETTER).toPathData(2));
    x += (glyph.advanceWidth / font.unitsPerEm) * LETTER + 0.16 * LETTER;
  }
  return { d: paths.join(""), end: x - 0.16 * LETTER };
};
const sike = letter("SIKE", 0);
const mux = letter("MUX", sike.end + 0.16 * LETTER);
const nameWidth = mux.end;
const name = (fill) =>
  `<path fill="${fill}" d="${sike.d}"/><path fill="${fill}" fill-opacity="0.56" d="${mux.d}"/>`;

const wordmarkSvg = (fill) =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 ${-capHeight - 2} ${(nameWidth + 2).toFixed(2)} ${capHeight + 4}">${name(fill)}</svg>\n`;

// The mark sits beside the name at the nav's 22px mark, 10px gap and 14px type.
const lockupSvg = (markFill, nameFill) => {
  const markSize = (22 / 9.8) * capHeight;
  const nameStart = markSize + (10 / 9.8) * capHeight;
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${(nameStart + nameWidth).toFixed(2)} ${markSize.toFixed(2)}"><g transform="scale(${(markSize / 265).toFixed(5)}) translate(-82 -24)" fill="${markFill}">${shapes}</g><g transform="translate(${nameStart.toFixed(2)} ${((markSize + capHeight) / 2).toFixed(2)})">${name(nameFill)}</g></svg>\n`;
};

const write = (path, text) => {
  mkdirSync(join(OUT, path, ".."), { recursive: true });
  writeFileSync(join(OUT, path), text);
};

const svgs = {};
for (const [name, fill] of Object.entries(COLORS))
  svgs[`mark/mark-${name}.svg`] = markSvg(fill);
svgs["wordmark/wordmark-white.svg"] = wordmarkSvg(COLORS.white);
svgs["wordmark/wordmark-black.svg"] = wordmarkSvg(COLORS.black);
svgs["wordmark/lockup-white.svg"] = lockupSvg(COLORS.white, COLORS.white);
svgs["wordmark/lockup-black.svg"] = lockupSvg(COLORS.black, COLORS.black);
svgs["wordmark/lockup-purple.svg"] = lockupSvg(COLORS.purple, COLORS.white);
for (const ground of Object.keys(GROUNDS)) {
  svgs[`icon/icon-${ground}-rounded.svg`] = iconSvg(ground, { rounded: true });
  svgs[`icon/icon-${ground}-square.svg`] = iconSvg(ground, { rounded: false });
}

rmSync(OUT, { recursive: true, force: true });
for (const [path, text] of Object.entries(svgs)) write(path, text);

const pngs = [];
for (const name of Object.keys(COLORS))
  for (const size of [64, 256, 1024])
    pngs.push([`mark/mark-${name}.svg`, `mark/mark-${name}-${size}.png`, size]);
for (const ground of Object.keys(GROUNDS))
  for (const shape of ["rounded", "square"])
    for (const size of [256, 1024])
      pngs.push([
        `icon/icon-${ground}-${shape}.svg`,
        `icon/icon-${ground}-${shape}-${size}.png`,
        size,
      ]);
for (const size of [32, 128, 256, 512])
  pngs.push(["icon/icon-dark-rounded.svg", `linux/icon-${size}.png`, size]);
pngs.push(["icon/icon-dark-square.svg", "social/avatar-400.png", 400]);
for (const kind of ["wordmark", "lockup"])
  for (const name of kind === "wordmark"
    ? ["white", "black"]
    : ["white", "black", "purple"])
    pngs.push([
      `wordmark/${kind}-${name}.svg`,
      `wordmark/${kind}-${name}-2048.png`,
      2048,
    ]);

const decodePngRgba = (buf) => {
  let pos = 8;
  let width = 0;
  let height = 0;
  const idat = [];
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos);
    const type = buf.subarray(pos + 4, pos + 8).toString("ascii");
    const chunk = buf.subarray(pos + 8, pos + 8 + len);
    pos += 12 + len;
    if (type === "IHDR") {
      width = chunk.readUInt32BE(0);
      height = chunk.readUInt32BE(4);
    } else if (type === "IDAT") {
      idat.push(chunk);
    } else if (type === "IEND") {
      break;
    }
  }
  const raw = inflateSync(Buffer.concat(idat));
  const stride = width * 4;
  const pixels = Buffer.alloc(stride * height);
  let src = 0;
  for (let y = 0; y < height; y++) {
    const filter = raw[src++];
    const rowOff = y * stride;
    const prevOff = (y - 1) * stride;
    for (let x = 0; x < stride; x++) {
      const val = raw[src++];
      const a = x >= 4 ? pixels[rowOff + x - 4] : 0;
      const b = y > 0 ? pixels[prevOff + x] : 0;
      const c = x >= 4 && y > 0 ? pixels[prevOff + x - 4] : 0;
      let recon = val;
      if (filter === 1) recon = (val + a) & 0xff;
      else if (filter === 2) recon = (val + b) & 0xff;
      else if (filter === 3) recon = (val + ((a + b) >> 1)) & 0xff;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a);
        const pb = Math.abs(p - b);
        const pc = Math.abs(p - c);
        const pr = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
        recon = (val + pr) & 0xff;
      }
      pixels[rowOff + x] = recon;
    }
  }
  return { width, height, pixels };
};

// rc.exe only accepts PNG ICO frames at 256 px; smaller sizes are 32-bit bottom-up DIBs with an AND mask.
const dibFrameFromPng = (pngBuf) => {
  const { width: side, pixels } = decodePngRgba(pngBuf);
  const xorSize = side * side * 4;
  const andStride = ((side + 31) >> 5) * 4;
  const andSize = andStride * side;
  const out = Buffer.alloc(40 + xorSize + andSize);
  out.writeUInt32LE(40, 0);
  out.writeInt32LE(side, 4);
  out.writeInt32LE(side * 2, 8);
  out.writeUInt16LE(1, 12);
  out.writeUInt16LE(32, 14);
  out.writeUInt32LE(0, 16);
  out.writeUInt32LE(xorSize + andSize, 20);
  for (let y = 0; y < side; y++) {
    const srcRow = (side - 1 - y) * side * 4;
    const dstXor = 40 + y * side * 4;
    const dstAnd = 40 + xorSize + y * andStride;
    for (let x = 0; x < side; x++) {
      const r = pixels[srcRow + x * 4];
      const g = pixels[srcRow + x * 4 + 1];
      const b = pixels[srcRow + x * 4 + 2];
      const a = pixels[srcRow + x * 4 + 3];
      if (a !== 0) {
        out[dstXor + x * 4] = b;
        out[dstXor + x * 4 + 1] = g;
        out[dstXor + x * 4 + 2] = r;
        out[dstXor + x * 4 + 3] = a;
      }
      if (a < 128) {
        out[dstAnd + (x >> 3)] |= 0x80 >> (x & 7);
      }
    }
  }
  return out;
};

const renderSvgPng = async (browser, svgText, size) => {
  const [, , viewWidth, viewHeight] = svgText
    .match(/viewBox="([^"]+)"/)[1]
    .split(" ")
    .map(Number);
  const width = size;
  const height = Math.round((size * viewHeight) / viewWidth);
  const page = await browser.newPage({ viewport: { width, height } });
  const svg = svgText.replace(
    "<svg ",
    `<svg width="${width}" height="${height}" `,
  );
  await page.setContent(
    `<html><body style="margin:0;background:transparent">${svg}</body></html>`,
  );
  const buf = await page.screenshot({ omitBackground: true });
  await page.close();
  return buf;
};

const browser = await chromium.launch({ channel: "chrome" });
for (const [source, target, size] of pngs) {
  const buf = await renderSvgPng(browser, svgs[source], size);
  mkdirSync(join(OUT, target, ".."), { recursive: true });
  writeFileSync(join(OUT, target), buf);
}
const winSizes = [16, 24, 32, 48, 64, 128, 256];
const winFrames = [];
for (const size of winSizes) {
  const png =
    size === 32 || size === 128 || size === 256
      ? readFileSync(join(OUT, `linux/icon-${size}.png`))
      : await renderSvgPng(browser, svgs["icon/icon-dark-rounded.svg"], size);
  winFrames.push(size >= 256 ? png : dibFrameFromPng(png));
}
const writeBmp24 = (outPath, width, height, rgb) => {
  const rowStride = (width * 3 + 3) & ~3;
  const pixelBytes = rowStride * height;
  const buf = Buffer.alloc(54 + pixelBytes);
  buf.write("BM", 0, "ascii");
  buf.writeUInt32LE(54 + pixelBytes, 2);
  buf.writeUInt32LE(54, 10);
  buf.writeUInt32LE(40, 14);
  buf.writeInt32LE(width, 18);
  buf.writeInt32LE(height, 22);
  buf.writeUInt16LE(1, 26);
  buf.writeUInt16LE(24, 28);
  buf.writeUInt32LE(0, 30);
  buf.writeUInt32LE(pixelBytes, 34);
  buf.writeInt32LE(2835, 38);
  buf.writeInt32LE(2835, 42);
  for (let y = 0; y < height; y++) {
    const srcRow = (height - 1 - y) * width * 3;
    const dstRow = 54 + y * rowStride;
    for (let x = 0; x < width; x++) {
      buf[dstRow + x * 3] = rgb[srcRow + x * 3 + 2];
      buf[dstRow + x * 3 + 1] = rgb[srcRow + x * 3 + 1];
      buf[dstRow + x * 3 + 2] = rgb[srcRow + x * 3];
    }
  }
  writeFileSync(outPath, buf);
};

const blendOver = (dst, dstW, dstH, src, ox, oy) => {
  for (let y = 0; y < src.height; y++) {
    const dy = oy + y;
    if (dy < 0 || dy >= dstH) continue;
    for (let x = 0; x < src.width; x++) {
      const dx = ox + x;
      if (dx < 0 || dx >= dstW) continue;
      const si = (y * src.width + x) * 4;
      const a = src.pixels[si + 3] / 255;
      if (a === 0) continue;
      const di = (dy * dstW + dx) * 3;
      dst[di] = Math.round(src.pixels[si] * a + dst[di] * (1 - a));
      dst[di + 1] = Math.round(src.pixels[si + 1] * a + dst[di + 1] * (1 - a));
      dst[di + 2] = Math.round(src.pixels[si + 2] * a + dst[di + 2] * (1 - a));
    }
  }
};

const winWizardSmallPng = await renderSvgPng(
  browser,
  svgs["icon/icon-dark-rounded.svg"],
  102,
);
const winWizardIconPng = await renderSvgPng(
  browser,
  svgs["icon/icon-dark-rounded.svg"],
  144,
);
const winWizardWordmarkPng = await renderSvgPng(
  browser,
  svgs["wordmark/wordmark-white.svg"],
  176,
);
await browser.close();

const icoHeader = Buffer.alloc(6 + 16 * winFrames.length);
icoHeader.writeUInt16LE(0, 0);
icoHeader.writeUInt16LE(1, 2);
icoHeader.writeUInt16LE(winFrames.length, 4);
let icoOffset = icoHeader.length;
for (let i = 0; i < winFrames.length; i++) {
  const side = winSizes[i] >= 256 ? 0 : winSizes[i];
  const off = 6 + i * 16;
  icoHeader[off] = side;
  icoHeader[off + 1] = side;
  icoHeader.writeUInt16LE(1, off + 4);
  icoHeader.writeUInt16LE(32, off + 6);
  icoHeader.writeUInt32LE(winFrames[i].length, off + 8);
  icoHeader.writeUInt32LE(icoOffset, off + 12);
  icoOffset += winFrames[i].length;
}
mkdirSync(join(OUT, "windows"), { recursive: true });
writeFileSync(
  join(OUT, "windows/sikemux.ico"),
  Buffer.concat([icoHeader, ...winFrames]),
);
const smallRgb = Buffer.alloc(110 * 110 * 3, 255);
blendOver(smallRgb, 110, 110, decodePngRgba(winWizardSmallPng), 4, 4);
writeBmp24(join(OUT, "windows/wizard-small.bmp"), 110, 110, smallRgb);

const [bw, bh] = [328, 628];
const bannerRgb = Buffer.alloc(bw * bh * 3);
const [top, mid, bot] = [
  [0x1a, 0x1a, 0x26],
  [0x0c, 0x0b, 0x14],
  [0x04, 0x04, 0x08],
];
for (let y = 0; y < bh; y++) {
  const t = y / (bh - 1);
  const [c0, c1, f] =
    t <= 0.55 ? [top, mid, t / 0.55] : [mid, bot, (t - 0.55) / 0.45];
  const r = Math.round(c0[0] + (c1[0] - c0[0]) * f);
  const g = Math.round(c0[1] + (c1[1] - c0[1]) * f);
  const b = Math.round(c0[2] + (c1[2] - c0[2]) * f);
  for (let x = 0; x < bw; x++) {
    const i = (y * bw + x) * 3;
    bannerRgb[i] = r;
    bannerRgb[i + 1] = g;
    bannerRgb[i + 2] = b;
  }
}
const bannerIcon = decodePngRgba(winWizardIconPng);
const bannerWordmark = decodePngRgba(winWizardWordmarkPng);
const startY =
  Math.round((bh - (bannerIcon.height + 28 + bannerWordmark.height)) / 2) - 16;
blendOver(
  bannerRgb,
  bw,
  bh,
  bannerIcon,
  Math.round((bw - bannerIcon.width) / 2),
  startY,
);
blendOver(
  bannerRgb,
  bw,
  bh,
  bannerWordmark,
  Math.round((bw - bannerWordmark.width) / 2),
  startY + bannerIcon.height + 28,
);
writeBmp24(join(OUT, "windows/wizard-banner.bmp"), bw, bh, bannerRgb);

const APP = process.env.SIKEMUX_APP ?? "/Applications/Sikemux.app";
const renderAppIcon = `
import AppKit
let size = Int(CommandLine.arguments[2])!
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
NSWorkspace.shared.icon(forFile: "${APP}").draw(in: NSRect(x: 0, y: 0, width: size, height: size))
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
`;
const scratch = mkdtempSync(join(tmpdir(), "sikemux-brand-"));
writeFileSync(join(scratch, "render.swift"), renderAppIcon);
mkdirSync(join(OUT, "macos"), { recursive: true });
for (const size of [128, 256, 512, 1024])
  execFileSync("swift", [
    join(scratch, "render.swift"),
    join(OUT, `macos/app-icon-${size}.png`),
    String(size),
  ]);
rmSync(scratch, { recursive: true, force: true });

console.log(`brand assets written to ${OUT}`);
