#!/usr/bin/env node
// Writes the notch helper's icons, which the phone's share extension draws too,
// from the app's own: the line icons in shared/ui/Icons.tsx and the agent marks
// beside them. The iPhone app builds the notch's file and adds the rest of the
// icons it draws from a second one. Both are build output: the notch's build and
// mobile/ios/scripts/build-core.sh run this first.

import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { root, typescriptLoader, write } from "./lib/generated.mjs";
import {
  extractElementShapes,
  fixed,
  LINE_VIEWBOX,
  LINE_WIDTH,
  loadAgentBrandColors,
  MARK_LOGO_FILES,
  number,
  oklchToHex,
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
const outputPath = resolve(
  root,
  "helpers/notch/Sources/NotchKit/Icons.generated.swift",
);
const phoneOutputPath = resolve(
  root,
  "mobile/ios/Sikemux/UI/PhoneIcons.generated.swift",
);

const LINE_ICONS = {
  plus: "IconPlus",
  phone: "IconPhone",
  folder: "IconFolder",
  file: "IconFile",
  shield: "IconShield",
  shieldBolt: "IconShieldBolt",
  boltFill: "IconBoltFill",
  chevron: "IconChevron",
  check: "IconCheck",
  arrowUp: "IconArrowUp",
  agent: "IconAgent",
  command: "IconCommand",
  stack: "IconStack",
  stash: "IconStash",
  globe: "IconGlobe",
  timer: "IconTimer",
  hourglass: "IconHourglass",
  server: "IconServer",
  gauge: "IconGauge",
  pencil: "IconPencil",
  clock: "IconClock",
  message: "IconMessage",
  window: "IconWindow",
  laptop: "IconLaptop",
};

// Line icons the app fills from its stylesheet rather than from the icon itself.
const FILLED_ICONS = new Set(["agent"]);

const MARK_FUNCTIONS = {
  claude: "IconClaude",
  pi: "IconPi",
  opencode: "IconOpenCode",
  grok: "IconGrok",
  hermes: "IconHermes",
};

const BRAND_MARK = resolve(root, "brand/mark/mark-white.svg");
const BRAND = await loadAgentBrandColors();

const swiftString = (text) => JSON.stringify(text);
const colour = (text) => (text.startsWith("oklch") ? oklchToHex(text) : text);

function viewBox(text) {
  const { x, y, width, height } = parseViewBox(text, "0 0 16 16");
  return `ViewBox(x: ${x}, y: ${y}, width: ${width}, height: ${height})`;
}

function stopLiteral(stop) {
  const opacity =
    stop.opacity !== undefined && stop.opacity !== 1
      ? `, opacity: ${stop.opacity}`
      : "";
  return `.init(offset: ${stop.offset}, hex: ${swiftString(stop.colour ?? stop.color)}${opacity})`;
}

function paint(fill, brand, svgGradients) {
  if (fill?.startsWith("url(#")) {
    const gradient = svgGradients[fill.slice(5, -1)];
    const stops = gradient.stops.map(stopLiteral).join(", ");
    return `.gradient([${stops}], start: (${gradient.start.join(", ")}), end: (${gradient.end.join(", ")}))`;
  }
  if (fill && fill !== "currentColor" && fill !== "none")
    return `.hex(${swiftString(colour(fill))})`;
  return brand ? `.hex(${swiftString(brand)})` : ".current";
}

function shapeLiteral(shape, style, brand, svgGradients) {
  const filled =
    style === "fill" ||
    (shape.fill && shape.fill !== "none" && shape.stroke === "none");
  const kind = filled
    ? `.fill(${paint(shape.fill, brand, svgGradients)})`
    : ".stroke";
  return (
    `IconShape(d: ${swiftString(shape.d)}, style: ${kind}, opacity: ${shape.opacity}, ` +
    `evenOdd: ${shape.evenOdd}, translate: (${shape.translate.join(", ")}))`
  );
}

const source = await readFile(iconsPath, "utf8");
const lines = [];

for (const [key, name] of Object.entries(LINE_ICONS)) {
  const match = source.match(
    new RegExp(
      `export const ${name} = makeSvgIcon\\(\\s*([\\s\\S]*?)\\s*(?:,\\s*(\\{[^{}]*\\}))?\\s*,?\\s*\\);\\n`,
    ),
  );
  if (!match) throw new Error(`shared/ui/Icons.tsx has no ${name}`);
  const options = match[2] ?? "";
  const styles = FILLED_ICONS.has(key)
    ? ["fill"]
    : options.includes('fill: "currentColor"')
      ? ["fill", "stroke"]
      : ["stroke"];
  const body = parseSvgShapes(match[1]).flatMap((shape) =>
    styles.map((style) => {
      const literal = shapeLiteral(shape, style, null, {});
      return `        ${literal.slice(0, -1)}, lineWidth: ${LINE_WIDTH}),`;
    }),
  );
  lines.push(
    `    static let ${key} = IconDef(viewBox: ${viewBox(LINE_VIEWBOX)}, shapes: [\n${body.join("\n")}\n    ])`,
  );
}

const marks = [];
for (const [key, name] of Object.entries(MARK_FUNCTIONS)) {
  const match = source.match(
    new RegExp(
      `export function ${name}\\b[\\s\\S]*?return \\(([\\s\\S]*?)\\);\\n}`,
    ),
  );
  if (!match) throw new Error(`shared/ui/Icons.tsx has no ${name}`);
  const box = match[1].match(/viewBox="([^"]+)"/)?.[1];
  const body = parseSvgShapes(match[1]).map(
    (shape) => `        ${shapeLiteral(shape, "fill", BRAND[key], {})},`,
  );
  marks.push(
    `        case ${swiftString(key)}: return IconDef(viewBox: ${viewBox(box)}, shapes: [\n${body.join("\n")}\n        ])`,
  );
}
for (const [key, file] of Object.entries(MARK_LOGO_FILES)) {
  const svg = await readFile(resolve(logosDir, file), "utf8");
  const box = svg.match(/viewBox="([^"]+)"/)?.[1];
  const {
    x: vx,
    y: vy,
    width: vw,
    height: vh,
  } = parseViewBox(box, "0 0 16 16");
  const svgGradients = parseGradients(svg, {
    colorFn: colour,
    matrixMode: "verticalTurn",
  });
  const body = parseSvgShapes(stripSvgDefsAndMasks(svg)).map(
    (shape) => `        ${shapeLiteral(shape, "fill", null, svgGradients)},`,
  );
  const scale = Math.max(vw, vh) || 1;
  for (const layer of maskedBlurLayers(
    svg,
    (value) => value && colour(value),
  )) {
    const stops = layer.stops.map(stopLiteral).join(", ");
    const cx = fixed((layer.center[0] - vx) / vw);
    const cy = fixed((layer.center[1] - vy) / vh);
    const radius = fixed(layer.radius / scale);
    body.push(
      `        IconShape(d: ${swiftString(layer.d)}, style: .fill(.radial([${stops}], center: (${cx}, ${cy}), radius: ${radius})), opacity: 1, evenOdd: false, translate: (0, 0)),`,
    );
  }
  marks.push(
    `        case ${swiftString(key)}: return IconDef(viewBox: ${viewBox(box)}, shapes: [\n${body.join("\n")}\n        ])`,
  );
}

