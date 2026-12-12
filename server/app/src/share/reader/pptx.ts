// Reads a PowerPoint deck: every slide's shapes, text and pictures, with what its layout, master
// and theme leave unsaid filled in. Ported from the Mac app's app/src/editor/deck/pptx.rs.
import { readRels, type Rel, Zip } from "./zip.ts";

const POINT = 12700;
const PLAIN_SIZE = 18;
const PLAIN_INSET: Inset = [7.2, 3.6, 7.2, 3.6];
const MOST_PICTURE = 48 << 20;
const REL_NS =
  "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

export interface Rgba {
  r: number;
  g: number;
  b: number;
  a: number;
}
type Inset = [number, number, number, number];

export type Paint =
  | { kind: "solid"; color: Rgba }
  | { kind: "fade"; angle: number; from: Rgba; to: Rgba }
  | { kind: "picture"; url: string };

export interface Frame {
  x: number;
  y: number;
  w: number;
  h: number;
}

export type Step =
  | ["M", number, number]
  | ["L", number, number]
  | ["C", number, number, number, number, number, number]
  | ["Z"];

export type Form =
  | { kind: "box"; round: number }
  | { kind: "outline"; steps: Step[] }
  | { kind: "line"; rises: boolean }
  | { kind: "picture"; url: string; crop: Inset; round: number }
  | { kind: "table"; table: Table };

export interface Ink {
  color: Rgba;
  bold: boolean;
  italic: boolean;
  underline: boolean;
}

export interface Paragraph {
  text: string;
  runs: { text: string; ink: Ink }[];
  font?: string;
  size: number;
  align: "left" | "center" | "right";
  bullet?: string;
  bulletColor?: Rgba;
  margin: number;
  hang: number;
  leading: number;
  before: number;
}

export interface TextBox {
  paragraphs: Paragraph[];
  anchor: "top" | "middle" | "bottom";
  inset: Inset;
  wraps: boolean;
}

export interface Shape {
  frame: Frame;
  form: Form;
  fill?: Paint;
  line?: { color: Rgba; width: number };
  text?: TextBox;
}

export interface Table {
  columns: number[];
  rows: {
    height: number;
    cells: { span: number; fill?: Paint; text?: TextBox }[];
  }[];
  rule: Rgba;
}

export interface Slide {
  title?: string;
  ground: Paint;
  ink: Rgba;
  shapes: Shape[];
}

export interface Deck {
  size: [number, number];
  slides: Slide[];
}

const rgb = (hex: number): Rgba => ({
  r: ((hex >> 16) & 255) / 255,
  g: ((hex >> 8) & 255) / 255,
  b: (hex & 255) / 255,
  a: 1,
});

function kids(node: Element): Element[] {
  return Array.from(node.children);
}
function child(node: Element | undefined, name: string): Element | undefined {
  if (!node) return undefined;
  for (const el of Array.from(node.children))
    if (el.localName === name) return el;
  return undefined;
}
function all(node: Element | undefined, name: string): Element[] {
  return node ? kids(node).filter((el) => el.localName === name) : [];
}
function at(node: Element | undefined, path: string[]): Element | undefined {
  let current = node;
  for (const name of path) current = child(current, name);
  return current;
}
function attr(node: Element | undefined, name: string): string | undefined {
  return node?.getAttribute(name) ?? undefined;
}
function num(node: Element | undefined, name: string): number | undefined {
  const said = attr(node, name);
  if (said === undefined) return undefined;
  const value = Number(said);
  return Number.isFinite(value) ? value : undefined;
}
function is(node: Element | undefined, name: string): boolean {
  const said = attr(node, name);
  return said === "1" || said === "true";
}
function linked(node: Element | undefined, name: string): string | undefined {
  return node?.getAttributeNS(REL_NS, name) ?? attr(node, `r:${name}`);
}

function hex(said: string | undefined): Rgba | undefined {
  if (!said || !/^[0-9a-f]{6}$/i.test(said)) return undefined;
  return rgb(parseInt(said, 16));
}

function toHsl({ r, g, b }: Rgba): [number, number, number] {
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const l = (max + min) / 2;
  if (max === min) return [0, 0, l];
  const d = max - min;
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  const h =
    max === r
      ? (g - b) / d + (g < b ? 6 : 0)
      : max === g
        ? (b - r) / d + 2
        : (r - g) / d + 4;
  return [h / 6, s, l];
}

function fromHsl(h: number, s: number, l: number, a: number): Rgba {
  if (s === 0) return { r: l, g: l, b: l, a };
  const q = l < 0.5 ? l * (1 + s) : l + s - l * s;
  const p = 2 * l - q;
  const hue = (t: number) => {
    if (t < 0) t += 1;
    if (t > 1) t -= 1;
    if (t < 1 / 6) return p + (q - p) * 6 * t;
    if (t < 1 / 2) return q;
    if (t < 2 / 3) return p + (q - p) * (2 / 3 - t) * 6;
    return p;
  };
  return { r: hue(h + 1 / 3), g: hue(h), b: hue(h - 1 / 3), a };
}

function adjusted(base: Rgba, said: Element): Rgba {
  let color = { ...base };
  for (const change of kids(said)) {
    const share = (num(change, "val") ?? 100_000) / 100_000;
    const toward = (end: number) => ({
      r: color.r * share + end * (1 - share),
      g: color.g * share + end * (1 - share),
      b: color.b * share + end * (1 - share),
      a: color.a,
    });
    switch (change.localName) {
      case "alpha":
        color.a *= share;
        break;
      case "tint":
        color = toward(1);
        break;
      case "shade":
        color = toward(0);
        break;
      case "lumMod":
      case "lumOff": {
        const [h, s, l] = toHsl(color);
        const light = change.localName === "lumMod" ? l * share : l + share;
        color = fromHsl(h, s, Math.min(1, Math.max(0, light)), color.a);
        break;
      }
    }
  }
  return color;
}

