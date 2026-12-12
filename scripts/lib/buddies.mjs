// Shared buddy SSR loading, attribute deduplication, and raw-deflate packing
// for scripts/generate-notch-sources.mjs, scripts/generate-android-buddies.mjs,
// and scripts/generate-faces.mjs.

import { deflateRawSync } from "node:zlib";
import { typescriptLoader } from "./generated.mjs";
import { normalizeSvgPath } from "./icon-ir.mjs";

export const BUDDY_STATES = ["idle", "working", "waiting", "done", "error"];

/**
 * Some buddy shapes repeat an attribute on one tag. Browsers keep the first,
 * while native SVG parsers reject the whole drawing, so drop duplicates.
 */
export function dedupeTagAttributes(markup, { normalizePathD = false } = {}) {
  return markup.replace(/<[a-zA-Z][^>]*>/g, (tag) => {
    const seen = new Set();
    return tag.replace(/\s+([\w:.-]+)="([^"]*)"/g, (attribute, name, val) => {
      if (seen.has(name)) return "";
      seen.add(name);
      if (normalizePathD && name === "d")
        return ` d="${normalizeSvgPath(val)}"`;
      return attribute;
    });
  });
}

/** Loads shared/buddies modules through a short-lived Vite SSR loader. */
export async function withBuddyModules(fn, { includeRender = false } = {}) {
  const server = await typescriptLoader();
  try {
    const { BUDDY_PACKS } = await server.ssrLoadModule(
      "/shared/buddies/catalogue.ts",
    );
    const render = includeRender
      ? await server.ssrLoadModule("/shared/buddies/render.ts")
      : null;
    return await fn({ BUDDY_PACKS, render });
  } finally {
    await server.close();
  }
}

/**
 * Packs every buddy pack's shape x colour x state SVG markup into raw-deflated
 * NUL-separated base64 payloads.
 */
export function packBuddyCatalogue(packs, { normalizePathD = false } = {}) {
  let compressedBytes = 0;
  const entries = packs.map((pack) => {
    const segments = [];
    for (const shape of pack.shapes) {
      for (const color of pack.colors) {
        for (const state of BUDDY_STATES) {
          const markup = dedupeTagAttributes(
            shape.draw(color, state, "notch"),
            {
              normalizePathD,
            },
          );
          if (markup.includes("\0"))
            throw new Error(`buddy ${pack.id}/${shape.id} contains a NUL byte`);
          segments.push(markup);
        }
      }
    }
    const packed = deflateRawSync(Buffer.from(segments.join("\0"), "utf8"), {
      level: 9,
    });
    compressedBytes += packed.length;
    return {
      id: pack.id,
      shapes: pack.shapes.map((shape) => shape.id),
      colors: pack.colors.length,
      compressed: packed.toString("base64"),
      byteLength: packed.length,
    };
  });
  return { entries, compressedBytes };
}
