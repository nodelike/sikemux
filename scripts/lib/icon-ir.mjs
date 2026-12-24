// Shared SVG parsing, path IR, color conversion, and React icon shape extraction
// used by the notch/iOS, Android, and desktop icon generators.

import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { root } from "./generated.mjs";

export const LINE_VIEWBOX = "0 0 24 24";
export const LINE_WIDTH = 2;

export const MARK_LOGO_FILES = {
  codex: "codex.svg",
  omp: "omp.svg",
  muse: "muse.svg",
  antigravity: "antigravity.svg",
  empryo: "empryo.svg",
};

export const SERVICE_ICON_FILES = {
  IconGithub: "github.svg",
  IconBitbucket: "bitbucket.svg",
  IconJira: "jira.svg",
  IconGitlab: "gitlab.svg",
  IconForgejo: "forgejo.svg",
  IconGitea: "gitea.svg",
  IconLinear: "linear.svg",
  IconVercel: "vercel.svg",
  IconSlack: "slack.svg",
  IconApple: "apple.svg",
  IconGoogleplay: "googleplay.svg",
  IconAnthropic: "anthropic.svg",
  IconGemini: "gemini.svg",
  IconOpenai: "openai.svg",
  IconXai: "xai.svg",
};

export const PATH_ARGS = {
  m: 2,
  l: 2,
  h: 1,
  v: 1,
  c: 6,
  s: 4,
  q: 4,
  t: 2,
  a: 7,
  z: 0,
};

const OKLCH_RE = /oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s*\)/g;
const SVG_NUMBER_RE = /^[-+]?(?:\d*\.\d+|\d+\.?)(?:e[-+]?\d+)?/i;

export function number(value, fallback = 0) {
  const parsed = Number.parseFloat(value);
  return Number.isFinite(parsed) ? parsed : fallback;
}

/** Arithmetic on SVG attributes leaves float noise such as 6.199999999999999. */
export function fixed(value) {
  return Number(value.toFixed(4));
}

export function fraction(value, fallback = 0) {
  return value?.endsWith("%")
    ? fixed(number(value) / 100)
    : number(value, fallback);
}

export function parseAttributes(text) {
  const found = {};
  for (const [, name, quoted, braced] of text.matchAll(
    /([a-zA-Z0-9-]+)=(?:"([^"]*)"|\{([^}]*)\})/g,
  )) {
    found[name] = quoted ?? braced.replace(/^"|"$/g, "");
  }
  return found;
}

export function parseViewBox(text, fallback = "0 0 24 24") {
  const values = (text ?? fallback)
    .trim()
    .split(/[\s,]+/)
    .map((value) => number(value));
  return {
    x: values[0] ?? 0,
    y: values[1] ?? 0,
    width: values[2] ?? 24,
    height: values[3] ?? 24,
  };
}

export function oklchComponentsToHex(l, c, h) {
  const radians = (h * Math.PI) / 180;
  const a = c * Math.cos(radians);
  const b = c * Math.sin(radians);
  const lp = l + 0.3963377774 * a + 0.2158037573 * b;
  const mp = l - 0.1055613458 * a - 0.0638541728 * b;
  const sp = l - 0.0894841775 * a - 1.291485548 * b;
  const [L, M, S] = [lp ** 3, mp ** 3, sp ** 3];
  const linear = [
    4.0767416621 * L - 3.3077115913 * M + 0.2309699292 * S,
    -1.2684380046 * L + 2.6097574011 * M - 0.3413193965 * S,
    -0.0041960863 * L - 0.7034186147 * M + 1.707614701 * S,
  ];
  const gamma = (value) => {
    const clamped = Math.min(1, Math.max(0, value));
    return clamped <= 0.0031308
      ? 12.92 * clamped
      : 1.055 * clamped ** (1 / 2.4) - 0.055;
  };
  return `#${linear
    .map((value) =>
      Math.round(gamma(value) * 255)
        .toString(16)
        .padStart(2, "0"),
    )
    .join("")}`;
}

export function oklchToHex(text) {
  const [l, c, h] = text
    .match(/oklch\(([^)]+)\)/)[1]
    .trim()
    .split(/\s+/)
    .map(Number);
  return oklchComponentsToHex(l, c, h);
}

export function replaceOklchWithHex(svgText) {
  return svgText.replace(OKLCH_RE, (_, l, c, h) =>
    oklchComponentsToHex(+l, +c, +h),
  );
}