const PRESET: Record<string, number> = {
  black: 0x000000,
  white: 0xffffff,
  red: 0xff0000,
  green: 0x008000,
  blue: 0x0000ff,
  yellow: 0xffff00,
  gray: 0x808080,
  grey: 0x808080,
};

type Links = Map<string, Rel & { kind: string }>;

class Theme {
  colors = new Map<string, Rgba>();
  major = "";
  minor = "";

  constructor(theme?: Document | null, map?: Element) {
    const scheme =
      theme && at(theme.documentElement, ["themeElements", "clrScheme"]);
    for (const slot of scheme ? kids(scheme) : []) {
      const first = slot.children[0];
      const color = hex(attr(first, "lastClr") ?? attr(first, "val"));
      if (color) this.colors.set(slot.localName, color);
    }
    for (const [name, slot] of [
      ["bg1", "lt1"],
      ["tx1", "dk1"],
      ["bg2", "lt2"],
      ["tx2", "dk2"],
    ] as const) {
      const color = this.colors.get(attr(map, name) ?? slot);
      if (color) this.colors.set(name, color);
    }
    const font = (which: string) =>
      attr(
        theme
          ? at(theme.documentElement, [
              "themeElements",
              "fontScheme",
              which,
              "latin",
            ])
          : undefined,
        "typeface",
      ) ?? "";
    this.major = font("majorFont");
    this.minor = font("minorFont");
  }

  named(name: string) {
    return this.colors.get(name);
  }

  ink() {
    return this.named("tx1") ?? rgb(0);
  }

  color(holder: Element | undefined, standIn?: Rgba): Rgba | undefined {
    for (const said of holder ? kids(holder) : []) {
      let base: Rgba | undefined;
      switch (said.localName) {
        case "srgbClr":
          base = hex(attr(said, "val"));
          break;
        case "sysClr":
          base = hex(attr(said, "lastClr"));
          break;
        case "schemeClr": {
          const name = attr(said, "val");
          base =
            name === "phClr" ? standIn : name ? this.named(name) : undefined;
          break;
        }
        case "prstClr": {
          const preset = PRESET[attr(said, "val") ?? ""];
          base = preset === undefined ? undefined : rgb(preset);
          break;
        }
        case "scrgbClr": {
          const [r, g, b] = ["r", "g", "b"].map((c) => num(said, c));
          base =
            r === undefined || g === undefined || b === undefined
              ? undefined
              : { r: r / 100_000, g: g / 100_000, b: b / 100_000, a: 1 };
          break;
        }
      }
      if (base) return adjusted(base, said);
    }
    return undefined;
  }

  font(named: string): string | undefined {
    const family = named.startsWith("+mj-")
      ? this.major
      : named.startsWith("+mn-")
        ? this.minor
        : named;
    return family || undefined;
  }
}

class Level {
  size?: number;
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  capitals?: boolean;
  color?: Rgba;
  font?: string;
  align?: Paragraph["align"];
  margin?: number;
  hang?: number;
  bullet?:
    { kind: "none" } | { kind: "mark"; mark: string } | { kind: "number" };
  leading?: number;
  before?: [number, boolean];

  /** This level with whatever `over` says laid over it. */
  under(over: Level): Level {
    const out = new Level();
    for (const key of Object.keys(this) as (keyof Level)[])
      (out as unknown as Record<string, unknown>)[key] = this[key];
    for (const key of Object.keys(over) as (keyof Level)[])
      if (over[key] !== undefined)
        (out as unknown as Record<string, unknown>)[key] = over[key];
    return out;
  }

  static ofParagraph(said: Element, theme: Theme): Level {
    let level = new Level();
    const align = attr(said, "algn");
    if (align)
      level.align =
        align === "ctr" ? "center" : align === "r" ? "right" : "left";
    const margin = num(said, "marL");
    if (margin !== undefined) level.margin = margin / POINT;
    const indent = num(said, "indent");
    if (indent !== undefined) level.hang = -indent / POINT;
    const leading = num(at(said, ["lnSpc", "spcPct"]), "val");
    if (leading !== undefined) level.leading = leading / 100_000;
    const before = child(said, "spcBef");
    if (before) {
      const points = num(child(before, "spcPts"), "val");
      const share = num(child(before, "spcPct"), "val");
      if (points !== undefined) level.before = [points / 100, false];
      else if (share !== undefined) level.before = [share / 100_000, true];
    }
    const typeface = attr(child(said, "buFont"), "typeface");
    const symbols = Boolean(
      typeface && (typeface.startsWith("Wingdings") || typeface === "Symbol"),
    );
    for (const bu of kids(said)) {
      if (bu.localName === "buNone") level.bullet = { kind: "none" };
      else if (bu.localName === "buAutoNum") level.bullet = { kind: "number" };
      else if (bu.localName === "buChar") {
        const mark = attr(bu, "char") ?? "•";
        const first = mark.charCodeAt(0);
        let drawn = mark;
        if (symbols && mark[0] === "ü") drawn = "✓";
        else if (symbols && mark[0] === "§") drawn = "▪";
        else if (symbols && mark[0] === "Ø") drawn = "➢";
        else if (symbols || (first >= 0xe000 && first <= 0xf8ff)) drawn = "•";
        level.bullet = { kind: "mark", mark: drawn };
      } else continue;
      break;
    }
    const run = child(said, "defRPr");
    if (run) level = level.under(Level.ofRun(run, theme));
    return level;
  }

