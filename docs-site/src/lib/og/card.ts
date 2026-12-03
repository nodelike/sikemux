import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { Font } from "./font";
import { getResvg } from "./resvg";

export const OG_WIDTH = 1200;
export const OG_HEIGHT = 630;

export interface DocOgCard {
  id: string;
  eyebrow: string;
  title: string;
  description: string;
  meta: string;
}

const ogAssetsDir = resolve(process.cwd(), "src/assets/og");
const brandDir = resolve(process.cwd(), "public/brand");

const fontFiles = {
  400: new Uint8Array(readFileSync(resolve(ogAssetsDir, "Figtree_400Regular.ttf"))),
  500: new Uint8Array(readFileSync(resolve(ogAssetsDir, "Figtree_500Medium.ttf"))),
  600: new Uint8Array(readFileSync(resolve(ogAssetsDir, "Figtree_600SemiBold.ttf"))),
};

const fonts = {
  400: new Font(fontFiles[400]),
  500: new Font(fontFiles[500]),
  600: new Font(fontFiles[600]),
};

const markSvg = readFileSync(resolve(brandDir, "mark-white.svg"), "utf8");

function esc(text: string): string {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

function hashSeed(input: string): number {
  let h = 2166136261;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

function wrapLines(font: Font, text: string, size: number, maxWidth: number, maxLines: number, spacing = 0): string[] {
  const words = text.trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) return [];
  const lines: string[] = [];
  let current = "";
  for (const word of words) {
    const candidate = current ? `${current} ${word}` : word;
    if (font.width(candidate, size, spacing) <= maxWidth) {
      current = candidate;
      continue;
    }
    if (current) {
      lines.push(current);
      if (lines.length === maxLines) {
        return truncateLast(font, lines, size, maxWidth, spacing);
      }
      current = word;
    } else {
      lines.push(word);
      if (lines.length === maxLines) {
        return truncateLast(font, lines, size, maxWidth, spacing);
      }
    }
  }
  if (current) lines.push(current);
  if (lines.length > maxLines) {
    return truncateLast(font, lines.slice(0, maxLines), size, maxWidth, spacing);
  }
  return lines;
}

function truncateLast(font: Font, lines: string[], size: number, maxWidth: number, spacing: number): string[] {
  const last = Array.from(lines[lines.length - 1] ?? "");
  while (last.length > 0 && font.width(`${last.join("").trimEnd()}...`, size, spacing) > maxWidth) {
    last.pop();
  }
  lines[lines.length - 1] = `${last.join("").trimEnd()}...`;
  return lines;
}

function fitTitle(text: string, maxWidth: number, maxLines: number): { size: number; lines: string[] } {
  const sizes = [62, 54, 48, 42];
  for (const size of sizes) {
    const words = text.trim().split(/\s+/).filter(Boolean);
    const lines: string[] = [];
    let current = "";
    let fits = true;
    for (const word of words) {
      if (fonts[600].width(word, size, -0.02) > maxWidth) {
        fits = false;
        break;
      }
      const next = current ? `${current} ${word}` : word;
      if (fonts[600].width(next, size, -0.02) <= maxWidth) {
        current = next;
      } else {
        lines.push(current);
        current = word;
      }
    }
    if (current) lines.push(current);
    if (fits && lines.length <= maxLines) {
      return { size, lines };
    }
  }
  return { size: 40, lines: wrapLines(fonts[600], text, 40, maxWidth, maxLines, -0.02) };
}

function embedMark(x: number, y: number, height: number): string {
  const box = /viewBox="([\d. ]+)"/.exec(markSvg)?.[1] ?? "0 0 1 1";
  const [, , wide = 1, tall = 1] = box.split(" ").map(Number);
  const drawing = markSvg.replace(/<\?xml[^>]*>|<\/?svg[^>]*>/g, "");
  return `<svg x="${x}" y="${y}" width="${((wide / tall) * height).toFixed(1)}" height="${height}" viewBox="${box}">${drawing}</svg>`;
}

function acousticField(id: string): string {
  const seed = hashSeed(id);
  const cx = 965;
  const cy = 290;
  const circles: string[] = [];
  const dots: string[] = [];

  for (let i = 0; i < 6; i++) {
    const r = 74 + i * 38 + ((seed >> (i * 3)) % 11);
    const opacity = (0.14 - i * 0.018).toFixed(3);
    circles.push(
      `<circle cx="${cx}" cy="${cy}" r="${r}" fill="none" stroke="#a277ff" stroke-opacity="${opacity}" stroke-width="1" />`,
    );
  }

  let s = seed || 1;
  for (let i = 0; i < 140; i++) {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    const angle = ((s & 0xffff) / 0xffff) * Math.PI * 2;
    const ring = 62 + (((s >>> 16) & 0xffff) / 0xffff) * 235;
    const wave = Math.sin(angle * (3 + (seed % 4))) * 18;
    const x = cx + Math.cos(angle) * (ring + wave);
    const y = cy + Math.sin(angle) * (ring - wave * 0.6);
    if (x < 710 || x > 1168 || y < 48 || y > 545) continue;
    const r = i % 5 === 0 ? 1.7 : 1.05;
    const alpha = (0.12 + ((s >>> 8) % 30) / 100).toFixed(2);
    const fill = i % 7 === 0 ? "#cdb8ff" : "#e7e5ef";
    dots.push(`<circle cx="${x.toFixed(1)}" cy="${y.toFixed(1)}" r="${r}" fill="${fill}" fill-opacity="${alpha}" />`);
  }

  return `${circles.join("")}${dots.join("")}`;
}

export async function renderDocOgPng(card: DocOgCard): Promise<Uint8Array> {
  const Resvg = await getResvg();
  const drawnTitle = fonts[600].drawable(card.title) ?? "Sikemux Docs";
  const drawnDesc = fonts[400].drawable(card.description) ?? "Own your software factory. Agents build and ship. You make the calls.";
  const drawnEyebrow = (fonts[500].drawable(card.eyebrow) ?? "SIKEMUX DOCS").toUpperCase();
  const drawnMeta = fonts[400].drawable(card.meta) ?? "Sikemux 0.6";

  const { size: titleSize, lines: titleLines } = fitTitle(drawnTitle, 640, 3);
  const descLines = wrapLines(fonts[400], drawnDesc, 24, 620, 3);

  const titleStartY = 212;
  const titleLineStep = Math.round(titleSize * 1.12);
  const descStartY = titleStartY + (titleLines.length - 1) * titleLineStep + 56;

  const titleMarkup = titleLines
    .map(
      (line, idx) =>
        `<text x="72" y="${titleStartY + idx * titleLineStep}" font-family="Figtree" font-size="${titleSize}" font-weight="600" letter-spacing="${(titleSize * -0.024).toFixed(2)}" fill="#e7e5ef">${esc(line)}</text>`,
    )
    .join("");

  const descMarkup = descLines
    .map(
      (line, idx) =>
        `<text x="72" y="${descStartY + idx * 34}" font-family="Figtree" font-size="24" font-weight="400" fill="#b0acc0">${esc(line)}</text>`,
    )
    .join("");

  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${OG_WIDTH}" height="${OG_HEIGHT}" viewBox="0 0 ${OG_WIDTH} ${OG_HEIGHT}">
  <defs>
    <radialGradient id="glow" cx="80%" cy="46%" r="48%">
      <stop offset="0%" stop-color="#a277ff" stop-opacity="0.24" />
      <stop offset="55%" stop-color="#a277ff" stop-opacity="0.06" />
      <stop offset="100%" stop-color="#060607" stop-opacity="0" />
    </radialGradient>
  </defs>
  <rect width="${OG_WIDTH}" height="${OG_HEIGHT}" fill="#060607" />
  <rect width="${OG_WIDTH}" height="${OG_HEIGHT}" fill="url(#glow)" />

  <rect x="36" y="36" width="1128" height="558" fill="none" stroke="#1e1e21" stroke-width="1" />
  <line x1="764" y1="36" x2="764" y2="528" stroke="#1e1e21" stroke-width="1" />
  <line x1="36" y1="528" x2="1164" y2="528" stroke="#1e1e21" stroke-width="1" />

  <rect x="33.5" y="33.5" width="5" height="5" fill="#55526a" />
  <rect x="1161.5" y="33.5" width="5" height="5" fill="#55526a" />
  <rect x="33.5" y="525.5" width="5" height="5" fill="#55526a" />
  <rect x="761.5" y="525.5" width="5" height="5" fill="#55526a" />
  <rect x="1161.5" y="525.5" width="5" height="5" fill="#55526a" />
  <rect x="33.5" y="591.5" width="5" height="5" fill="#55526a" />
  <rect x="1161.5" y="591.5" width="5" height="5" fill="#55526a" />

  ${acousticField(card.id)}
  ${embedMark(916, 240, 98)}

  <circle cx="77" cy="112" r="4" fill="#a277ff" />
  <text x="92" y="118" font-family="Figtree" font-size="16" font-weight="500" letter-spacing="1.6" fill="#b0acc0">${esc(drawnEyebrow)}</text>

  ${titleMarkup}
  ${descMarkup}

  <text x="72" y="568" font-family="Figtree" font-size="20" font-weight="500" fill="#e7e5ef">docs.sikemux.com</text>
  <text x="1128" y="568" text-anchor="end" font-family="Figtree" font-size="18" font-weight="400" fill="#7c788e">${esc(drawnMeta)}</text>
</svg>`;

  const renderer = new Resvg(svg, {
    font: {
      fontBuffers: Object.values(fontFiles),
      defaultFontFamily: "Figtree",
    },
  });
  const rendered = renderer.render();
  try {
    return rendered.asPng();
  } finally {
    rendered.free();
    renderer.free();
  }
}