export function normalizeColor(text) {
  if (!text) return null;
  const trimmed = text.trim();
  if (trimmed === "none" || trimmed === "transparent") return "none";
  if (trimmed === "currentColor") return "currentColor";
  if (trimmed.startsWith("oklch(")) return oklchToHex(trimmed);
  if (trimmed === "white") return "#FFFFFF";
  if (trimmed === "black") return "#000000";
  if (/^#[0-9a-fA-F]{3}$/.test(trimmed)) {
    const [, r, g, b] = trimmed;
    return `#${r}${r}${g}${g}${b}${b}`.toUpperCase();
  }
  if (/^#[0-9a-fA-F]{6}$/.test(trimmed)) return trimmed.toUpperCase();
  if (/^#[0-9a-fA-F]{8}$/.test(trimmed)) return trimmed.toUpperCase();
  return trimmed;
}

export async function loadAgentBrandColors() {
  const catalog = JSON.parse(
    await readFile(
      resolve(root, "crates/sikemux-core/src/assets/agent-catalog.json"),
      "utf8",
    ),
  );
  return Object.fromEntries(
    catalog.agents.map((agent) => [agent.type, agent.brand]),
  );
}

/** Ensures a rendered `<svg>` root has exactly one `xmlns` attribute and strips layout attrs. */
export function normalizeSvgRoot(markup) {
  return markup
    .replace(/^<svg[^>]*>/, (tag) =>
      tag.replace(/ (width|height|class|aria-hidden|xmlns)="[^"]*"/g, ""),
    )
    .replace("<svg", '<svg xmlns="http://www.w3.org/2000/svg"');
}

export function rectPath({ x, y, width, height, rx }) {
  const [left, top, w, h, r] = [x, y, width, height, rx].map((value) =>
    number(value),
  );
  const f = fixed;
  if (!r) return `M${f(left)} ${f(top)}h${f(w)}v${f(h)}h${f(-w)}z`;
  return (
    `M${f(left + r)} ${f(top)}h${f(w - 2 * r)}a${r} ${r} 0 0 1 ${r} ${r}v${f(h - 2 * r)}` +
    `a${r} ${r} 0 0 1 ${-r} ${r}h${f(-(w - 2 * r))}a${r} ${r} 0 0 1 ${-r} ${-r}` +
    `v${f(-(h - 2 * r))}a${r} ${r} 0 0 1 ${r} ${-r}z`
  );
}

export function circlePath({ cx, cy, r }) {
  const [x, y, radius] = [cx, cy, r].map((value) => number(value));
  return `M${fixed(x - radius)} ${y}a${radius} ${radius} 0 1 0 ${fixed(2 * radius)} 0a${radius} ${radius} 0 1 0 ${fixed(-2 * radius)} 0z`;
}

export function outline(type, props, errorPrefix = "icon-ir") {
  const n = (key) => number(props[key]);
  switch (type) {
    case "path":
      return props.d.trim().replace(/\s+/g, " ");
    case "rect":
      return rectPath({ ...props, rx: props.rx ?? props.ry });
    case "circle":
    case "ellipse": {
      const [cx, cy] = [n("cx"), n("cy")];
      const [rx, ry] =
        type === "circle" ? [n("r"), n("r")] : [n("rx"), n("ry")];
      return `M${fixed(cx + rx)} ${cy}a${rx} ${ry} 0 1 1 ${fixed(-2 * rx)} 0a${rx} ${ry} 0 1 1 ${fixed(2 * rx)} 0z`;
    }
    case "line":
      return `M${n("x1")} ${n("y1")}L${n("x2")} ${n("y2")}`;
    case "polyline":
    case "polygon":
      return `M${props.points.trim().replace(/\s+/g, " L")}${type === "polygon" ? "Z" : ""}`;
    default:
      throw new Error(`${errorPrefix}: cannot draw <${type}>`);
  }
}

/**
 * Tokenizes an SVG path string per the SVG 1.1 path grammar so arc command
 * flags (large-arc-flag, sweep-flag) are always emitted as separate 0/1 tokens
 * for Android Compose's PathParser.
 */
export function tokenizeSvgPath(d) {
  const out = [];
  let i = 0;
  let cmd = "";
  let argIndex = 0;
  const len = d.length;
  while (i < len) {
    const ch = d[i];
    if (ch === " " || ch === "\t" || ch === "\n" || ch === "\r" || ch === ",") {
      i += 1;
      continue;
    }
    if (/[a-zA-Z]/.test(ch)) {
      cmd = ch;
      argIndex = 0;
      out.push(ch);
      i += 1;
      continue;
    }
    const lower = cmd.toLowerCase();
    const count = PATH_ARGS[lower];
    const at = count ? argIndex % count : 0;
    if (lower === "a" && (at === 3 || at === 4) && (ch === "0" || ch === "1")) {
      out.push(ch);
      argIndex += 1;
      i += 1;
      continue;
    }
    const match = SVG_NUMBER_RE.exec(d.slice(i));
    if (!match) {
      i += 1;
      continue;
    }
    out.push(match[0]);
    argIndex += 1;
    i += match[0].length;
  }
  return out;
}

export function normalizeSvgPath(d) {
  return tokenizeSvgPath(d).join(" ");
}

/** A shape's own `translate(..)scale(..)` as x and y scales and offsets. */
export function parseScaling(transform) {
  let [sx, sy, tx, ty] = [1, 1, 0, 0];
  for (const [, kind, args] of (transform ?? "").matchAll(
    /(translate|scale)\(([^)]*)\)/g,
  )) {
    const [a, b] = args
      .trim()
      .split(/[\s,]+/)
      .map(Number);
    if (kind === "translate") {
      tx += sx * a;
      ty += sy * (b ?? 0);
    } else {
      sx *= a;
      sy *= b ?? a;
    }
  }
  return { sx, sy, tx, ty };
}

/** A path's data with a scaling baked into its numbers. */
export function scaledPath(d, { sx, sy, tx, ty }) {
  const tokens = tokenizeSvgPath(d);
  const out = [];
  let command = "";
  let index = 0;
  for (const token of tokens) {
    if (/[a-z]/i.test(token)) {
      command = token;
      index = 0;
      out.push(token);
      continue;
    }
    const lower = command.toLowerCase();
    const relative = command === lower;
    const count = PATH_ARGS[lower];
    const at = index % count;
    index += 1;
    const value = Number(token);
    let axis;
    if (lower === "h") axis = "x";
    else if (lower === "v") axis = "y";
    else if (lower === "a")
      axis =
        at === 0
          ? "rx"
          : at === 1
            ? "ry"
            : at === 5
              ? "x"
              : at === 6
                ? "y"
                : null;
    else axis = at % 2 === 0 ? "x" : "y";
    const scaled =
      axis === "x"
        ? value * sx + (relative ? 0 : tx)
        : axis === "y"
          ? value * sy + (relative ? 0 : ty)
          : axis === "rx"
            ? value * sx
            : axis === "ry"
              ? value * sy
              : value;
    out.push(String(fixed(scaled)));
  }
  return out.join(" ");
}

/** Every shape in a piece of SVG or JSX, with the translate of the group it sits in. */
export function parseSvgShapes(
  markup,
  { collapsePathWhitespace = false } = {},
) {
  const found = [];
  const groups = [];
  for (const [tag, closing, name, rest] of markup.matchAll(
    /<(\/?)(g|path|rect|circle|polygon)\b([^>]*?)\/?>/g,
  )) {
    if (name === "g") {
      if (closing) groups.pop();
      else if (!tag.endsWith("/>")) groups.push(parseAttributes(rest));
      continue;
    }
    if (closing) continue;
    const own = parseAttributes(rest);
    const inherited = Object.assign({}, ...groups);
    const all = { ...inherited, ...own };
    const translate = groups
      .map((group) =>
        group.transform?.match(/translate\(\s*([-\d.]+)[ ,]+([-\d.]+)\s*\)/),
      )
      .filter(Boolean)
      .reduce(
        ([x, y], match) => [x + number(match[1]), y + number(match[2])],
        [0, 0],
      );
    const d =
      name === "path"
        ? collapsePathWhitespace
          ? all.d.trim().replace(/\s+/g, " ")
          : all.d
        : name === "rect"
          ? rectPath({ ...all, rx: all.rx ?? all.ry })
          : name === "polygon"
            ? `M${all.points.trim().replace(/\s+/g, " L")}Z`
            : circlePath(all);
    found.push({
      d,
      transform: own.transform,
      fill: all.fill,
      stroke: all.stroke,
      strokeWidth: all["stroke-width"] ?? all.strokeWidth,
      opacity: all.opacity ? number(all.opacity, 1) : 1,
      evenOdd: (all.fillRule ?? all["fill-rule"]) === "evenodd",
      translate,
    });
  }
  return found;
}

export function stripSvgDefsAndMasks(svg) {
  return svg
    .replace(/<defs>[\s\S]*?<\/defs>/g, "")
    .replace(/<mask\b[\s\S]*?<\/mask>/g, "")
    .replace(/<g mask=[\s\S]*<\/g>/g, "");
}

export function parseGradients(
  svg,
  {
    colorFn = (text) => (text.startsWith("oklch") ? oklchToHex(text) : text),
    matrixMode = "matrix",
  } = {},
) {
  const found = {};
  for (const [, open, body] of svg.matchAll(
    /<linearGradient\b([^>]*)>([\s\S]*?)<\/linearGradient>/g,
  )) {
    const own = parseAttributes(open);
    const stops = [...body.matchAll(/<stop\b([^>]*?)\/?>/g)].map(([, stop]) => {
      const attrs = parseAttributes(stop);
      return {
        offset: fraction(attrs.offset),
        color: colorFn(attrs["stop-color"]),
        opacity:
          attrs["stop-opacity"] !== undefined
            ? number(attrs["stop-opacity"], 1)
            : 1,
      };
    });
    let start;
    let end;
    if (matrixMode === "verticalTurn") {
      const turned = own.gradientTransform?.startsWith("matrix(0");
      start = turned ? [0.5, 0] : [fraction(own.x1), fraction(own.y1)];
      end = turned ? [0.5, 1] : [fraction(own.x2, 1), fraction(own.y2)];
    } else {
      const rawStart = [fraction(own.x1), fraction(own.y1)];
      const rawEnd = [fraction(own.x2, 1), fraction(own.y2)];
      const matrixMatch = own.gradientTransform?.match(/matrix\(([^)]+)\)/);
      start = rawStart;
      end = rawEnd;
      if (matrixMatch) {
        const [a, b, c, d, e, f] = matrixMatch[1]
          .trim()
          .split(/[\s,]+/)
          .map(Number);
        const apply = ([x, y]) => [
          fixed(a * x + c * y + e),
          fixed(b * x + d * y + f),
        ];
        start = apply(rawStart);
        end = apply(rawEnd);
      }
    }
    found[own.id] = {
      stops,
      start,
      end,
      userSpace: own.gradientUnits === "userSpaceOnUse",
    };
  }
  return found;
}