  static ofRun(said: Element, theme: Theme): Level {
    const level = new Level();
    const size = num(said, "sz");
    if (size !== undefined) level.size = size / 100;
    if (attr(said, "b") !== undefined) level.bold = is(said, "b");
    if (attr(said, "i") !== undefined) level.italic = is(said, "i");
    const underline = attr(said, "u");
    if (underline !== undefined) level.underline = underline !== "none";
    const capitals = attr(said, "cap");
    if (capitals !== undefined) level.capitals = capitals === "all";
    const color = theme.color(child(said, "solidFill"));
    if (color) level.color = color;
    const typeface = attr(child(said, "latin"), "typeface");
    const font = typeface ? theme.font(typeface) : undefined;
    if (font) level.font = font;
    return level;
  }

  static list(
    said: Element | undefined,
    theme: Theme,
    under: Level[],
  ): Level[] {
    const levels = [...under];
    for (const depth of said ? kids(said) : []) {
      const match = /^lvl(\d)pPr$/.exec(depth.localName);
      const index = match ? Number(match[1]) - 1 : -1;
      if (index >= 0 && index < 9)
        levels[index] = levels[index].under(Level.ofParagraph(depth, theme));
    }
    return levels;
  }
}

const unsaid = (): Level[] => Array.from({ length: 9 }, () => new Level());

interface Sits {
  anchor?: TextBox["anchor"];
  inset: (number | undefined)[];
  wraps?: boolean;
  shrunk?: number;
}

const noSits = (): Sits => ({
  inset: [undefined, undefined, undefined, undefined],
});

function readSits(body: Element | undefined): Sits {
  const said = child(body, "bodyPr");
  if (!said) return noSits();
  const inset = (name: string) => {
    const value = num(said, name);
    return value === undefined ? undefined : value / POINT;
  };
  const anchor = attr(said, "anchor");
  const wrap = attr(said, "wrap");
  const fit = child(said, "normAutofit");
  return {
    anchor: anchor
      ? anchor === "ctr"
        ? "middle"
        : anchor === "b"
          ? "bottom"
          : "top"
      : undefined,
    inset: [inset("lIns"), inset("tIns"), inset("rIns"), inset("bIns")],
    wraps: wrap === undefined ? undefined : wrap !== "none",
    shrunk: fit ? (num(fit, "fontScale") ?? 100_000) / 100_000 : undefined,
  };
}

function sitsUnder(self: Sits, over: Sits): Sits {
  return {
    anchor: over.anchor ?? self.anchor,
    inset: self.inset.map((inset, i) => over.inset[i] ?? inset),
    wraps: over.wraps ?? self.wraps,
    shrunk: over.shrunk ?? self.shrunk,
  };
}

interface Holder {
  kind: string;
  idx?: number;
  frame?: Frame;
  levels: Level[];
  sits: Sits;
}

function held(shape: Element): { kind?: string; idx?: number } | undefined {
  const named = kids(shape).find((el) => el.localName.startsWith("nv"));
  const ph = at(named, ["nvPr", "ph"]);
  if (!ph) return undefined;
  const idx = attr(ph, "idx");
  return {
    kind: attr(ph, "type"),
    idx: idx === undefined ? undefined : Number(idx),
  };
}

function family(kind: string): string {
  if (kind === "title" || kind === "ctrTitle") return "title";
  if (["dt", "ftr", "sldNum", "hdr"].includes(kind)) return kind;
  return "body";
}

interface Master {
  theme: Theme;
  ground?: Paint;
  title: Level[];
  body: Level[];
  other: Level[];
  plain: Level[];
  holders: Holder[];
  shapes: Shape[];
}

interface Layout {
  master: Master;
  ground?: Paint;
  holders: Holder[];
  shapes: Shape[];
  showsMaster: boolean;
}

function layoutHolder(
  layout: Layout,
  kind?: string,
  idx?: number,
): Holder | undefined {
  return (
    (idx !== undefined
      ? layout.holders.find((h) => h.idx === idx)
      : undefined) ??
    (kind ? layout.holders.find((h) => h.kind === kind) : undefined)
  );
}

function masterStyle(master: Master, kind: string): Level[] {
  const f = family(kind);
  return f === "title"
    ? master.title
    : f === "body"
      ? master.body
      : master.other;
}

interface Scale {
  left: number;
  top: number;
  wide: number;
  tall: number;
}
const WHOLE_SLIDE: Scale = {
  left: 0,
  top: 0,
  wide: 1 / POINT,
  tall: 1 / POINT,
};

function placed(
  said: Element | undefined,
  scale: Scale,
): [Frame, boolean, boolean] | undefined {
  const from = child(said, "off");
  const size = child(said, "ext");
  const [x, y, cx, cy] = [
    num(from, "x"),
    num(from, "y"),
    num(size, "cx"),
    num(size, "cy"),
  ];
  if (
    x === undefined ||
    y === undefined ||
    cx === undefined ||
    cy === undefined
  )
    return undefined;
  let frame = {
    x: scale.left + x * scale.wide,
    y: scale.top + y * scale.tall,
    w: cx * scale.wide,
    h: cy * scale.tall,
  };
  const turned = ((((num(said, "rot") ?? 0) / 60_000) % 180) + 180) % 180;
  if (turned >= 45 && turned < 135) {
    const across = frame.x + frame.w / 2;
    const down = frame.y + frame.h / 2;
    frame = {
      x: across - frame.h / 2,
      y: down - frame.w / 2,
      w: frame.h,
      h: frame.w,
    };
  }
  return [frame, is(said, "flipH"), is(said, "flipV")];
}

