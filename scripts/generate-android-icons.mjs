#!/usr/bin/env node
// Generates Compose ImageVector builders for the native Android app from the
// same shared/ui/Icons.tsx, shared/ui/drawnIcons.ts, shared/assets/agent-logos,
// app/assets/icons, and brand/mark sources that scripts/generate-notch-icons.mjs
// consumes.

import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { check, root, typescriptLoader, write } from "./lib/generated.mjs";
import { maskedBlurLayers } from "./lib/svg-mask-blur.mjs";

const iconsPath = resolve(root, "shared/ui/Icons.tsx");
const logosDir = resolve(root, "shared/assets/agent-logos");
const serviceDir = resolve(root, "app/assets/icons");
const brandMarkPath = resolve(root, "brand/mark/mark-white.svg");
const outputPath = resolve(
  root,
  "mobile/android/app/build/generated/icons/com/nodelike/sikemux/design/PhoneIcons.generated.kt",
);

const LINE_VIEWBOX = "0 0 24 24";
const LINE_WIDTH = 2;

const LOGO_FILES = {
  IconCodex: "codex.svg",
  IconOmp: "omp.svg",
  IconMuse: "muse.svg",
  IconAntigravity: "antigravity.svg",
};

const SERVICE_FILES = {
  IconGithub: "github.svg",
  IconBitbucket: "bitbucket.svg",
  IconCloudflare: "cloudflare.svg",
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

const AGENT_MARK_PROVIDERS = {
  claude: "IconClaude",
  codex: "IconCodex",
  omp: "IconOmp",
  muse: "IconMuse",
  antigravity: "IconAntigravity",
  pi: "IconPi",
  opencode: "IconOpenCode",
  grok: "IconGrok",
  hermes: "IconHermes",
};

const PHONE_FILLED = new Set(["IconAgent"]);

const BRAND = Object.fromEntries(
  JSON.parse(
    await readFile(
      resolve(root, "crates/sikemux-core/src/assets/agent-catalog.json"),
      "utf8",
    ),
  ).agents.map((agent) => [agent.type, agent.brand]),
);

const MARK_BRAND_BY_EXPORT = Object.fromEntries(
  Object.entries(AGENT_MARK_PROVIDERS)
    .filter(([provider]) => BRAND[provider])
    .map(([provider, exportName]) => [exportName, BRAND[provider]]),
);

function number(value, fallback = 0) {
  const parsed = Number.parseFloat(value);
  return Number.isFinite(parsed) ? parsed : fallback;
}

function fixed(value) {
  return Number(value.toFixed(4));
}

function flt(value) {
  const v = fixed(value);
  return `${v}f`;
}

function attributes(text) {
  const found = {};
  for (const [, name, quoted, braced] of text.matchAll(
    /([a-zA-Z0-9-]+)=(?:"([^"]*)"|\{([^}]*)\})/g,
  )) {
    found[name] = quoted ?? braced.replace(/^"|"$/g, "");
  }
  return found;
}

