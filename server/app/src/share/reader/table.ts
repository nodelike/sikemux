import { readRels, Zip } from "./zip.ts";

export const ROW_CAP = 5000;

export interface Cell {
  text: string;
  /** What the cell bar shows: the formula, else the raw value. */
  input: string;
  numeric?: boolean;
  negative?: boolean;
  bold?: boolean;
}

export interface Sheet {
  name: string;
  rows: (Cell | undefined)[][];
  columns: number;
  /** Rows in the file, counting any past the cap. */
  rowCount: number;
  widths: number[];
}

export function columnName(index: number): string {
  let name = "";
  for (let n = index + 1; n > 0; n = Math.floor((n - 1) / 26))
    name = String.fromCharCode(65 + ((n - 1) % 26)) + name;
  return name;
}

const NUMBER = /^-?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i;

function guessWidths(rows: (Cell | undefined)[][], columns: number): number[] {
  const widths = Array.from({ length: columns }, () => 48);
  for (const row of rows.slice(0, 200))
    row.forEach((cell, index) => {
      if (cell)
        widths[index] = Math.max(widths[index], cell.text.length * 7.4 + 20);
    });
  return widths.map((width) => Math.min(320, Math.round(width)));
}

/** CSV or TSV, quotes and all. */
export function parseDelimited(text: string, name: string): Sheet {
  const tab =
    /\.tsv$/i.test(name) ||
    (!text.slice(0, 2000).includes(",") && text.includes("\t"));
  const sep = tab ? "\t" : ",";
  const rows: (Cell | undefined)[][] = [];
  let row: (Cell | undefined)[] = [];
  let field = "";
  let quoted = false;
  let rowCount = 0;
  let columns = 0;
  const push = (value: string) => {
    if (value === "") row.push(undefined);
    else {
      const numeric = NUMBER.test(value.trim());
      row.push({
        text: value,
        input: value,
        numeric,
        negative: numeric && value.trim().startsWith("-"),
      });
    }
  };
  const endRow = () => {
    rowCount++;
    if (rows.length < ROW_CAP) {
      columns = Math.max(columns, row.length);
      rows.push(row);
    }
    row = [];
  };
  const start = text.charCodeAt(0) === 0xfeff ? 1 : 0;
  for (let i = start; i < text.length; i++) {
    const ch = text[i];
    if (quoted) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          field += '"';
          i++;
        } else quoted = false;
      } else field += ch;
    } else if (ch === '"' && field === "") quoted = true;
    else if (ch === sep) {
      push(field);
      field = "";
    } else if (ch === "\n" || ch === "\r") {
      if (ch === "\r" && text[i + 1] === "\n") i++;
      push(field);
      field = "";
      endRow();
    } else field += ch;
  }
  if (field !== "" || row.length) {
    push(field);
    endRow();
  }
  const header = rows[0];
  if (header && header.every((cell) => !cell || !cell.numeric))
    header.forEach((cell) => cell && (cell.bold = true));
  return { name, rows, columns, rowCount, widths: guessWidths(rows, columns) };
}

const BUILT_IN_FORMATS: Record<number, string> = {
  1: "0",
  2: "0.00",
  3: "#,##0",
  4: "#,##0.00",
  5: "$#,##0;($#,##0)",
  6: "$#,##0;($#,##0)",
  7: "$#,##0.00;($#,##0.00)",
  8: "$#,##0.00;($#,##0.00)",
  9: "0%",
  10: "0.00%",
  11: "0.00E+00",
  12: "# ?/?",
  13: "# ??/??",
  14: "m/d/yyyy",
  15: "d-mmm-yy",
  16: "d-mmm",
  17: "mmm-yy",
  18: "h:mm AM/PM",
  19: "h:mm:ss AM/PM",
  20: "h:mm",
  21: "h:mm:ss",
  22: "m/d/yyyy h:mm",
  37: "#,##0;(#,##0)",
  38: "#,##0;(#,##0)",
  39: "#,##0.00;(#,##0.00)",
  40: "#,##0.00;(#,##0.00)",
  44: '_($* #,##0.00_);_($* (#,##0.00);_($* "-"??_);_(@_)',
  45: "mm:ss",
  46: "[h]:mm:ss",
  47: "mm:ss.0",
  48: "##0.0E+0",
  49: "@",
};

function sections(code: string): string[] {
  const out: string[] = [];
  let current = "";
  let quoted = false;
  for (const ch of code) {
    if (ch === '"') quoted = !quoted;
    if (ch === ";" && !quoted) {
      out.push(current);
      current = "";
    } else current += ch;
  }
  out.push(current);
  return out;
}