const BEND = 0.2239;
const OUTLINES: Record<string, Step[]> = {
  ellipse: [
    ["M", 0.5, 0],
    ["C", 1 - BEND, 0, 1, BEND, 1, 0.5],
    ["C", 1, 1 - BEND, 1 - BEND, 1, 0.5, 1],
    ["C", BEND, 1, 0, 1 - BEND, 0, 0.5],
    ["C", 0, BEND, BEND, 0, 0.5, 0],
  ],
  triangle: [
    ["M", 0.5, 0],
    ["L", 1, 1],
    ["L", 0, 1],
  ],
  rtTriangle: [
    ["M", 0, 0],
    ["L", 1, 1],
    ["L", 0, 1],
  ],
  diamond: [
    ["M", 0.5, 0],
    ["L", 1, 0.5],
    ["L", 0.5, 1],
    ["L", 0, 0.5],
  ],
  parallelogram: [
    ["M", 0.25, 0],
    ["L", 1, 0],
    ["L", 0.75, 1],
    ["L", 0, 1],
  ],
  trapezoid: [
    ["M", 0.25, 0],
    ["L", 0.75, 0],
    ["L", 1, 1],
    ["L", 0, 1],
  ],
  hexagon: [
    ["M", 0.25, 0],
    ["L", 0.75, 0],
    ["L", 1, 0.5],
    ["L", 0.75, 1],
    ["L", 0.25, 1],
    ["L", 0, 0.5],
  ],
  homePlate: [
    ["M", 0, 0],
    ["L", 0.75, 0],
    ["L", 1, 0.5],
    ["L", 0.75, 1],
    ["L", 0, 1],
  ],
  chevron: [
    ["M", 0, 0],
    ["L", 0.75, 0],
    ["L", 1, 0.5],
    ["L", 0.75, 1],
    ["L", 0, 1],
    ["L", 0.25, 0.5],
  ],
  rightArrow: [
    ["M", 0, 0.25],
    ["L", 0.6, 0.25],
    ["L", 0.6, 0],
    ["L", 1, 0.5],
    ["L", 0.6, 1],
    ["L", 0.6, 0.75],
    ["L", 0, 0.75],
  ],
  leftArrow: [
    ["M", 1, 0.25],
    ["L", 0.4, 0.25],
    ["L", 0.4, 0],
    ["L", 0, 0.5],
    ["L", 0.4, 1],
    ["L", 0.4, 0.75],
    ["L", 1, 0.75],
  ],
  downArrow: [
    ["M", 0.25, 0],
    ["L", 0.75, 0],
    ["L", 0.75, 0.6],
    ["L", 1, 0.6],
    ["L", 0.5, 1],
    ["L", 0, 0.6],
    ["L", 0.25, 0.6],
  ],
  upArrow: [
    ["M", 0.25, 1],
    ["L", 0.75, 1],
    ["L", 0.75, 0.4],
    ["L", 1, 0.4],
    ["L", 0.5, 0],
    ["L", 0, 0.4],
    ["L", 0.25, 0.4],
  ],
};

function drawnOutline(
  said: Element,
  wide: number,
  tall: number,
): Step[] | undefined {
  const path = at(said, ["pathLst", "path"]);
  if (!path) return undefined;
  const w = num(path, "w") || wide;
  const h = num(path, "h") || tall;
  if (w <= 0 || h <= 0) return undefined;
  const steps: Step[] = [];
  let last: [number, number] = [0, 0];
  for (const step of kids(path)) {
    const points = all(step, "pt").map((pt): [number, number] => [
      (num(pt, "x") ?? 0) / w,
      (num(pt, "y") ?? 0) / h,
    ]);
    const name = step.localName;
    if (name === "moveTo" && points.length === 1)
      steps.push(["M", ...points[0]]);
    else if (name === "lnTo" && points.length === 1)
      steps.push(["L", ...points[0]]);
    else if (name === "cubicBezTo" && points.length === 3)
      steps.push(["C", ...points[0], ...points[1], ...points[2]]);
    else if (name === "quadBezTo" && points.length === 2) {
      const [bend, to] = points as [[number, number], [number, number]];
      const toward = (from: number, b: number) => from + ((b - from) * 2) / 3;
      steps.push([
        "C",
        toward(last[0], bend[0]),
        toward(last[1], bend[1]),
        toward(to[0], bend[0]),
        toward(to[1], bend[1]),
        to[0],
        to[1],
      ]);
    } else if (name === "close") steps.push(["Z"]);
    else return undefined;
    if (points.length) last = points[points.length - 1];
  }
  return steps.length ? steps : undefined;
}

const PICTURE_TYPES: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  bmp: "image/bmp",
  webp: "image/webp",
  tif: "image/tiff",
  tiff: "image/tiff",
};

class Reading {
  zip: Zip;
  plain?: Element;
  layouts = new Map<string, Promise<Layout | undefined>>();
  masters = new Map<string, Promise<Master | undefined>>();
  pictures = new Map<string, Promise<string | undefined>>();
  urls: string[] = [];

  constructor(zip: Zip) {
    this.zip = zip;
  }

  async links(part: string): Promise<Links> {
    const rels = await readRels(this.zip, part);
    return new Map(
      rels.map((rel) => [
        rel.id,
        { ...rel, kind: rel.type.split("/").pop() ?? "" },
      ]),
    );
  }

  picture(part: string): Promise<string | undefined> {
    let found = this.pictures.get(part);
    if (!found) {
      found = (async () => {
        const type = PICTURE_TYPES[part.split(".").pop()?.toLowerCase() ?? ""];
        const entry = this.zip.entries.get(part);
        if (!type || !entry || entry.size > MOST_PICTURE) return undefined;
        const bytes = await this.zip.read(part);
        if (!bytes) return undefined;
        const url = URL.createObjectURL(
          new Blob([bytes as Uint8Array<ArrayBuffer>], { type }),
        );
        this.urls.push(url);
        return url;
      })();
      this.pictures.set(part, found);
    }
    return found;
  }

