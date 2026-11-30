// Extracts blurred shapes inside an SVG `<g mask="url(#...)">` (such as
// shared/assets/agent-logos/antigravity.svg) as radial-gradient overlays
// painted onto the mask path, so vector icon builders without Gaussian blur
// filters (Compose ImageVector, SwiftUI IconView) match desktop's SVG render.

function fixed(value) {
  return Number(value.toFixed(4));
}

function number(value, fallback = 0) {
  const parsed = Number.parseFloat(value);
  return Number.isFinite(parsed) ? parsed : fallback;
}

function attrs(text) {
  const found = {};
  for (const [, name, quoted] of text.matchAll(/([a-zA-Z0-9-]+)="([^"]*)"/g)) {
    found[name] = quoted;
  }
  return found;
}

function applyTransform(x, y, transform) {
  if (!transform) return { x, y, scale: 1 };
  const mat = transform.match(/matrix\(([^)]+)\)/);
  if (mat) {
    const [a, b, c, d, e, f] = mat[1]
      .trim()
      .split(/[\s,]+/)
      .map(Number);
    const sx = Math.hypot(a, b);
    const sy = Math.hypot(c, d);
    return {
      x: a * x + c * y + e,
      y: b * x + d * y + f,
      scale: Math.sqrt(sx * sy),
    };
  }
  const rot = transform.match(/rotate\(([^)]+)\)/);
  if (rot) {
    const [deg, rx = 0, ry = 0] = rot[1]
      .trim()
      .split(/[\s,]+/)
      .map(Number);
    const rad = (deg * Math.PI) / 180;
    const cos = Math.cos(rad);
    const sin = Math.sin(rad);
    return {
      x: cos * (x - rx) - sin * (y - ry) + rx,
      y: sin * (x - rx) + cos * (y - ry) + ry,
      scale: 1,
    };
  }
  return { x, y, scale: 1 };
}

function pathBounds(d) {
  const nums = (d.match(/[-+]?(?:\d*\.\d+|\d+\.?)(?:e[-+]?\d+)?/gi) ?? []).map(
    Number,
  );
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (let i = 0; i + 1 < nums.length; i += 2) {
    const x = nums[i];
    const y = nums[i + 1];
    if (x < minX) minX = x;
    if (x > maxX) maxX = x;
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;
  }
  if (!Number.isFinite(minX)) return null;
  return {
    cx: (minX + maxX) / 2,
    cy: (minY + maxY) / 2,
    rx: (maxX - minX) / 2,
    ry: (maxY - minY) / 2,
  };
}

function gaussianStops(color, r0, sigma) {
  const radius = Math.max(r0 + 2.4 * sigma, 1);
  const peak =
    sigma > 0 ? Math.min(1, 1 - Math.exp(-(r0 * r0) / (2 * sigma * sigma))) : 1;
  const clamp = (v) => fixed(Math.min(1, Math.max(0, v)));
  const raw = [
    [0, peak],
    [clamp((r0 - 0.8 * sigma) / radius), peak * 0.88],
    [clamp(r0 / radius), peak * 0.5],
    [clamp((r0 + 0.9 * sigma) / radius), peak * 0.18],
    [clamp((r0 + 1.8 * sigma) / radius), peak * 0.04],
    [1, 0],
  ];
  const stops = [];
  for (const [offset, opacity] of raw) {
    if (stops.length > 0 && offset <= stops[stops.length - 1].offset) continue;
    stops.push({ offset, color, opacity: fixed(opacity) });
  }
  return { radius: fixed(radius), stops };
}

export function maskedBlurLayers(svg, normalizeColor) {
  const filters = {};
  for (const [, open, body] of svg.matchAll(
    /<filter\b([^>]*)>([\s\S]*?)<\/filter>/g,
  )) {
    const id = attrs(open).id;
    const blur = body.match(/<feGaussianBlur\b([^>]*)\/?>/);
    if (id && blur) {
      filters[id] = number(attrs(blur[1]).stdDeviation, 0);
    }
  }

  const masks = {};
  for (const [, open, body] of svg.matchAll(
    /<mask\b([^>]*)>([\s\S]*?)<\/mask>/g,
  )) {
    const id = attrs(open).id;
    const path = body.match(/<path\b([^>]*)\/?>/);
    if (id && path) {
      const d = attrs(path[1]).d?.trim().replace(/\s+/g, " ");
      if (d) masks[id] = d;
    }
  }

  const layers = [];
  for (const [, maskId, groupBody] of svg.matchAll(
    /<g\s+mask="url\(#([^)]+)\)">([\s\S]*?)<\/g>\s*(?=<defs>|<\/svg>)/g,
  )) {
    const maskD = masks[maskId];
    if (!maskD) continue;
    for (const [, filterId, inner] of groupBody.matchAll(
      /<g\s+filter="url\(#([^)]+)\)">([\s\S]*?)<\/g>/g,
    )) {
      const sigma = filters[filterId] ?? 0;
      const shapeMatch = inner.match(/<(ellipse|path)\b([^>]*)\/?>/);
      if (!shapeMatch) continue;
      const [, kind, rest] = shapeMatch;
      const a = attrs(rest);
      const color = normalizeColor(a.fill);
      if (!color || color === "none") continue;
      let cx;
      let cy;
      let r0;
      if (kind === "ellipse") {
        const pt = applyTransform(number(a.cx), number(a.cy), a.transform);
        cx = pt.x;
        cy = pt.y;
        r0 = Math.sqrt(number(a.rx) * number(a.ry)) * pt.scale;
      } else {
        const b = pathBounds(a.d ?? "");
        if (!b) continue;
        const pt = applyTransform(b.cx, b.cy, a.transform);
        cx = pt.x;
        cy = pt.y;
        r0 = Math.sqrt(b.rx * b.ry) * pt.scale;
      }
      const { radius, stops } = gaussianStops(color, r0, sigma);
      layers.push({
        d: maskD,
        center: [fixed(cx), fixed(cy)],
        radius,
        stops,
      });
    }
  }
  return layers;
}