const brand = await readFile(BRAND_MARK, "utf8");
const brandBody = parseSvgShapes(brand).map(
  (shape) =>
    `        IconShape(d: ${swiftString(shape.d)}, style: .fill(.current), opacity: 1, evenOdd: false, translate: (0, 0)),`,
);
lines.push(
  `    static let brand = IconDef(viewBox: ${viewBox(brand.match(/viewBox="([^"]+)"/)?.[1])}, shapes: [\n${brandBody.join("\n")}\n    ])`,
);

const swift = `// Generated by scripts/generate-notch-icons.mjs from shared/ui/Icons.tsx and
// shared/assets/agent-logos. Do not edit by hand.

enum Icons {
${lines.join("\n")}

    /// The mark of the agent \`provider\`, or nil for one the app has no mark for.
    static func mark(_ provider: String) -> IconDef? {
        switch provider {
${marks.join("\n")}
        default: return nil
        }
    }
}
`;

await write(outputPath, swift);

/** The icons the phone draws, by the name shared/ui/Icons.tsx exports each under. */
const PHONE_ICONS = [
  "Logo",
  "IconActivity",
  "IconAgent",
  "IconAgents",
  "IconArrowDown",
  "IconArrowUp",
  "IconAws",
  "IconBell",
  "IconBoard",
  "IconBook",
  "IconBriefcase",
  "IconBolt",
  "IconCamera",
  "IconCaptions",
  "IconCheck",
  "IconChevron",
  "IconCircleAlert",
  "IconCircleCheck",
  "IconClaude",
  "IconClick",
  "IconClock",
  "IconClose",
  "IconCode",
  "IconCodex",
  "IconCommit",
  "IconCommand",
  "IconCopy",
  "IconCube",
  "IconDashboard",
  "IconDownload",
  "IconEmpryo",
  "IconExternal",
  "IconEye",
  "IconFile",
  "IconFilePlus",
  "IconFolder",
  "IconFlask",
  "IconGauge",
  "IconGit",
  "IconGlobe",
  "IconGrok",
  "IconHermes",
  "IconHighlighter",
  "IconHistory",
  "IconHome",
  "IconHomeButton",
  "IconHourglass",
  "IconImage",
  "IconInbox",
  "IconInfo",
  "IconKey",
  "IconIssue",
  "IconKeyboard",
  "IconLink",
  "IconLock",
  "IconLogLines",
  "IconLogOut",
  "IconMail",
  "IconMenu",
  "IconMerge",
  "IconMessage",
  "IconMic",
  "IconMicOff",
  "IconMore",
  "IconMonitor",
  "IconMoreVertical",
  "IconMouse",
  "IconMove",
  "IconMuse",
  "IconNetwork",
  "IconOmp",
  "IconOpenCode",
  "IconPanel",
  "IconPencil",
  "IconPhone",
  "IconPi",
  "IconPinch",
  "IconPlug",
  "IconPlus",
  "IconPointer",
  "IconPower",
  "IconPresentation",
  "IconPullRequest",
  "IconPuzzle",
  "IconQr",
  "IconPush",
  "IconRecord",
  "IconRefresh",
  "IconReply",
  "IconRestore",
  "IconResize",
  "IconRocket",
  "IconRotate",
  "IconRun",
  "IconRundeck",
  "IconSearch",
  "IconServer",
  "IconSettings",
  "IconShare",
  "IconShield",
  "IconShieldBolt",
  "IconShieldCheck",
  "IconSparkle",
  "IconSquarePlus",
  "IconStack",
  "IconStatus",
  "IconSteps",
  "IconStop",
  "IconSwap",
  "IconSwipe",
  "IconTabs",
  "IconTap",
  "IconTerminal",
  "IconText",
  "IconTimer",
  "IconTouchPath",
  "IconTrash",
  "IconUnlink",
  "IconUpload",
  "IconUser",
  "IconVideo",
  "IconWarning",
  "IconWaterfall",
  "IconWindow",
  "IconWorkflow",
  "IconWrench",
];