  layout(part: string) {
    let read = this.layouts.get(part);
    if (!read) {
      read = this.readLayout(part).catch(() => undefined);
      this.layouts.set(part, read);
    }
    return read;
  }

  master(part: string) {
    let read = this.masters.get(part);
    if (!read) {
      read = this.readMaster(part).catch(() => undefined);
      this.masters.set(part, read);
    }
    return read;
  }

  async readLayout(part: string): Promise<Layout | undefined> {
    const doc = await this.zip.xml(part);
    if (!doc) return undefined;
    const root = doc.documentElement;
    const links = await this.links(part);
    const masterLink = [...links.values()].find(
      (l) => l.kind === "slideMaster",
    );
    const master = masterLink
      ? await this.master(masterLink.target)
      : undefined;
    if (!master) return undefined;
    const content = child(root, "cSld");
    if (!content) return undefined;
    const scene = new Scene(
      this,
      links,
      master.theme,
      master.plain,
      undefined,
      true,
    );
    const tree = child(content, "spTree");
    const shapes: Shape[] = [];
    if (tree) await scene.shapes(tree, WHOLE_SLIDE, shapes, {});
    return {
      master,
      ground: await scene.ground(content),
      holders: tree ? holders(tree, master.theme) : [],
      shapes,
      showsMaster: attr(root, "showMasterSp") !== "0",
    };
  }

  async readMaster(part: string): Promise<Master | undefined> {
    const doc = await this.zip.xml(part);
    if (!doc) return undefined;
    const root = doc.documentElement;
    const links = await this.links(part);
    const themeLink = [...links.values()].find((l) => l.kind === "theme");
    const themeDoc = themeLink ? await this.zip.xml(themeLink.target) : null;
    const theme = new Theme(themeDoc, child(root, "clrMap"));
    const styles = child(root, "txStyles");
    const style = (named: string) =>
      Level.list(child(styles, named), theme, unsaid());
    const plain = Level.list(this.plain, theme, unsaid());
    const content = child(root, "cSld");
    if (!content) return undefined;
    const scene = new Scene(this, links, theme, plain, undefined, true);
    const tree = child(content, "spTree");
    const shapes: Shape[] = [];
    if (tree) await scene.shapes(tree, WHOLE_SLIDE, shapes, {});
    return {
      theme,
      ground: await scene.ground(content),
      title: style("titleStyle"),
      body: style("bodyStyle"),
      other: style("otherStyle"),
      plain,
      holders: tree ? holders(tree, theme) : [],
      shapes,
    };
  }

  async slide(part: string): Promise<Slide | undefined> {
    const doc = await this.zip.xml(part);
    if (!doc) return undefined;
    const root = doc.documentElement;
    const links = await this.links(part);
    const layoutLink = [...links.values()].find(
      (l) => l.kind === "slideLayout",
    );
    const layout = layoutLink
      ? await this.layout(layoutLink.target)
      : undefined;
    const theme = layout?.master.theme ?? new Theme();
    const plain = layout?.master.plain ?? unsaid();
    const scene = new Scene(this, links, theme, plain, layout, false);
    const content = child(root, "cSld");
    if (!content) return undefined;
    const own: Shape[] = [];
    const title: { text?: string } = {};
    const tree = child(content, "spTree");
    if (tree) await scene.shapes(tree, WHOLE_SLIDE, own, title);
    const ground = (await scene.ground(content)) ??
      layout?.ground ??
      layout?.master.ground ?? {
        kind: "solid" as const,
        color: theme.named("bg1") ?? rgb(0xffffff),
      };
    const shapes: Shape[] = [];
    if (layout && attr(root, "showMasterSp") !== "0") {
      if (layout.showsMaster) shapes.push(...layout.master.shapes);
      shapes.push(...layout.shapes);
    }
    shapes.push(...own);
    return { title: title.text, ground, ink: theme.ink(), shapes };
  }
}

function holders(tree: Element, theme: Theme): Holder[] {
  const out: Holder[] = [];
  for (const shape of kids(tree)) {
    const ph = held(shape);
    if (!ph) continue;
    const body = child(shape, "txBody");
    out.push({
      kind: ph.kind ?? "body",
      idx: ph.idx,
      frame: placed(at(shape, ["spPr", "xfrm"]), WHOLE_SLIDE)?.[0],
      levels: Level.list(child(body, "lstStyle"), theme, unsaid()),
      sits: readSits(body),
    });
  }
  return out;
}

interface Filled {
  kind: string;
  inLayout?: Holder;
  inMaster?: Holder;
  style?: Level[];
}

class Scene {
  private reading: Reading;
  private links: Links;
  private theme: Theme;
  private plain: Level[];
  private layout: Layout | undefined;
  private backdrop: boolean;

  constructor(
    reading: Reading,
    links: Links,
    theme: Theme,
    plain: Level[],
    layout: Layout | undefined,
    backdrop: boolean,
  ) {
    this.reading = reading;
    this.links = links;
    this.theme = theme;
    this.plain = plain;
    this.layout = layout;
    this.backdrop = backdrop;
  }