const SHAPE_PROPS = new Set([
  "d",
  "x",
  "y",
  "width",
  "height",
  "rx",
  "ry",
  "cx",
  "cy",
  "r",
  "x1",
  "y1",
  "x2",
  "y2",
  "points",
]);
const PAINT_PROPS = new Set([
  "fill",
  "stroke",
  "strokeWidth",
  "strokeDasharray",
  "strokeLinecap",
  "strokeLinejoin",
  "fillRule",
  "clipRule",
  "opacity",
  "transform",
]);
const IGNORED_PROPS = new Set([
  "children",
  "className",
  "aria-hidden",
  "xmlns",
]);

export function rootSvg(element, { requireSvg = false } = {}) {
  while (typeof element.type === "function")
    element = element.type(element.props);
  if (requireSvg && element.type !== "svg")
    throw new Error("an icon must draw one <svg>");
  return element;
}

export function solidElement(element, { requireSvg = false } = {}) {
  const svgElement = rootSvg(element, { requireSvg });
  const props = { ...svgElement.props };
  if (props.fill === "none" && props.stroke === "currentColor") {
    props.fill = "currentColor";
    props.stroke = "none";
  }
  return { ...svgElement, props };
}

/**
 * Walks an icon's React element tree and returns each leaf shape with its
 * inherited paint properties and cumulative translate.
 */