function rectPath({ x, y, width, height, rx }) {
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

function circlePath({ cx, cy, r }) {
  const [x, y, radius] = [cx, cy, r].map((value) => number(value));
  return `M${fixed(x - radius)} ${y}a${radius} ${radius} 0 1 0 ${fixed(2 * radius)} 0a${radius} ${radius} 0 1 0 ${fixed(-2 * radius)} 0z`;
}

function oklchToHex(text) {
  const [l, c, h] = text
    .match(/oklch\(([^)]+)\)/)[1]
    .trim()
    .split(/\s+/)
    .map(Number);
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

function normalizeColor(text) {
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

function colorLiteral(hex, opacity = 1) {
  const clean = hex.slice(1);
  if (clean.length === 6) {
    const alpha = Math.round(Math.min(1, Math.max(0, opacity)) * 255)
      .toString(16)
      .padStart(2, "0")
      .toUpperCase();
    return `Color(0x${alpha}${clean.toUpperCase()})`;
  }
  if (clean.length === 8) {
    // SVG #RRGGBBAA -> Compose Color(0xAARRGGBB)
    const rrggbb = clean.slice(0, 6).toUpperCase();
    const baseAlpha = Number.parseInt(clean.slice(6, 8), 16) / 255;
    const aa = Math.round(Math.min(1, Math.max(0, baseAlpha * opacity)) * 255)
      .toString(16)
      .padStart(2, "0")
      .toUpperCase();
    return `Color(0x${aa}${rrggbb})`;
  }
  throw new Error(`generate-android-icons: unsupported color ${hex}`);
}

function fraction(value, fallback = 0) {
  return value?.endsWith("%")
    ? fixed(number(value) / 100)
    : number(value, fallback);
}

function gradients(svg) {
  const found = {};
  for (const [, open, body] of svg.matchAll(
    /<linearGradient\b([^>]*)>([\s\S]*?)<\/linearGradient>/g,
  )) {
    const own = attributes(open);
    const stops = [...body.matchAll(/<stop\b([^>]*?)\/?>/g)].map(([, stop]) => {
      const attrs = attributes(stop);
      return {
        offset: fraction(attrs.offset),
        color: normalizeColor(attrs["stop-color"]),
        opacity:
          attrs["stop-opacity"] !== undefined
            ? number(attrs["stop-opacity"], 1)
            : 1,
      };
    });
    const rawStart = [fraction(own.x1), fraction(own.y1)];
    const rawEnd = [fraction(own.x2, 1), fraction(own.y2)];
    const matrixMatch = own.gradientTransform?.match(/matrix\(([^)]+)\)/);
    let start = rawStart;
    let end = rawEnd;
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
    found[own.id] = {
      stops,
      start,
      end,
      userSpace: own.gradientUnits === "userSpaceOnUse",
    };
  }
  return found;
}

function scaling(transform) {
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

const PATH_ARGS = {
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

const SVG_NUMBER_RE = /^[-+]?(?:\d*\.\d+|\d+\.?)(?:e[-+]?\d+)?/i;

// Tokenizes an SVG path string per the SVG 1.1 path grammar so arc command
// flags (large-arc-flag, sweep-flag) are always emitted as separate 0/1 tokens
// for Android Compose's PathParser.
function tokenizeSvgPath(d) {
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

function normalizeSvgPath(d) {
  return tokenizeSvgPath(d).join(" ");
}

function scaledPath(d, { sx, sy, tx, ty }) {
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

function parseViewBox(text) {
  const values = (text ?? "0 0 24 24")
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

function svgShapes(markup) {
  const found = [];
  const groups = [];
  for (const [tag, closing, name, rest] of markup.matchAll(
    /<(\/?)(g|path|rect|circle|polygon)\b([^>]*?)\/?>/g,
  )) {
    if (name === "g") {
      if (closing) groups.pop();
      else if (!tag.endsWith("/>")) groups.push(attributes(rest));
      continue;
    }
    if (closing) continue;
    const own = attributes(rest);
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
        ? all.d.trim().replace(/\s+/g, " ")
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

function outline(type, props) {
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
      throw new Error(`generate-android-icons: cannot draw <${type}>`);
  }
}

const PAINT_PROPS = new Set([
  "fill",
  "stroke",
  "strokeWidth",
  "strokeLinecap",
  "strokeLinejoin",
  "fillRule",
  "opacity",
  "transform",
]);

function paintedShapes(element, inherited = {}, found = []) {
  if (element == null || element === false) return found;
  if (Array.isArray(element)) {
    for (const child of element) paintedShapes(child, inherited, found);
    return found;
  }
  const { type, props } = element;
  if (typeof type === "function")
    return paintedShapes(type(props), inherited, found);
  if (typeof type !== "string")
    return paintedShapes(props.children, inherited, found);

  const translate = [...(inherited.translate ?? [0, 0])];
  if (props.transform) {
    const match = props.transform.match(
      /^translate\(\s*([-\d.]+)[ ,]+([-\d.]+)\s*\)$/,
    );
    if (match) {
      translate[0] += number(match[1]);
      translate[1] += number(match[2]);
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
    return paintedShapes(props.children, paint, found);

  const d = outline(type, props);
  const fill = normalizeColor(paint.fill);
  const stroke = normalizeColor(paint.stroke);
  const hasFill = fill !== null && fill !== "none";
  const hasStroke = stroke !== null && stroke !== "none";
  if (hasFill || hasStroke) {
    found.push({
      d,
      fill: hasFill ? fill : null,
      stroke: hasStroke ? stroke : null,
      strokeWidth: hasStroke ? number(paint.strokeWidth, 2) : 0,
      opacity: fixed(paint.opacity),
      evenOdd: paint.fillRule === "evenodd",
      translate,
      gradient: null,
    });
  }
  return found;
}

function rootSvg(element) {
  while (typeof element.type === "function")
    element = element.type(element.props);
  return element;
}

function solidElement(element) {
  const svgElement = rootSvg(element);
  const props = { ...svgElement.props };
  if (props.fill === "none" && props.stroke === "currentColor") {
    props.fill = "currentColor";
    props.stroke = "none";
  }
  return { ...svgElement, props };
}

function svgFileToSpec(svg, defaultBrand = null) {
  const box = parseViewBox(svg.match(/viewBox="([^"]+)"/)?.[1]);
  const svgGradients = gradients(svg);
  const unmasked = svg
    .replace(/<defs>[\s\S]*?<\/defs>/g, "")
    .replace(/<mask\b[\s\S]*?<\/mask>/g, "")
    .replace(/<g mask=[\s\S]*<\/g>/g, "");
  const shapes = svgShapes(unmasked).map((shape) => {
    const scale = scaling(shape.transform);
    const d = shape.transform ? scaledPath(shape.d, scale) : shape.d;
    const rawFill = shape.fill;
    let fill = null;
    let gradient = null;
    if (rawFill?.startsWith("url(#")) {
      const id = rawFill.slice(5, -1);
      const grad = svgGradients[id];
      if (grad) {
        if (grad.userSpace) {
          const place = ([x, y]) => [
            fixed(x * scale.sx + scale.tx),
            fixed(y * scale.sy + scale.ty),
          ];
          gradient = {
            stops: grad.stops,
            start: place(grad.start),
            end: place(grad.end),
          };
        } else {
          gradient = {
            stops: grad.stops,
            start: [
              fixed(grad.start[0] * box.width),
              fixed(grad.start[1] * box.height),
            ],
            end: [
              fixed(grad.end[0] * box.width),
              fixed(grad.end[1] * box.height),
            ],
          };
        }
      }
    } else {
      const normalized = normalizeColor(rawFill);
      fill =
        normalized && normalized !== "none"
          ? normalized === "currentColor"
            ? (defaultBrand ?? "currentColor")
            : normalized
          : (defaultBrand ?? "currentColor");
    }
    return {
      d,
      fill,
      stroke: null,
      strokeWidth: 0,
      opacity: fixed(shape.opacity),
      evenOdd: shape.evenOdd,
      translate: shape.translate,
      gradient,
    };
  });
  for (const layer of maskedBlurLayers(svg, normalizeColor)) {
    shapes.push({
      d: layer.d,
      fill: null,
      stroke: null,
      strokeWidth: 0,
      opacity: 1,
      evenOdd: false,
      translate: [0, 0],
      gradient: {
        radial: true,
        stops: layer.stops,
        center: layer.center,
        radius: layer.radius,
      },
    });
  }
  return { box, shapes };
}

function isMulticolorSpec(spec) {
  return spec.shapes.some(
    (s) =>
      s.gradient !== null ||
      (s.fill !== null && s.fill !== "currentColor") ||
      (s.stroke !== null && s.stroke !== "currentColor"),
  );
}

function kotlinPropertyName(exportName) {
  const bare = exportName.startsWith("Icon") ? exportName.slice(4) : exportName;
  return bare[0].toUpperCase() + bare.slice(1);
}

function brushExpr(color, gradient) {
  if (gradient?.radial) {
    const stops = gradient.stops
      .map(
        (s) => `${flt(s.offset)} to ${colorLiteral(s.color, s.opacity ?? 1)}`,
      )
      .join(", ");
    return `Brush.radialGradient(${stops}, center = Offset(${flt(gradient.center[0])}, ${flt(gradient.center[1])}), radius = ${flt(gradient.radius)})`;
  }
  if (gradient) {
    const stops = gradient.stops
      .map(
        (s) => `${flt(s.offset)} to ${colorLiteral(s.color, s.opacity ?? 1)}`,
      )
      .join(", ");
    return `Brush.linearGradient(${stops}, start = Offset(${flt(gradient.start[0])}, ${flt(gradient.start[1])}), end = Offset(${flt(gradient.end[0])}, ${flt(gradient.end[1])}))`;
  }
  if (!color) return null;
  if (color === "currentColor") return "CurrentBrush";
  return `SolidColor(${colorLiteral(color)})`;
}

function emitVectorBuilder(name, spec) {
  const { box, shapes } = spec;
  const bodyLines = [];
  for (const shape of shapes) {
    const tx = fixed(shape.translate[0] - box.x);
    const ty = fixed(shape.translate[1] - box.y);
    const hasOffset = tx !== 0 || ty !== 0;
    const indent = hasOffset ? "                " : "            ";
    const args = [
      `pathData = parsePath(${JSON.stringify(normalizeSvgPath(shape.d))})`,
    ];
    if (shape.evenOdd) args.push("pathFillType = PathFillType.EvenOdd");
    const fill = brushExpr(shape.fill, shape.gradient);
    if (fill) {
      args.push(`fill = ${fill}`);
      if (shape.opacity !== 1) args.push(`fillAlpha = ${flt(shape.opacity)}`);
    }
    const stroke = brushExpr(shape.stroke, null);
    if (stroke) {
      args.push(`stroke = ${stroke}`);
      args.push(`strokeLineWidth = ${flt(shape.strokeWidth)}`);
      args.push("strokeLineCap = StrokeCap.Round");
      args.push("strokeLineJoin = StrokeJoin.Round");
      if (shape.opacity !== 1) args.push(`strokeAlpha = ${flt(shape.opacity)}`);
    }
    const addCall = `${indent}addPath(\n${args.map((a) => `${indent}    ${a},`).join("\n")}\n${indent})`;
    if (hasOffset) {
      bodyLines.push(
        `            addGroup(translationX = ${flt(tx)}, translationY = ${flt(ty)})`,
        addCall,
        "            clearGroup()",
      );
    } else {
      bodyLines.push(addCall);
    }
  }
  return `    val ${name}: ImageVector by lazy {
        ImageVector.Builder(
            name = ${JSON.stringify(name)},
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = ${flt(box.width)},
            viewportHeight = ${flt(box.height)},
        ).apply {
${bodyLines.join("\n")}
        }.build()
    }`;
}

const loader = await typescriptLoader();
const tsIcons = await loader.ssrLoadModule("/shared/ui/Icons.tsx");
const { DRAWN_ICONS } = await loader.ssrLoadModule("/shared/ui/drawnIcons.ts");
await loader.close();

// Touch iconsPath so any missing file fails loudly.
await readFile(iconsPath, "utf8");

const exportNames = Object.entries(tsIcons)
  .filter(
    ([name, fn]) =>
      typeof fn === "function" && (name.startsWith("Icon") || name === "Logo"),
  )
  .map(([name]) => name);

const specsByExport = new Map();
const filledSpecsByExport = new Map();

for (const name of exportNames) {
  if (LOGO_FILES[name]) {
    const svg = await readFile(resolve(logosDir, LOGO_FILES[name]), "utf8");
    specsByExport.set(name, svgFileToSpec(svg));
    continue;
  }
  const el = rootSvg({ type: tsIcons[name], props: { size: 16, percent: 80 } });
  if (el.type !== "svg") continue;
  const box = parseViewBox(el.props.viewBox);
  const shapes = paintedShapes(el).map((shape) => {
    const brandHex = MARK_BRAND_BY_EXPORT[name];
    if (brandHex && shape.fill === "currentColor") {
      return { ...shape, fill: normalizeColor(brandHex) };
    }
    return shape;
  });
  specsByExport.set(name, { box, shapes });
  if (PHONE_FILLED.has(name)) {
    const solid = solidElement(el);
    filledSpecsByExport.set(name, {
      box: parseViewBox(solid.props.viewBox),
      shapes: paintedShapes(solid),
    });
  }
}

for (const [name, file] of Object.entries(SERVICE_FILES)) {
  const svg = await readFile(resolve(serviceDir, file), "utf8");
  specsByExport.set(name, svgFileToSpec(svg));
}

const brandSvg = await readFile(brandMarkPath, "utf8");
const rawBrandSpec = svgFileToSpec(brandSvg, "currentColor");
const brandSpec = {
  ...rawBrandSpec,
  shapes: rawBrandSpec.shapes.map((s) => ({ ...s, fill: "currentColor" })),
};

const drawnSpecs = new Map();
for (const [key, markup] of Object.entries(DRAWN_ICONS)) {
  const shapes = svgShapes(markup).map((shape) => ({
    d: shape.d,
    fill: null,
    stroke: "currentColor",
    strokeWidth: LINE_WIDTH,
    opacity: 1,
    evenOdd: false,
    translate: shape.translate,
    gradient: null,
  }));
  drawnSpecs.set(key, { box: parseViewBox(LINE_VIEWBOX), shapes });
}

const propDecls = [];
const namedCases = [];
const namedFilledCases = [];
const multicolorNames = new Set();
const emittedProps = new Set();

const addProp = (propName, spec) => {
  if (emittedProps.has(propName)) return;
  emittedProps.add(propName);
  propDecls.push(emitVectorBuilder(propName, spec));
};

addProp("Brand", brandSpec);
namedCases.push(`        "Brand" -> Brand`);
namedCases.push(`        "brand" -> Brand`);

for (const [exportName, spec] of specsByExport.entries()) {
  const propName = kotlinPropertyName(exportName);
  addProp(propName, spec);
  namedCases.push(`        ${JSON.stringify(exportName)} -> ${propName}`);
  if (isMulticolorSpec(spec)) {
    multicolorNames.add(exportName);
    multicolorNames.add(propName);
  }
  const filledSpec = filledSpecsByExport.get(exportName);
  if (filledSpec) {
    const filledProp = `${propName}Filled`;
    addProp(filledProp, filledSpec);
    namedFilledCases.push(
      `        ${JSON.stringify(exportName)} -> ${filledProp}`,
    );
  }
}

for (const [key, spec] of drawnSpecs.entries()) {
  const propName = `Drawn${key[0].toUpperCase()}${key.slice(1)}`;
  const existing = kotlinPropertyName(key);
  if (emittedProps.has(existing)) {
    namedCases.push(`        ${JSON.stringify(key)} -> ${existing}`);
  } else {
    addProp(propName, spec);
    namedCases.push(`        ${JSON.stringify(key)} -> ${propName}`);
  }
}

const agentMarkCases = Object.entries(AGENT_MARK_PROVIDERS).map(
  ([provider, exportName]) =>
    `        ${JSON.stringify(provider)} -> ${kotlinPropertyName(exportName)}`,
);

const multicolorSetItems = [...multicolorNames]
  .sort()
  .map((name) => `        ${JSON.stringify(name)},`)
  .join("\n");

const usesGradient = [
  ...specsByExport.values(),
  ...drawnSpecs.values(),
  brandSpec,
].some((spec) => spec.shapes.some((s) => s.gradient !== null));
const usesEvenOdd = [
  ...specsByExport.values(),
  ...drawnSpecs.values(),
  brandSpec,
].some((spec) => spec.shapes.some((s) => s.evenOdd));

const imports = [
  "androidx.compose.runtime.Immutable",
  ...(usesGradient ? ["androidx.compose.ui.geometry.Offset"] : []),
  ...(usesGradient ? ["androidx.compose.ui.graphics.Brush"] : []),
  "androidx.compose.ui.graphics.Color",
  ...(usesEvenOdd ? ["androidx.compose.ui.graphics.PathFillType"] : []),
  "androidx.compose.ui.graphics.SolidColor",
  "androidx.compose.ui.graphics.StrokeCap",
  "androidx.compose.ui.graphics.StrokeJoin",
  "androidx.compose.ui.graphics.vector.ImageVector",
  "androidx.compose.ui.graphics.vector.PathNode",
  "androidx.compose.ui.graphics.vector.PathParser",
  "androidx.compose.ui.unit.dp",
];

const kotlin = `// Generated by scripts/generate-android-icons.mjs from shared/ui/Icons.tsx,
// shared/ui/drawnIcons.ts, shared/assets/agent-logos, app/assets/icons, and
// brand/mark. Do not edit by hand.

package com.nodelike.sikemux.design

${imports.map((imp) => `import ${imp}`).join("\n")}

@Immutable
object PhoneIcons {
    private val CurrentBrush = SolidColor(Color.White)

    private fun parsePath(data: String): List<PathNode> =
        PathParser().parsePathString(data).toNodes()

${propDecls.join("\n\n")}

    /** Lookup by shared/ui/Icons.tsx export name or drawn icon key. */
    fun named(name: String, filled: Boolean = false): ImageVector? {
        if (filled) {
            return when (name) {
${namedFilledCases.map((line) => `        ${line}`).join("\n")}
                else -> named(name, filled = false)
            }
        }
        return when (name) {
${namedCases.join("\n")}
            else -> null
        }
    }

    /** Brand mark for an agent provider type, or null if none is defined. */
    fun agentMark(provider: String): ImageVector? = when (provider) {
${agentMarkCases.join("\n")}
        else -> null
    }

    private val multicolorIcons: Set<String> = setOf(
${multicolorSetItems}
    )

    /** True when an icon carries its own brand colours and must not be tinted. */
    fun isMulticolor(name: String): Boolean = name in multicolorIcons
}
`;

if (!check) {
  await write(outputPath, kotlin);
}
console.log(
  `android-icons: ${emittedProps.size} Compose ImageVectors (${multicolorNames.size / 2} multicolor)`,
);