  async paint(
    holder: Element | undefined,
    standIn?: Rgba,
  ): Promise<Paint | null | undefined> {
    for (const said of holder ? kids(holder) : []) {
      switch (said.localName) {
        case "noFill":
          return null;
        case "solidFill": {
          const color = this.theme.color(said, standIn);
          return color ? { kind: "solid", color } : null;
        }
        case "pattFill": {
          const color = this.theme.color(child(said, "fgClr"), standIn);
          return color ? { kind: "solid", color } : null;
        }
        case "gradFill": {
          const stops = all(child(said, "gsLst"), "gs")
            .map((gs) => this.theme.color(gs, standIn))
            .filter((c): c is Rgba => Boolean(c));
          const turned = num(child(said, "lin"), "ang");
          if (!stops.length) return null;
          return {
            kind: "fade",
            angle: turned === undefined ? 180 : turned / 60_000 + 90,
            from: stops[0],
            to: stops[stops.length - 1],
          };
        }
        case "blipFill": {
          const link = this.links.get(
            linked(child(said, "blip"), "embed") ?? "",
          );
          const url = link
            ? await this.reading.picture(link.target)
            : undefined;
          return url ? { kind: "picture", url } : null;
        }
      }
    }
    return undefined;
  }

  async ground(content: Element): Promise<Paint | undefined> {
    const ground = child(content, "bg");
    if (!ground) return undefined;
    const pr = child(ground, "bgPr");
    if (pr) return (await this.paint(pr)) ?? undefined;
    const color = this.theme.color(child(ground, "bgRef"));
    return color ? { kind: "solid", color } : undefined;
  }

  async shapes(
    tree: Element,
    scale: Scale,
    shapes: Shape[],
    title: { text?: string },
  ) {
    for (const said of kids(tree)) {
      let shape: Shape | undefined;
      switch (said.localName) {
        case "sp":
        case "cxnSp":
          shape = await this.shape(said, scale, title);
          break;
        case "pic":
          shape = await this.picture(said, scale);
          break;
        case "graphicFrame":
          shape = await this.framed(said, scale);
          break;
        case "grpSp": {
          const xfrm = at(said, ["grpSpPr", "xfrm"]);
          const frame = placed(xfrm, scale)?.[0];
          const from = child(xfrm, "chOff");
          const size = child(xfrm, "chExt");
          const cx = num(size, "cx");
          const cy = num(size, "cy");
          let inner = scale;
          if (
            frame &&
            cx &&
            cy &&
            num(from, "x") !== undefined &&
            num(from, "y") !== undefined
          ) {
            const wide = frame.w / cx;
            const tall = frame.h / cy;
            inner = {
              left: frame.x - (num(from, "x") ?? 0) * wide,
              top: frame.y - (num(from, "y") ?? 0) * tall,
              wide,
              tall,
            };
          }
          await this.shapes(said, inner, shapes, title);
          break;
        }
        case "AlternateContent": {
          const known = child(said, "Fallback") ?? child(said, "Choice");
          if (known) await this.shapes(known, scale, shapes, title);
          break;
        }
      }
      if (shape) shapes.push(shape);
    }
  }

  fills(shape: Element): Filled | undefined {
    const ph = held(shape);
    if (!ph) return undefined;
    const inLayout = this.layout
      ? layoutHolder(this.layout, ph.kind, ph.idx)
      : undefined;
    const kind = ph.kind ?? inLayout?.kind ?? "body";
    return {
      kind,
      inLayout,
      inMaster: this.layout?.master.holders.find(
        (h) => family(h.kind) === family(kind),
      ),
      style: this.layout ? masterStyle(this.layout.master, kind) : undefined,
    };
  }

  sitsAt(said: Element | undefined, filled: Filled | undefined, scale: Scale) {
    const own = placed(said, scale);
    if (own) return own;
    const kept = filled?.inLayout?.frame ?? filled?.inMaster?.frame;
    return kept
      ? ([kept, false, false] as [Frame, boolean, boolean])
      : undefined;
  }