/** The format with quoted text, escapes, colours and padding taken out. */
function bare(section: string): string {
  return section
    .replace(/"[^"]*"/g, "")
    .replace(/\\./g, "")
    .replace(/\[[^\]]*\]/g, "")
    .replace(/[_*]./g, "");
}

function literal(token: string): string {
  if (token.startsWith('"')) return token.slice(1, -1);
  if (token.startsWith("\\")) return token.slice(1);
  if (token.startsWith("[") || token.startsWith("*")) return "";
  if (token.startsWith("_")) return " ";
  return token;
}

const MONTHS = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];
const DAYS = [
  "Sunday",
  "Monday",
  "Tuesday",
  "Wednesday",
  "Thursday",
  "Friday",
  "Saturday",
];
function formatDate(
  serial: number,
  section: string,
  date1904: boolean,
): string {
  const ms = Math.round((serial + (date1904 ? 24107 : -25569)) * 86_400_000);
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) return String(serial);
  const ampm = /AM\/PM|A\/P/i.test(section);
  const pad = (n: number, width = 2) => String(n).padStart(width, "0");
  const tokens: string[] =
    section.match(
      /"[^"]*"|\\.|\[[^\]]*\]|AM\/PM|A\/P|y+|m+|d+|h+|s+(?:\.0+)?|./gi,
    ) ?? [];
  let out = "";
  let lastWasHour = false;
  tokens.forEach((token, index) => {
    const lower = token.toLowerCase();
    const next =
      tokens
        .slice(index + 1)
        .find((t) => /^[a-z]/i.test(t))
        ?.toLowerCase() ?? "";
    if (token.startsWith('"')) out += token.slice(1, -1);
    else if (token.startsWith("\\")) out += token.slice(1);
    else if (token.startsWith("[")) {
      if (/^\[h+\]$/i.test(token)) out += String(Math.floor(serial * 24));
      else if (/^\[m+\]$/i.test(token))
        out += String(Math.floor(serial * 1440));
    } else if (/^(am\/pm|a\/p)$/i.test(token))
      out +=
        d.getUTCHours() < 12
          ? lower === "a/p"
            ? "A"
            : "AM"
          : lower === "a/p"
            ? "P"
            : "PM";
    else if (lower.startsWith("y"))
      out +=
        lower.length <= 2
          ? pad(d.getUTCFullYear() % 100)
          : String(d.getUTCFullYear());
    else if (lower.startsWith("m")) {
      const minutes = lastWasHour || next.startsWith("s");
      if (minutes)
        out +=
          lower.length > 1 ? pad(d.getUTCMinutes()) : String(d.getUTCMinutes());
      else if (lower.length === 1) out += String(d.getUTCMonth() + 1);
      else if (lower.length === 2) out += pad(d.getUTCMonth() + 1);
      else if (lower.length === 3) out += MONTHS[d.getUTCMonth()].slice(0, 3);
      else if (lower.length === 5) out += MONTHS[d.getUTCMonth()][0];
      else out += MONTHS[d.getUTCMonth()];
    } else if (lower.startsWith("d")) {
      if (lower.length === 1) out += String(d.getUTCDate());
      else if (lower.length === 2) out += pad(d.getUTCDate());
      else if (lower.length === 3) out += DAYS[d.getUTCDay()].slice(0, 3);
      else out += DAYS[d.getUTCDay()];
    } else if (lower.startsWith("h")) {
      let hours = d.getUTCHours();
      if (ampm) hours = hours % 12 || 12;
      out += lower.length > 1 ? pad(hours) : String(hours);
    } else if (lower.startsWith("s")) {
      out += pad(d.getUTCSeconds());
      const fraction = lower.split(".")[1];
      if (fraction)
        out +=
          "." +
          pad(
            Math.floor((d.getUTCMilliseconds() / 1000) * 10 ** fraction.length),
            fraction.length,
          );
    } else out += token;
    if (/^[a-z]/i.test(token)) lastWasHour = lower.startsWith("h");
  });
  return out;
}

function general(value: number): string {
  if (value !== 0 && (Math.abs(value) >= 1e11 || Math.abs(value) < 1e-9))
    return value
      .toExponential(5)
      .replace(/\.?0*e/, "E")
      .replace(/E([+-])(\d)$/, "E$10$2");
  return String(Number(value.toPrecision(11)));
}