/** Line icons the phone also paints solid, as the `filled` of its RN `Icon` did. */
const PHONE_FILLED = new Set(["IconAgent"]);

const MARK_NAMES = {
  ...Object.fromEntries(
    Object.entries(MARK_FUNCTIONS).map(([key, name]) => [name, key]),
  ),
  IconCodex: "codex",
  IconOmp: "omp",
  IconMuse: "muse",
  IconAntigravity: "antigravity",
  IconEmpryo: "empryo",
};

function paintedShapes(element, context) {
  const found = [];
  for (const shape of extractElementShapes(element, {
    strict: true,
    context,
  })) {
    if (shape.fill === undefined)
      throw new Error(`${context}: a shape has no fill; give it one`);
    if (shape.fill !== "none") found.push({ ...shape, style: "fill" });
    if (shape.stroke && shape.stroke !== "none") {
      if (shape.stroke !== "currentColor")
        throw new Error(
          `${context}: strokes are drawn only in the current colour`,
        );
      for (const end of [shape.strokeLinecap, shape.strokeLinejoin])
        if (end && end !== "round")
          throw new Error(
            `${context}: strokes are drawn only with round ends and joins`,
          );
      found.push({ ...shape, style: "stroke" });
    }
  }
  return found;
}

function phoneShapeLiteral(shape) {
  const style =
    shape.style === "fill"
      ? `.fill(${paint(shape.fill, null, {})})`
      : ".stroke";
  const width = number(shape.strokeWidth, 1.4);
  const dash = shape.strokeDasharray
    ? String(shape.strokeDasharray)
        .trim()
        .split(/[\s,]+/)
        .map((value) => number(value))
    : [];
  const extra =
    (shape.style === "stroke" && width !== 1.4 ? `, lineWidth: ${width}` : "") +
    (shape.style === "stroke" && dash.length
      ? `, dash: [${dash.join(", ")}]`
      : "");
  return (
    `IconShape(d: ${swiftString(shape.d)}, style: ${style}, opacity: ${fixed(shape.opacity)}, ` +
    `evenOdd: ${shape.fillRule === "evenodd"}, translate: (${shape.translate.join(", ")})${extra})`
  );
}

function phoneDef(key, element, context) {
  const svgElement = rootSvg(element, { requireSvg: true });
  const body = paintedShapes(svgElement, context).map(
    (shape) => `        ${phoneShapeLiteral(shape)},`,
  );
  return `    static let ${key} = IconDef(viewBox: ${viewBox(svgElement.props.viewBox)}, shapes: [\n${body.join("\n")}\n    ])`;
}

function swiftName(name) {
  const bare = name.replace(/^Icon/, "");
  return bare[0].toLowerCase() + bare.slice(1);
}