  async shape(
    said: Element,
    scale: Scale,
    title: { text?: string },
  ): Promise<Shape | undefined> {
    const filled = this.fills(said);
    if (filled && this.backdrop) return undefined;
    const look = child(said, "spPr");
    const where = this.sitsAt(child(look, "xfrm"), filled, scale);
    if (!where) return undefined;
    const [frame, sideways, upsideDown] = where;
    const styled = child(said, "style");
    const styledAs = (named: string) => {
      const ref = child(styled, named);
      return ref && (num(ref, "idx") ?? 0) > 0
        ? this.theme.color(ref)
        : undefined;
    };
    const lettered = this.theme.color(child(styled, "fontRef"));
    const fillStyle = styledAs("fillRef");
    const saidFill = look ? await this.paint(look, fillStyle) : undefined;
    const fill: Paint | undefined =
      saidFill === undefined
        ? fillStyle && !filled
          ? { kind: "solid", color: fillStyle }
          : undefined
        : (saidFill ?? undefined);
    const ln = child(look, "ln");
    let line: Shape["line"];
    if (ln && !child(ln, "noFill")) {
      const color =
        this.theme.color(child(ln, "solidFill"), styledAs("lnRef")) ??
        styledAs("lnRef");
      if (color)
        line = {
          color,
          width: (num(ln, "w") ?? 0.75 * POINT) / POINT,
        };
    } else if (!ln) {
      const color = styledAs("lnRef");
      if (color) line = { color, width: 0.75 };
    }
    const preset = child(look, "prstGeom");
    const named = attr(preset, "prst") ?? "rect";
    const flipped = (steps: Step[]): Step[] =>
      steps.map((step) => {
        const x = (v: number) => (sideways ? 1 - v : v);
        const y = (v: number) => (upsideDown ? 1 - v : v);
        if (step[0] === "M" || step[0] === "L")
          return [step[0], x(step[1]), y(step[2])];
        if (step[0] === "C")
          return [
            "C",
            x(step[1]),
            y(step[2]),
            x(step[3]),
            y(step[4]),
            x(step[5]),
            y(step[6]),
          ];
        return step;
      });
    const custom = child(look, "custGeom");
    const own = custom
      ? drawnOutline(custom, frame.w / scale.wide, frame.h / scale.tall)
      : undefined;
    let form: Form;
    if (own) form = { kind: "outline", steps: flipped(own) };
    else if (
      said.localName === "cxnSp" ||
      named === "line" ||
      named.includes("Connector")
    )
      form = { kind: "line", rises: sideways !== upsideDown };
    else if (OUTLINES[named])
      form = { kind: "outline", steps: flipped(OUTLINES[named]) };
    else if (named.toLowerCase().includes("round")) {
      const fmla = attr(at(preset, ["avLst", "gd"]), "fmla");
      const share = fmla?.startsWith("val ")
        ? Number(fmla.slice(4)) / 100_000
        : 0.16667;
      form = {
        kind: "box",
        round: Math.min(
          0.5,
          Math.max(0, Number.isFinite(share) ? share : 0.16667),
        ),
      };
    } else form = { kind: "box", round: 0 };
    const body = child(said, "txBody");
    let text: TextBox | undefined;
    if (body) {
      let levels: Level[];
      let sits: Sits;
      if (filled) {
        levels = [...(filled.style ?? this.plain)];
        sits = noSits();
        for (const holder of [filled.inMaster, filled.inLayout]) {
          if (!holder) continue;
          levels = levels.map((level, i) => level.under(holder.levels[i]));
          sits = sitsUnder(sits, holder.sits);
        }
      } else {
        levels = this.plain.map((level) => {
          const copy = level.under(new Level());
          if (lettered) copy.color = lettered;
          return copy;
        });
        sits = noSits();
      }
      levels = Level.list(child(body, "lstStyle"), this.theme, levels);
      sits = sitsUnder(sits, readSits(body));
      text = this.text(body, levels, sits, this.theme.ink());
    }
    if (
      filled &&
      family(filled.kind) === "title" &&
      title.text === undefined &&
      text
    ) {
      title.text = text.paragraphs
        .map((p) => p.text.trim())
        .filter(Boolean)
        .join(" ")
        .replace(/\n/g, " ");
    }
    if (!fill && !line && !text) return undefined;
    return { frame, form, fill, line, text };
  }

  text(
    body: Element,
    levels: Level[],
    sits: Sits,
    ink: Rgba,
  ): TextBox | undefined {
    const shrunk = sits.shrunk ?? 1;
    const counted = new Array<number>(9).fill(0);
    const paragraphs: Paragraph[] = [];
    for (const said of all(body, "p")) {
      const own = child(said, "pPr");
      const depth = Math.min(8, Number(attr(own, "lvl") ?? 0) || 0);
      let level = levels[depth] ?? new Level();
      if (own) level = level.under(Level.ofParagraph(own, this.theme));
      let text = "";
      const runs: Paragraph["runs"] = [];
      let first: Level | undefined;
      for (const part of kids(said)) {
        if (part.localName === "r" || part.localName === "fld") {
          const words = child(part, "t")?.textContent ?? "";
          if (!words) continue;
          const rPr = child(part, "rPr");
          const run = rPr ? level.under(Level.ofRun(rPr, this.theme)) : level;
          const runInk: Ink = {
            color: run.color ?? ink,
            bold: run.bold ?? false,
            italic: run.italic ?? false,
            underline: run.underline ?? false,
          };
          const shown = run.capitals ? words.toUpperCase() : words;
          text += shown;
          runs.push({ text: shown, ink: runInk });
          first ??= run;
        } else if (part.localName === "br") {
          text += "\n";
          const last = runs[runs.length - 1];
          if (last) last.text += "\n";
          else
            runs.push({
              text: "\n",
              ink: { color: ink, bold: false, italic: false, underline: false },
            });
        }
      }
      const endRPr = child(said, "endParaRPr");
      const ended = endRPr
        ? level.under(Level.ofRun(endRPr, this.theme))
        : undefined;
      const set = first ?? ended ?? level;
      const size = (set.size ?? PLAIN_SIZE) * shrunk;
      const empty = !text.trim();
      let bullet: string | undefined;
      const bu = empty ? undefined : level.bullet;
      if (bu?.kind === "mark") bullet = bu.mark;
      else if (bu?.kind === "number") {
        counted[depth]++;
        bullet = `${counted[depth]}.`;
        for (let i = depth + 1; i < 9; i++) counted[i] = 0;
      }
      if (level.bullet?.kind !== "number" && !empty)
        for (let i = depth; i < 9; i++) counted[i] = 0;
      paragraphs.push({
        text,
        runs,
        font: set.font,
        size,
        align: level.align ?? "left",
        bullet,
        bulletColor: runs[0]?.ink.color,
        hang: bullet ? Math.max(0, level.hang ?? 0) : 0,
        margin: Math.max(0, level.margin ?? 0),
        leading: level.leading ?? 1,
        before: level.before
          ? level.before[1]
            ? level.before[0] * size
            : level.before[0]
          : 0,
      });
    }
    while (paragraphs.length && !paragraphs[paragraphs.length - 1].text.trim())
      paragraphs.pop();
    if (!paragraphs.some((p) => p.text.trim())) return undefined;
    return {
      paragraphs,
      anchor: sits.anchor ?? "top",
      inset: PLAIN_INSET.map((inset, i) => sits.inset[i] ?? inset) as Inset,
      wraps: sits.wraps ?? true,
    };
  }