function formatPlain(value: number, section: string): string {
  const tokens: string[] =
    section.match(/"[^"]*"|\\.|\[[^\]]*\]|_.|\*.|E[+-]|./gi) ?? [];
  const first = tokens.findIndex((t) => /^[0#?]$/.test(t));
  if (first < 0) {
    const text = tokens.map(literal).join("");
    return /general/i.test(text)
      ? text.replace(/general/i, general(value)).trim()
      : section.includes("@")
        ? general(value)
        : text.trim();
  }
  let last = first;
  tokens.forEach((t, i) => {
    if (i > first && /^([0#?.,]|E[+-])$/i.test(t)) last = i;
  });
  while (last > first && tokens[last] === ",") last--;
  const core = tokens.slice(first, last + 1).join("");
  const percent = tokens.includes("%");
  const shown = percent ? value * 100 : value;
  const decimals = (/\.([0#?]+)/.exec(core)?.[1] ?? "").length;
  let digits: string;
  if (/E[+-]/i.test(core)) {
    const [mantissa, exponent] = shown.toExponential(decimals).split("e");
    const power = Number(exponent);
    digits = `${mantissa}E${power < 0 ? "-" : "+"}${String(Math.abs(power)).padStart(2, "0")}`;
  } else {
    digits = shown.toLocaleString("en-US", {
      minimumFractionDigits: decimals,
      maximumFractionDigits: decimals,
      useGrouping: /[0#?],[0#?]/.test(core),
    });
    if (!/0\./.test(core) && core.includes("."))
      digits = digits.replace(/^0\./, ".");
  }
  if (value === 0 && !core.includes("0")) digits = "";
  const before = tokens.slice(0, first).map(literal).join("");
  const after = tokens
    .slice(last + 1)
    .map(literal)
    .join("");
  return `${before}${digits}${after}`.trim();
}

function isDateFormat(section: string): boolean {
  const core = bare(section).replace(/general/i, "");
  return /[ymdhs]/i.test(core) && !/[0#?]/.test(core.replace(/s+\.0+/i, ""));
}

export function formatNumber(
  value: number,
  code: string,
  date1904 = false,
): string {
  if (!code || /^general$/i.test(code)) return general(value);
  const parts = sections(code);
  let section = parts[0];
  let shown = value;
  if (value < 0 && parts.length > 1 && parts[1].trim()) {
    section = parts[1];
    shown = -value;
  } else if (value === 0 && parts.length > 2 && parts[2].trim())
    section = parts[2];
  if (isDateFormat(section)) return formatDate(value, section, date1904);
  const text = formatPlain(Math.abs(shown), section);
  return shown < 0 ? `-${text}` : text;
}

function els(node: Document | Element, name: string): Element[] {
  return Array.from(node.getElementsByTagNameNS("*", name));
}

function child(node: Element, name: string): Element | undefined {
  for (const element of Array.from(node.children))
    if (element.localName === name) return element;
  return undefined;
}

function richText(node: Element): string {
  const direct = child(node, "t");
  if (direct) return direct.textContent ?? "";
  return Array.from(node.children)
    .filter((run) => run.localName === "r")
    .map((run) => run.getElementsByTagNameNS("*", "t")[0]?.textContent ?? "")
    .join("");
}

function cellRef(ref: string): { column: number; row: number } | null {
  const match = /^([A-Z]+)(\d+)$/i.exec(ref);
  if (!match) return null;
  let column = 0;
  for (const ch of match[1].toUpperCase())
    column = column * 26 + ch.charCodeAt(0) - 64;
  return { column: column - 1, row: Number(match[2]) - 1 };
}

interface Styles {
  formats: string[];
  bold: boolean[];
}

async function readStyles(zip: Zip, part: string | undefined): Promise<Styles> {
  const doc = part ? await zip.xml(part) : null;
  if (!doc) return { formats: [], bold: [] };
  const custom = new Map<number, string>();
  for (const fmt of els(doc, "numFmt"))
    custom.set(
      Number(fmt.getAttribute("numFmtId")),
      fmt.getAttribute("formatCode") ?? "",
    );
  const fontsNode = els(doc, "fonts")[0];
  const fonts = fontsNode
    ? Array.from(fontsNode.children).map((font) => {
        const b = child(font, "b");
        return Boolean(
          b &&
          b.getAttribute("val") !== "0" &&
          b.getAttribute("val") !== "false",
        );
      })
    : [];
  const xfsNode = els(doc, "cellXfs")[0];
  const xfs = xfsNode
    ? Array.from(xfsNode.children).filter((xf) => xf.localName === "xf")
    : [];
  return {
    formats: xfs.map((xf) => {
      const id = Number(xf.getAttribute("numFmtId") ?? 0);
      return custom.get(id) ?? BUILT_IN_FORMATS[id] ?? "";
    }),
    bold: xfs.map(
      (xf) => fonts[Number(xf.getAttribute("fontId") ?? 0)] ?? false,
    ),
  };
}

export interface Workbook {
  sheets: { name: string; part: string }[];
  load(index: number): Promise<Sheet>;
}

/** Opens an xlsx/xlsm; each sheet parses the first time it is shown. */
export async function openWorkbook(bytes: Uint8Array): Promise<Workbook> {
  const zip = new Zip(bytes);
  const book = await zip.xml("xl/workbook.xml");
  if (!book) throw new Error("no workbook");
  const rels = await readRels(zip, "xl/workbook.xml");
  const byId = new Map(rels.map((rel) => [rel.id, rel]));
  const date1904 = els(book, "workbookPr").some((pr) =>
    ["1", "true"].includes(pr.getAttribute("date1904") ?? ""),
  );
  const sheets = els(book, "sheet")
    .map((sheet) => {
      const id =
        sheet.getAttributeNS(
          "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
          "id",
        ) ?? sheet.getAttribute("r:id");
      const target = id ? byId.get(id)?.target : undefined;
      return {
        name: sheet.getAttribute("name") ?? "Sheet",
        part: target ?? "",
      };
    })
    .filter((sheet) => sheet.part && zip.has(sheet.part));
  const sharedPart = rels.find((rel) =>
    rel.type.endsWith("/sharedStrings"),
  )?.target;
  const stylesPart = rels.find((rel) => rel.type.endsWith("/styles"))?.target;
  let shared: Promise<string[]> | null = null;
  const sharedStrings = () =>
    (shared ??= (async () => {
      const doc = sharedPart ? await zip.xml(sharedPart) : null;
      return doc ? els(doc, "si").map(richText) : [];
    })());
  let styles: Promise<Styles> | null = null;
  const loaded = new Map<number, Promise<Sheet>>();

  async function parse(index: number): Promise<Sheet> {
    const { name, part } = sheets[index];
    const [doc, strings, style] = await Promise.all([
      zip.xml(part),
      sharedStrings(),
      (styles ??= readStyles(zip, stylesPart)),
    ]);
    if (!doc) throw new Error("sheet unreadable");
    const rows: (Cell | undefined)[][] = [];
    let columns = 0;
    let rowCount = 0;
    let nextRow = 0;
    for (const rowNode of els(doc, "row")) {
      const r = Number(rowNode.getAttribute("r") ?? nextRow + 1) - 1;
      nextRow = r + 1;
      rowCount = Math.max(rowCount, r + 1);
      if (r >= ROW_CAP) continue;
      const row: (Cell | undefined)[] = (rows[r] = []);
      let nextColumn = 0;
      for (const c of Array.from(rowNode.children)) {
        if (c.localName !== "c") continue;
        const at = cellRef(c.getAttribute("r") ?? "");
        const column = at ? at.column : nextColumn;
        nextColumn = column + 1;
        const type = c.getAttribute("t") ?? "n";
        const v = child(c, "v")?.textContent ?? "";
        const f = child(c, "f")?.textContent;
        const s = Number(c.getAttribute("s") ?? 0);
        let cell: Cell | undefined;
        if (type === "s") {
          const text = strings[Number(v)] ?? "";
          cell = { text, input: text };
        } else if (type === "inlineStr") {
          const is = child(c, "is");
          const text = is ? richText(is) : "";
          cell = { text, input: text };
        } else if (type === "str" || type === "e") {
          cell = { text: v, input: v };
        } else if (type === "b") {
          const text = v === "1" ? "TRUE" : "FALSE";
          cell = { text, input: text, numeric: true };
        } else if (type === "d") {
          cell = {
            text: v.replace("T", " ").replace(/Z$/, ""),
            input: v,
            numeric: true,
          };
        } else if (v !== "") {
          const value = Number(v);
          cell = Number.isFinite(value)
            ? {
                text: formatNumber(value, style.formats[s] ?? "", date1904),
                input: v,
                numeric: true,
                negative: value < 0,
              }
            : { text: v, input: v };
        }
        if (f && cell) cell.input = `=${f}`;
        else if (f) cell = { text: "", input: `=${f}` };
        if (cell && style.bold[s]) cell.bold = true;
        if (cell && (cell.text || cell.input)) {
          row[column] = cell;
          columns = Math.max(columns, column + 1);
        }
      }
    }
    for (let i = 0; i < rows.length; i++) rows[i] ??= [];
    const widths = guessWidths(rows, columns);
    for (const col of els(doc, "col")) {
      const width = Number(col.getAttribute("width"));
      if (!width) continue;
      const min = Number(col.getAttribute("min")) - 1;
      const max = Math.min(Number(col.getAttribute("max")) - 1, columns - 1);
      for (let i = min; i <= max; i++)
        widths[i] = Math.max(24, Math.min(480, Math.round(width * 7 + 5)));
    }
    return { name, rows, columns, rowCount, widths };
  }

  return {
    sheets,
    load(index) {
      let sheet = loaded.get(index);
      if (!sheet) {
        sheet = parse(index);
        loaded.set(index, sheet);
      }
      return sheet;
    },
  };
}
