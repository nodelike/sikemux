#!/usr/bin/env node
// Generates Compose ImageVector builders for the native Android app from the
// same shared/ui/Icons.tsx, shared/ui/drawnIcons.ts, shared/assets/agent-logos,
// app/assets/icons, and brand/mark sources that scripts/generate-notch-icons.mjs
// consumes.

import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { check, root, typescriptLoader, write } from "./lib/generated.mjs";
import {
  extractElementShapes,
  fixed,
  LINE_VIEWBOX,
  LINE_WIDTH,
  loadAgentBrandColors,
  MARK_LOGO_FILES,
  normalizeColor,
  normalizeSvgPath,
  number,
  parseGradients,
  parseScaling,
  parseSvgShapes,
  parseViewBox,
  rootSvg,
  scaledPath,
  SERVICE_ICON_FILES,
  solidElement,
  stripSvgDefsAndMasks,
} from "./lib/icon-ir.mjs";
import { maskedBlurLayers } from "./lib/svg-mask-blur.mjs";

const iconsPath = resolve(root, "shared/ui/Icons.tsx");
const logosDir = resolve(root, "shared/assets/agent-logos");
const serviceDir = resolve(root, "app/assets/icons");
const brandMarkPath = resolve(root, "brand/mark/mark-white.svg");
const outputPath = resolve(
  root,
  "mobile/android/app/build/generated/icons/com/nodelike/sikemux/design/PhoneIcons.generated.kt",
);

const LOGO_FILES = {
  IconCodex: MARK_LOGO_FILES.codex,
  IconOmp: MARK_LOGO_FILES.omp,
  IconMuse: MARK_LOGO_FILES.muse,
  IconAntigravity: MARK_LOGO_FILES.antigravity,
  IconEmpryo: MARK_LOGO_FILES.empryo,
};

const SERVICE_FILES = {
  IconGithub: SERVICE_ICON_FILES.IconGithub,
  IconBitbucket: SERVICE_ICON_FILES.IconBitbucket,
  IconCloudflare: "cloudflare.svg",
  IconJira: SERVICE_ICON_FILES.IconJira,
  IconGitlab: SERVICE_ICON_FILES.IconGitlab,
  IconForgejo: SERVICE_ICON_FILES.IconForgejo,
  IconGitea: SERVICE_ICON_FILES.IconGitea,
  IconLinear: SERVICE_ICON_FILES.IconLinear,
  IconVercel: SERVICE_ICON_FILES.IconVercel,
  IconSlack: SERVICE_ICON_FILES.IconSlack,
  IconApple: SERVICE_ICON_FILES.IconApple,
  IconGoogleplay: SERVICE_ICON_FILES.IconGoogleplay,
  IconAnthropic: SERVICE_ICON_FILES.IconAnthropic,
  IconGemini: SERVICE_ICON_FILES.IconGemini,
  IconOpenai: SERVICE_ICON_FILES.IconOpenai,
  IconXai: SERVICE_ICON_FILES.IconXai,
};

const AGENT_MARK_PROVIDERS = {
  claude: "IconClaude",
  codex: "IconCodex",
  omp: "IconOmp",
  muse: "IconMuse",
  antigravity: "IconAntigravity",
  empryo: "IconEmpryo",
  pi: "IconPi",
  opencode: "IconOpenCode",
  grok: "IconGrok",
  hermes: "IconHermes",
};

const PHONE_FILLED = new Set(["IconAgent"]);
const BRAND = await loadAgentBrandColors();

const MARK_BRAND_BY_EXPORT = Object.fromEntries(
  Object.entries(AGENT_MARK_PROVIDERS)
    .filter(([provider]) => BRAND[provider])
    .map(([provider, exportName]) => [exportName, BRAND[provider]]),
);

const flt = (value) => `${fixed(value)}f`;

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

function paintedShapes(element) {
  const found = [];
  for (const shape of extractElementShapes(element)) {
    const fill = normalizeColor(shape.fill);
    const stroke = normalizeColor(shape.stroke);
    const hasFill = fill !== null && fill !== "none";
    const hasStroke = stroke !== null && stroke !== "none";
    if (hasFill || hasStroke) {
      found.push({
        d: shape.d,
        fill: hasFill ? fill : null,
        stroke: hasStroke ? stroke : null,
        strokeWidth: hasStroke ? number(shape.strokeWidth, 2) : 0,
        opacity: fixed(shape.opacity),
        evenOdd: shape.fillRule === "evenodd",
        translate: shape.translate,
        gradient: null,
      });
    }
  }
  return found;
}

function svgFileToSpec(svg, defaultBrand = null) {
  const box = parseViewBox(svg.match(/viewBox="([^"]+)"/)?.[1]);
  const svgGradients = parseGradients(svg, { colorFn: normalizeColor });
  const shapes = parseSvgShapes(stripSvgDefsAndMasks(svg), {
    collapsePathWhitespace: true,
  }).map((shape) => {
    const scale = parseScaling(shape.transform);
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
  const shapes = parseSvgShapes(markup, { collapsePathWhitespace: true }).map(
    (shape) => ({
      d: shape.d,
      fill: null,
      stroke: "currentColor",
      strokeWidth: LINE_WIDTH,
      opacity: 1,
      evenOdd: false,
      translate: shape.translate,
      gradient: null,
    }),
  );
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