  async picture(said: Element, scale: Scale): Promise<Shape | undefined> {
    const filled = this.fills(said);
    if (filled && this.backdrop) return undefined;
    const look = child(said, "spPr");
    const where = this.sitsAt(child(look, "xfrm"), filled, scale);
    const fill = child(said, "blipFill");
    if (!where || !fill) return undefined;
    const link = this.links.get(linked(child(fill, "blip"), "embed") ?? "");
    const url = link ? await this.reading.picture(link.target) : undefined;
    if (!url) return undefined;
    const cut = child(fill, "srcRect");
    const crop = ["l", "t", "r", "b"].map(
      (side) => (num(cut, side) ?? 0) / 100_000,
    ) as Inset;
    const named = attr(child(look, "prstGeom"), "prst") ?? "";
    const round =
      named === "ellipse" ? 0.5 : named.includes("ound") ? 0.16667 : 0;
    return { frame: where[0], form: { kind: "picture", url, crop, round } };
  }

  async framed(said: Element, scale: Scale): Promise<Shape | undefined> {
    const frame = placed(child(said, "xfrm"), scale)?.[0];
    const table = child(at(said, ["graphic", "graphicData"]), "tbl");
    // Charts, diagrams and embedded objects are left out rather than drawn wrong.
    if (!frame || !table) return undefined;
    return { frame, form: { kind: "table", table: await this.table(table) } };
  }

  async table(said: Element): Promise<Table> {
    const look = child(said, "tblPr");
    const accent = this.theme.named("accent1") ?? rgb(0x4472c4);
    const ground = this.theme.named("bg1") ?? rgb(0xffffff);
    const tint = (share: number): Rgba => ({
      r: accent.r * share + ground.r * (1 - share),
      g: accent.g * share + ground.g * (1 - share),
      b: accent.b * share + ground.b * (1 - share),
      a: 1,
    });
    const heads = is(look, "firstRow");
    const bands = is(look, "bandRow");
    const columns = all(child(said, "tblGrid"), "gridCol").map(
      (col) => (num(col, "w") ?? 0) / POINT,
    );
    const rows: Table["rows"] = [];
    let index = 0;
    for (const row of all(said, "tr")) {
      const head = heads && index === 0;
      const banded = bands && (index + (heads ? 0 : 1)) % 2 === 1;
      index++;
      const plain = this.plain.map((level) => {
        const copy = level.under(new Level());
        copy.size = PLAIN_SIZE;
        copy.bold = head;
        copy.color = undefined;
        return copy;
      });
      const cells: Table["rows"][number]["cells"] = [];
      for (const cell of all(row, "tc")) {
        const own = child(cell, "tcPr");
        const saidFill = await this.paint(own);
        const fill =
          saidFill === undefined
            ? ({
                kind: "solid",
                color: tint(head ? 1 : banded ? 0.2 : 0.1),
              } as Paint)
            : (saidFill ?? undefined);
        const inset = (name: string, plainInset: number) => {
          const value = num(own, name);
          return value === undefined ? plainInset : value / POINT;
        };
        const anchor = attr(own, "anchor");
        const sits: Sits = {
          anchor: anchor
            ? anchor === "ctr"
              ? "middle"
              : anchor === "b"
                ? "bottom"
                : "top"
            : undefined,
          inset: [
            inset("marL", 7.2),
            inset("marT", 3.6),
            inset("marR", 7.2),
            inset("marB", 3.6),
          ],
        };
        const body = child(cell, "txBody");
        cells.push({
          span: is(cell, "hMerge")
            ? 0
            : Number(attr(cell, "gridSpan") ?? 1) || 1,
          fill,
          text:
            body && !is(cell, "vMerge")
              ? this.text(body, plain, sits, head ? ground : this.theme.ink())
              : undefined,
        });
      }
      rows.push({ height: (num(row, "h") ?? 0) / POINT, cells });
    }
    return { columns, rows, rule: ground };
  }
}

export interface OpenDeck {
  deck: Deck;
  /** Picture URLs the deck made; revoke when done with it. */
  urls: string[];
}

export async function openDeck(bytes: Uint8Array): Promise<OpenDeck> {
  const zip = new Zip(bytes);
  const reading = new Reading(zip);
  const rootLinks = await reading.links("");
  const home =
    [...rootLinks.values()].find((l) => l.kind === "officeDocument")?.target ??
    "ppt/presentation.xml";
  const doc = await zip.xml(home);
  if (!doc) throw new Error("no presentation");
  const root = doc.documentElement;
  const links = await reading.links(home);
  const sz = child(root, "sldSz");
  const size: [number, number] = [
    (num(sz, "cx") ?? 12_192_000) / POINT,
    (num(sz, "cy") ?? 6_858_000) / POINT,
  ];
  reading.plain = child(root, "defaultTextStyle");
  const parts = all(child(root, "sldIdLst"), "sldId")
    .map((s) => links.get(linked(s, "id") ?? "")?.target)
    .filter((t): t is string => Boolean(t));
  const slides: Slide[] = [];
  for (const part of parts) {
    const slide = await reading.slide(part).catch(() => undefined);
    slides.push(
      slide ?? {
        ground: { kind: "solid", color: rgb(0xffffff) },
        ink: rgb(0),
        shapes: [],
      },
    );
  }
  if (!slides.length || size[0] <= 0 || size[1] <= 0)
    throw new Error("empty deck");
  return { deck: { size, slides }, urls: reading.urls };
}

export function css({ r, g, b, a }: Rgba): string {
  const c = (v: number) => Math.round(Math.min(1, Math.max(0, v)) * 255);
  return a >= 1
    ? `rgb(${c(r)} ${c(g)} ${c(b)})`
    : `rgb(${c(r)} ${c(g)} ${c(b)} / ${a.toFixed(3)})`;
}