const loader = await typescriptLoader();
const tsIcons = await loader.ssrLoadModule("/shared/ui/Icons.tsx");
const { DRAWN_ICONS } = await loader.ssrLoadModule("/shared/ui/drawnIcons.ts");
await loader.close();

const notchNames = Object.fromEntries(
  Object.entries(LINE_ICONS).map(([key, name]) => [name, key]),
);
const phoneLines = [];
const named = [];
const namedFilled = [];

for (const name of PHONE_ICONS) {
  if (MARK_NAMES[name]) {
    named.push(
      `        case ${swiftString(name)}: return mark(${swiftString(MARK_NAMES[name])})`,
    );
    continue;
  }
  const component = tsIcons[name];
  if (typeof component !== "function")
    throw new Error(`shared/ui/Icons.tsx has no ${name}`);
  const element = { type: component, props: { size: 16 } };
  const notchKey = notchNames[name];
  const filledByNotch = notchKey && FILLED_ICONS.has(notchKey);
  let key = notchKey;
  if (!notchKey || filledByNotch) {
    key = filledByNotch ? `${notchKey}Line` : swiftName(name);
    phoneLines.push(phoneDef(key, element, name));
  }
  named.push(`        case ${swiftString(name)}: return ${key}`);
  if (PHONE_FILLED.has(name)) {
    const filledKey = filledByNotch ? notchKey : `${key}Filled`;
    if (!filledByNotch)
      phoneLines.push(
        phoneDef(filledKey, solidElement(element, { requireSvg: true }), name),
      );
    namedFilled.push(`        case ${swiftString(name)}: return ${filledKey}`);
  }
}

for (const [name, markup] of Object.entries(DRAWN_ICONS)) {
  if (LINE_ICONS[name]) {
    named.push(`        case ${swiftString(name)}: return ${name}`);
    continue;
  }
  const element = {
    type: "svg",
    props: {
      viewBox: LINE_VIEWBOX,
      fill: "none",
      stroke: "currentColor",
      strokeWidth: LINE_WIDTH,
      children: parseSvgShapes(markup).map((shape) => ({
        type: "path",
        props: { d: shape.d },
      })),
    },
  };
  phoneLines.push(phoneDef(name, element, name));
  named.push(`        case ${swiftString(name)}: return ${name}`);
}

for (const [name, file] of Object.entries(SERVICE_ICON_FILES)) {
  const svg = await readFile(resolve(serviceDir, file), "utf8");
  const box = svg.match(/viewBox="([^"]+)"/)?.[1];
  const { width, height } = parseViewBox(box);
  const svgGradients = parseGradients(svg, {
    colorFn: colour,
    matrixMode: "verticalTurn",
  });
  const body = parseSvgShapes(svg.replace(/<defs>[\s\S]*?<\/defs>/, "")).map(
    (shape) => {
      const scale = parseScaling(shape.transform);
      const id = shape.fill?.startsWith("url(#")
        ? shape.fill.slice(5, -1)
        : null;
      const gradient = id ? svgGradients[id] : null;
      const own = { ...svgGradients };
      if (gradient?.userSpace) {
        const place = ([x, y]) => [
          fixed((x * scale.sx + scale.tx) / width),
          fixed((y * scale.sy + scale.ty) / height),
        ];
        own[id] = {
          ...gradient,
          start: place(gradient.start),
          end: place(gradient.end),
        };
      }
      const baked = {
        ...shape,
        d: shape.transform ? scaledPath(shape.d, scale) : shape.d,
      };
      return `        ${shapeLiteral(baked, "fill", null, own)},`;
    },
  );
  const key = swiftName(name);
  phoneLines.push(
    `    static let ${key} = IconDef(viewBox: ${viewBox(box)}, shapes: [\n${body.join("\n")}\n    ])`,
  );
  named.push(`        case ${swiftString(name)}: return ${key}`);
}

const phoneSwift = `// Generated by scripts/generate-notch-icons.mjs from shared/ui/Icons.tsx and
// shared/ui/drawnIcons.ts, and app/assets/icons for the services' marks. Do not
// edit by hand.

extension Icons {
${phoneLines.join("\n")}

    /// The icon shared/ui/Icons.tsx exports as \`name\`, or one of the phone's own
    /// drawn icons by its key; \`filled\` asks for the solid version of a line icon.
    static func named(_ name: String, filled: Bool = false) -> IconDef? {
        if filled {
            switch name {
${namedFilled.map((line) => `    ${line}`).join("\n")}
            default: return nil
            }
        }
        switch name {
${named.join("\n")}
        default: return nil
        }
    }
}
`;

await write(phoneOutputPath, phoneSwift);
