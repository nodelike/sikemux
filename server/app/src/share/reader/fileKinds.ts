import type { SharedDeliverableItem } from "../chunkedAssets.ts";

const BY_EXTENSION: Record<string, string> = {
  pdf: "pdf",
  doc: "word",
  docx: "word",
  rtf: "word",
  odt: "word",
  pages: "word",
  xls: "table",
  xlsx: "table",
  xlsm: "table",
  csv: "table",
  tsv: "table",
  ods: "table",
  numbers: "table",
  ppt: "powerpoint",
  pptx: "powerpoint",
  key: "powerpoint",
  odp: "powerpoint",
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  webp: "image",
  svg: "image",
  bmp: "image",
  heic: "image",
  avif: "image",
  tif: "image",
  tiff: "image",
  md: "markdown",
  markdown: "markdown",
  html: "html",
  htm: "html",
  zip: "zip",
  tar: "zip",
  gz: "zip",
  tgz: "zip",
  "7z": "zip",
  rar: "zip",
  bz2: "zip",
  xz: "zip",
  mp3: "audio",
  wav: "audio",
  m4a: "audio",
  aac: "audio",
  flac: "audio",
  ogg: "audio",
  mp4: "video",
  mov: "video",
  webm: "video",
  mkv: "video",
  avi: "video",
  m4v: "video",
  ts: "typescript",
  tsx: "typescript",
  js: "javascript",
  jsx: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  py: "python",
  rs: "rust",
  go: "go",
  json: "json",
  sh: "console",
  bash: "console",
  zsh: "console",
  swift: "swift",
  java: "java",
  c: "c",
  h: "c",
  cpp: "cpp",
  cc: "cpp",
  hpp: "cpp",
  rb: "ruby",
  css: "css",
  scss: "css",
  yml: "yaml",
  yaml: "yaml",
  toml: "toml",
  sql: "database",
  sqlite: "database",
  db: "database",
  xml: "xml",
  log: "log",
  txt: "document",
};

const BY_KIND: Record<string, string> = {
  workbook: "table",
  table: "table",
  deck: "powerpoint",
  pdf: "pdf",
  document: "word",
  image: "image",
  markdown: "markdown",
  html: "html",
  artifact: "html",
  archive: "zip",
  audio: "audio",
  video: "video",
};

const suffixOf = (name: string) => /\.([^.]+)$/.exec(name)?.[1] ?? "";

export function extensionOf(item: SharedDeliverableItem): string {
  return (item.extension ?? suffixOf(item.name)).toLowerCase();
}

export function iconOf(item: SharedDeliverableItem): string {
  const name = BY_EXTENSION[extensionOf(item)] ?? BY_KIND[item.kind] ?? "file";
  return `/file-icons/${name}.svg`;
}

/** The icon for a file known only by its name. */
export function iconForName(name: string): string {
  return `/file-icons/${BY_EXTENSION[suffixOf(name).toLowerCase()] ?? "file"}.svg`;
}