export function extractElementShapes(
  element,
  { strict = false, context = "", inherited = {}, found = [] } = {},
) {
  if (element == null || element === false) return found;
  if (Array.isArray(element)) {
    for (const child of element)
      extractElementShapes(child, { strict, context, inherited, found });
    return found;
  }
  const { type, props } = element;
  if (typeof type === "function")
    return extractElementShapes(type(props), {
      strict,
      context,
      inherited,
      found,
    });
  if (typeof type !== "string")
    return extractElementShapes(props.children, {
      strict,
      context,
      inherited,
      found,
    });
  if (strict) {
    for (const key of Object.keys(props)) {
      const known =
        PAINT_PROPS.has(key) ||
        IGNORED_PROPS.has(key) ||
        (type === "svg"
          ? ["viewBox", "width", "height"].includes(key)
          : SHAPE_PROPS.has(key));
      if (!known)
        throw new Error(
          `${context}: the phone's icons ignore ${key} on <${type}>`,
        );
    }
  }
  const translate = [...(inherited.translate ?? [0, 0])];
  if (props.transform) {
    const match = props.transform.match(
      /^translate\(\s*([-\d.]+)[ ,]+([-\d.]+)\s*\)$/,
    );
    if (match) {
      translate[0] += number(match[1]);
      translate[1] += number(match[2]);
    } else if (strict) {
      throw new Error(`${context}: only translate transforms draw`);
    }
  }
  const own = Object.fromEntries(
    Object.entries(props).filter(
      ([key, value]) =>
        PAINT_PROPS.has(key) && key !== "opacity" && value !== undefined,
    ),
  );
  const paint = {
    ...inherited,
    ...own,
    translate,
    opacity: (inherited.opacity ?? 1) * number(props.opacity, 1),
  };
  if (type === "svg" || type === "g")
    return extractElementShapes(props.children, {
      strict,
      context,
      inherited: paint,
      found,
    });
  const d = outline(
    type,
    props,
    strict ? "the phone's icons" : "generate-android-icons",
  );
  found.push({ ...paint, d });
  return found;
}
