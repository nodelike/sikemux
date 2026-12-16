import { existsSync } from "node:fs";
import { readdir, readFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import {
  CALLS,
  CORE,
  CRATES,
  fail,
  JSON_FIELDS,
  LIMITS,
  MARKDOWN,
  renameAll,
  URIS,
  VIEW,
  WAITS,
  WIRE,
} from "./config.mjs";

const KNOWN = {
  container: [
    "rename_all",
    "default",
    "tag",
    "rename_all_fields",
    "untagged",
    "deny_unknown_fields",
  ],
  field: [
    "rename",
    "default",
    "skip_serializing_if",
    "skip",
    "alias",
    "deserialize_with",
    "flatten",
  ],
  variant: ["rename", "other", "alias", "untagged"],
};

const PRIMITIVES = {
  String: "string",
  PathBuf: "string",
  str: "string",
  bool: "bool",
  f32: "float",
  f64: "float",
  Value: "json",
  ...Object.fromEntries(
    "u8 u16 u32 u64 usize i8 i16 i32 i64 isize"
      .split(" ")
      .map((name) => [name, "int"]),
  ),
};

export function balanced(text, start) {
  const pairs = { "(": ")", "[": "]", "{": "}", "<": ">" };
  const stack = [];
  for (let index = start; index < text.length; index += 1) {
    const char = text[index];
    if (char === '"' || text.startsWith("//", index)) {
      index = text.indexOf(char === '"' ? '"' : "\n", index + 1);
      continue;
    }
    if (pairs[char]) stack.push(pairs[char]);
    else if (char === stack.at(-1)) {
      stack.pop();
      if (stack.length === 0) return index + 1;
    } else if (")]}".includes(char) && char !== ">") {
      fail(`unbalanced ${char} in ${text.slice(start, index + 1)}`);
    }
  }
  fail(`unclosed bracket in ${text.slice(start, start + 80)}`);
}

export function splitTop(text) {
  const parts = [];
  let depth = 0;
  let from = 0;
  for (let index = 0; index < text.length; index += 1) {
    const char = text[index];
    if (char === '"') index = text.indexOf('"', index + 1);
    else if (text.startsWith("//", index)) index = text.indexOf("\n", index);
    else if ("([{<".includes(char)) depth += 1;
    else if (")]}".includes(char) || (char === ">" && text[index - 1] !== "-"))
      depth -= 1;
    else if (char === "," && depth === 0) {
      parts.push(text.slice(from, index));
      from = index + 1;
    }
  }
  parts.push(text.slice(from));
  return parts.map((part) => part.trim()).filter(Boolean);
}

/** Doc lines, attributes and the rest, for one member or item. */
export function readMember(text) {
  const docs = [];
  const attrs = [];
  let rest = text.trim();
  for (;;) {
    if (rest.startsWith("///")) {
      const end = rest.indexOf("\n");
      docs.push(rest.slice(3, end < 0 ? undefined : end).replace(/^ /, ""));
      rest = end < 0 ? "" : rest.slice(end + 1).trim();
    } else if (rest.startsWith("//")) {
      const end = rest.indexOf("\n");
      rest = end < 0 ? "" : rest.slice(end + 1).trim();
    } else if (rest.startsWith("#[")) {
      const end = balanced(rest, 1);
      attrs.push(rest.slice(2, end - 1).trim());
      rest = rest.slice(end).trim();
    } else return { docs, attrs, rest };
  }
}

/** The serde settings among `attrs`, as `{ key: value | true }`. */
function serde(attrs, where) {
  const settings = {};
  for (const attr of attrs) {
    if (attr.startsWith("cfg")) fail(`${where} is compiled conditionally`);
    if (!attr.startsWith("serde(")) continue;
    for (const part of splitTop(attr.slice(6, -1))) {
      const match = /^(\w+)(?:\s*=\s*"([^"]*)")?$/.exec(part);
      if (!match) fail(`${where} has serde setting ${part}`);
      settings[match[1]] = match[2] ?? true;
    }
  }
  return settings;
}

function only(settings, allowed, where) {
  for (const key of Object.keys(settings))
    if (!allowed.includes(key)) fail(`${where} uses serde(${key})`);
}

/** Every top-level struct, enum and type alias in a file, unparsed. */
function items(file, text) {
  const found = new Map();
  const declaration =
    /^(pub(?:\([^)]*\))?\s+)?(struct|enum|type)\s+(\w+)(<[^>]*>)?/;
  const lines = text.split("\n");
  let pending = [];
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    if (/^(\/\/\/|#\[)/.test(line)) {
      pending.push(line);
      if (line.startsWith("#[")) {
        let attr = line;
        while (
          [...attr].filter((c) => c === "[").length >
          [...attr].filter((c) => c === "]").length
        ) {
          index += 1;
          attr += `\n${lines[index]}`;
          pending.push(lines[index]);
        }
      }
      continue;
    }
    const match = declaration.exec(line);
    if (match) {
      const rest = lines.slice(index).join("\n");
      const head =
        match[0].length + rest.slice(match[0].length).search(/[{;(=]/);
      const end =
        rest[head] === "{" || rest[head] === "("
          ? balanced(rest, head)
          : rest.indexOf(";") + 1;
      const { docs, attrs } = readMember(pending.join("\n"));
      found.set(match[3], {
        file,
        name: match[3],
        kind: match[2],
        public: match[1] !== undefined,
        generics: match[4],
        docs,
        attrs,
        body: rest.slice(head, end),
      });
    }
    if (line.trim() !== "") pending = [];
  }
  return found;
}

function unwrapBox(text, where) {
  let current = text.trim();
  for (;;) {
    const generic = /^([\w:]+)\s*<(.*)>$/s.exec(current);
    if (!generic || generic[1].split("::").at(-1) !== "Box") return current;
    const args = splitTop(generic[2]);
    if (args.length !== 1)
      fail(`${where} holds ${text}, which needs one type argument`);
    current = args[0].trim();
  }
}

/** Gives the fields the Rust keeps as JSON the type that JSON has, as JSON_FIELDS names it. */
function typeJson(name, fields) {
  for (const field of fields) {
    const json = JSON_FIELDS[`${name}.${field.name}`];
    if (!json) continue;
    const optional = field.type.kind === "option";
    const inner = optional ? field.type.of : field.type;
    if (inner.kind !== "json") fail(`${name}.${field.name} is not JSON`);
    const namedType = json.endsWith("[]")
      ? { kind: "list", of: { kind: "named", name: json.slice(0, -2) } }
      : { kind: "named", name: json };
    field.type = optional ? { kind: "option", of: namedType } : namedType;
    field.json = true;
  }
}

export async function loadWireContext(root, { shapesOf } = {}) {
  const crates = shapesOf
    ? CRATES.filter((crate) => existsSync(resolve(root, crate)))
    : CRATES;
  const SOURCES = (
    await Promise.all(
      crates.map((crate) => readdir(resolve(root, crate), { recursive: true })),
    )
  ).flatMap((files, index) =>
    files
      .filter((file) => file.endsWith(".rs"))
      .map((file) => `${crates[index]}/${file}`),
  );

  const notchWire = JSON.parse(
    await readFile(resolve(root, "helpers/notch/wire.json"), "utf8"),
  );
  const phoneWirePath =
    shapesOf && !existsSync(resolve(root, "mobile/wire.json"))
      ? "mobile/app/wire.json"
      : "mobile/wire.json";
  const { calls: phoneCalls } = JSON.parse(
    await readFile(resolve(root, phoneWirePath), "utf8"),
  );

  const texts = await Promise.all(
    SOURCES.map((file) => readFile(resolve(root, file), "utf8")),
  );
  const sources = SOURCES.map((file, index) => items(file, texts[index]));

  const limitValues = await Promise.all(
    LIMITS.map(async ([file, name]) => {
      const text = await readFile(resolve(root, file), "utf8");
      const value = new RegExp(
        `^(?:pub )?const ${name}: (?:usize|u32|f64) = ([\\d_. *]+);$`,
        "m",
      ).exec(text)?.[1];
      if (!value) fail(`${file} has no number constant ${name}`);
      const product = value
        .split("*")
        .reduce(
          (total, part) => total * Number(part.trim().replaceAll("_", "")),
          1,
        );
      return [name, product];
    }),
  );

  const waitValues = await Promise.all(
    WAITS.map(async ([file, name]) => {
      const text = await readFile(resolve(root, file), "utf8");
      const value = new RegExp(
        `^(?:pub )?const ${name}: Duration = Duration::from_secs\\((\\d+)\\);$`,
        "m",
      ).exec(text)?.[1];
      if (!value) fail(`${file} has no Duration::from_secs constant ${name}`);
      return [`${name}_SECONDS`, Number(value)];
    }),
  );

  const importsOf = new Map();

  /** The path each name a file imports comes from, as its `use` lines write it. */
  function imported(file) {
    if (importsOf.has(file)) return importsOf.get(file);
    const found = new Map();
    const text = texts[SOURCES.indexOf(file)];
    for (const [, path, group] of text.matchAll(
      /^\s*(?:pub(?:\([^)]*\))?\s+)?use\s+([\w:]+)::(\w+|\{[^}]*\})\s*;/gm,
    ))
      for (const name of group.replace(/[{}]/g, "").split(","))
        found.set(name.trim().split(/\s+/)[0], path.split("::"));
    importsOf.set(file, found);
    return found;
  }

  /**
   * The item `name` names in `file`: its own, else the one source that declares it. `modules`,
   * the path the Rust wrote before the name, such as `crate::fuzzy`, picks among several.
   */
  function lookup(file, name, modules = []) {
    const own = sources[SOURCES.indexOf(file)].get(name);
    if (own && !modules.length) return own;
    if (!modules.length) modules = imported(file).get(name) ?? [];
    let all = sources.flatMap((source) =>
      source.has(name) && source.get(name).public ? [source.get(name)] : [],
    );
    const path = modules
      .filter(
        (part) =>
          !["crate", "super", "self"].includes(part) &&
          !part.startsWith("sikemux_"),
      )
      .join("/");
    const fromPath = all.filter(
      (item) =>
        item.file.endsWith(`/${path}.rs`) ||
        item.file.endsWith(`/${path}/mod.rs`) ||
        item.file.includes(`/${path}/`),
    );
    if (all.length > 1 && path && fromPath.length) all = fromPath;
    const crate = file.split("/src/")[0];
    const folder = dirname(file);
    const nearest = [
      (item) =>
        dirname(item.file) === folder ||
        [`${folder}.rs`, `${folder}/mod.rs`].includes(item.file),
      (item) => item.file.startsWith(`${crate}/`),
      (item) => item.file.startsWith(WIRE) || item.file.startsWith(VIEW),
    ].map((near) => all.filter(near));
    all = nearest.find((near) => near.length) ?? all;
    if (all.length > 1)
      fail(`${name} in ${file} could be any of ${all.map((i) => i.file)}`);
    return all[0] ?? own;
  }

  const declared = new Map();
  for (const source of sources)
    for (const item of source.values()) {
      if (!item.public) continue;
      const name = item.name;
      declared.set(name, [...(declared.get(name) ?? []), item]);
    }

  function clientCandidates(name) {
    const all = declared.get(name) ?? [];
    // The contract's own crates hold the type a client means by a name.
    const contract = all.filter(
      (item) => item.file.startsWith(WIRE) || item.file.startsWith(VIEW),
    );
    if (contract.length) return contract;
    const calls = all.filter((item) => item.file.startsWith(CALLS));
    return calls.length ? calls : all;
  }

  /** A type's name, with its file when a client could not tell it from another of that name. */
  function shapeName(item) {
    const found = clientCandidates(item.name);
    return found.length === 1 && found[0] === item
      ? item.name
      : `${item.file}:${item.name}`;
  }

  function byClientName(name) {
    const [file, own] = name.split(":");
    if (own) return declared.get(own).find((item) => item.file === file);
    const found = clientCandidates(name);
    if (found.length !== 1)
      fail(
        `${name} is declared ${found.length} times: ${found.map((item) => item.file)}`,
      );
    return found[0];
  }

  /** Each of URIS with its value, as the Rust writes the string. */
  async function uriValues() {
    const text = await readFile(resolve(root, `${VIEW}/chat.rs`), "utf8");
    return URIS.map((name) => {
      const value = new RegExp(
        `^pub const ${name}: &str = ("[^"]+");$`,
        "m",
      ).exec(text)?.[1];
      if (!value) fail(`${VIEW}/chat.rs has no text constant ${name}`);
      return [name, value];
    });
  }

  /** The bare names a project spells out in full, which are files without an extension, as the Rust lists them. */
  async function extensionlessNames() {
    const text = await readFile(resolve(root, `${MARKDOWN}/paths.rs`), "utf8");
    const names = /pub const EXTENSIONLESS: \[&str; \d+\] = \[([^\]]*)\]/.exec(
      text,
    )?.[1];
    if (!names) fail(`${MARKDOWN}/paths.rs has no EXTENSIONLESS`);
    return names;
  }

  /** A Rust type as `{ kind, ... }`: primitive, option, list, map, tuple or named. */
  function parseType(text, file) {
    text = text.trim().replace(/^&(?:'\w+\s+)?/, "");
    if (text === "()") return { kind: "null" };
    const array = /^\[(.+);\s*(\d+)\]$/s.exec(text);
    if (array)
      return {
        kind: "tuple",
        of: Array.from({ length: Number(array[2]) }, () =>
          parseType(array[1], file),
        ),
      };
    if (/^\(.*\)$/s.test(text))
      return {
        kind: "tuple",
        of: splitTop(text.slice(1, -1)).map((part) => parseType(part, file)),
      };
    const generic = /^([\w:]+)\s*<(.*)>$/s.exec(text);
    const segments = (generic?.[1] ?? text).split("::");
    const path = segments.at(-1);
    const args = generic ? splitTop(generic[2]) : [];
    const one = () => {
      if (args.length !== 1) fail(`${text} needs one type argument`);
      return parseType(args[0], file);
    };
    if (path === "Option") return { kind: "option", of: one() };
    if (path === "Vec") return { kind: "list", of: one() };
    if (path === "Box") return one();
    if (path === "Cow") {
      const owned = args.filter((arg) => !arg.startsWith("'"));
      if (owned.length !== 1) fail(`${text} needs one type argument`);
      return parseType(owned[0] === "str" ? "String" : owned[0], file);
    }
    if (path === "BTreeMap" || path === "HashMap" || path === "Map") {
      if (args.length !== 2 || parseType(args[0], file).kind !== "string")
        fail(`${text} is not keyed by strings`);
      return { kind: "map", of: parseType(args[1], file) };
    }
    if (generic) fail(`${text} is generic`);
    if (PRIMITIVES[path]) return { kind: PRIMITIVES[path] };
    const item = lookup(file, path, segments.slice(0, -1));
    if (!item) fail(`${text} in ${file} is not declared in any source`);
    if (item.kind === "type") {
      const alias = /^=\s*(.*);$/s.exec(item.body);
      return parseType(alias[1], item.file);
    }
    return { kind: "named", name: shapesOf ? shapeName(item) : item.name };
  }

  /** The fields a `serde(flatten)` field puts beside its neighbours in the JSON. */
  function flattened(type, where) {
    if (type.kind !== "named") fail(`${where} flattens what is not a struct`);
    const inner = parse(byClientName(type.name));
    if (inner.kind === "struct") return inner.fields;
    if (inner.kind === "tagged") {
      const values = inner.variants.filter((v) => !v.other).map((v) => v.name);
      const byName = new Map();
      for (const variant of inner.variants) {
        for (const f of variant.fields ?? []) {
          const entry = byName.get(f.name);
          if (!entry) byName.set(f.name, { field: f, count: 1 });
          else entry.count += 1;
        }
      }
      const allCount = inner.variants.filter((v) => !v.other).length;
      return [
        {
          name: inner.tag,
          rust: inner.tag,
          docs: inner.docs,
          type: { kind: "literals", values },
          mayBeAbsent: false,
          defaulted: false,
        },
        ...[...byName.values()].map(({ field, count }) => ({
          ...field,
          mayBeAbsent: field.mayBeAbsent || count < allCount,
        })),
      ];
    }
    fail(`${where} flattens what is not a struct`);
  }

  /** The fields of the struct a tagged enum's variant holds, which serde puts beside the tag. */
  function heldFields(text, file, where) {
    const path = unwrapBox(text, where).split("::");
    const held = lookup(file, path.at(-1), path.slice(0, -1));
    if (!held)
      fail(`${where} holds ${text}, which is not declared in any source`);
    if (held.kind === "type") {
      const alias = /^=\s*(.*);$/s.exec(held.body);
      return heldFields(alias[1], held.file, where);
    }
    const inner = parse(held);
    if (inner.kind !== "struct") fail(`${where} holds what is not a struct`);
    return inner.fields;
  }

  function parseFields(body, file, rule, where) {
    return splitTop(body.slice(1, -1)).flatMap((member) => {
      const { docs, attrs, rest } = readMember(member);
      if (!rest) return [];
      const match = /^(?:pub(?:\([^)]*\))?\s+)?([\w#]+)\s*:\s*(.+)$/s.exec(
        rest,
      );
      if (!match) fail(`${where} has field ${rest}`);
      const settings = serde(attrs, `${where}.${match[1]}`);
      only(settings, KNOWN.field, `${where}.${match[1]}`);
      if (settings.skip) return [];
      const type = parseType(match[2], file);
      if (settings.flatten && type.kind === "map") return [];
      if (settings.flatten) return flattened(type, `${where}.${match[1]}`);
      return {
        name: settings.rename ?? renameAll(match[1], rule, where),
        rust: match[1],
        docs,
        type,
        mayBeAbsent: settings.skip_serializing_if !== undefined,
        defaulted: settings.default !== undefined,
      };
    });
  }

  /** A declaration as the clients see its JSON; of a tagged enum, only the variants in `wanted` when given. */
  function parse(item, wanted) {
    const where = `${item.name} in ${item.file}`;
    if (item.generics) fail(`${where} is generic`);
    const settings = serde(item.attrs, where);
    only(settings, KNOWN.container, where);
    const name = shapesOf ? shapeName(item) : item.name;
    if (item.kind === "struct") {
      if (!item.body.startsWith("{"))
        fail(`${where} is not a struct with named fields`);
      const fields = parseFields(
        item.body,
        item.file,
        settings.rename_all,
        where,
      );
      typeJson(name, fields);
      return {
        name,
        docs: item.docs,
        kind: "struct",
        fields,
        defaulted: settings.default !== undefined,
        denyUnknown: settings.deny_unknown_fields === true,
      };
    }
    if (item.kind !== "enum") fail(`${where} is a ${item.kind}`);
    if (settings.tag) {
      const members = splitTop(item.body.slice(1, -1)).filter(
        (member) =>
          !wanted || wanted.includes(/^\w+/.exec(readMember(member).rest)?.[0]),
      );
      const variants = members.map((member) => {
        const { docs, attrs, rest } = readMember(member);
        const match = /^(\w+)\s*(?:(\{[\s\S]*\})|\(([\s\S]*)\))?$/.exec(rest);
        if (!match) fail(`${where}::${rest} is not a unit or struct variant`);
        const variant = serde(attrs, `${where}::${match[1]}`);
        only(variant, KNOWN.variant, `${where}::${match[1]}`);
        // A variant holding one struct puts that struct's fields beside the tag.
        const fields = match[2]
          ? parseFields(
              match[2],
              item.file,
              settings.rename_all_fields,
              `${where}::${match[1]}`,
            )
          : match[3]
            ? heldFields(match[3], item.file, `${where}::${match[1]}`)
            : [];
        typeJson(name, fields);
        return {
          name:
            variant.rename ?? renameAll(match[1], settings.rename_all, where),
          docs,
          fields,
          other: variant.other === true,
        };
      });
      return {
        name,
        docs: item.docs,
        kind: "tagged",
        tag: settings.tag,
        variants,
      };
    }
    if (settings.rename_all_fields)
      fail(`${where} renames fields but has no tag`);
    if (settings.untagged)
      return {
        name,
        docs: item.docs,
        kind: "untagged",
        variants: splitTop(item.body.slice(1, -1)).map((member) => {
          const { docs, rest } = readMember(member);
          const variantName = /^\w+/.exec(rest)?.[0];
          const held = /^\w+\s*\((.*)\)$/s.exec(rest);
          if (held)
            return {
              name: variantName,
              docs,
              type: parseType(held[1], item.file),
            };
          const fields = /^\w+\s*(\{[\s\S]*\})$/.exec(rest);
          if (!fields) fail(`${where}::${rest} holds nothing to tell it apart`);
          return {
            name: variantName,
            docs,
            fields: parseFields(fields[1], item.file, undefined, where),
          };
        }),
      };
    const members = splitTop(item.body.slice(1, -1));
    // Every variant holding one value is serde's default tagging: an object keyed by the variant.
    if (
      members.every((member) => /^\w+\s*\(.*\)$/s.test(readMember(member).rest))
    )
      return {
        name,
        docs: item.docs,
        kind: "wrapped",
        variants: members.map((member) => {
          const { docs, attrs, rest } = readMember(member);
          const [, variantName, held] = /^(\w+)\s*\((.*)\)$/s.exec(rest);
          const variant = serde(attrs, `${where}::${variantName}`);
          only(variant, KNOWN.variant, `${where}::${variantName}`);
          return {
            name:
              variant.rename ??
              renameAll(variantName, settings.rename_all, where),
            docs,
            type: parseType(held, item.file),
          };
        }),
      };
    const variants = members.map((member) => {
      const { docs, attrs, rest } = readMember(member);
      const variant = serde(attrs, `${where}::${rest}`);
      only(variant, KNOWN.variant, `${where}::${rest}`);
      // An untagged variant holding a string is any other string.
      if (variant.untagged && /^\w+\s*\(\s*String\s*\)$/.test(rest))
        return { name: rest, rust: rest, docs, other: true, open: true };
      if (!/^\w+$/.test(rest)) fail(`${where}::${rest} carries data`);
      return {
        name: variant.rename ?? renameAll(rest, settings.rename_all, where),
        rust: rest,
        docs,
        other: variant.other === true,
      };
    });
    return { name, docs: item.docs, kind: "strings", variants };
  }

  /**
   * The methods the phone calls, as mobile/wire.json names them, from the core's `calls!` rows that name
   * their params and answer, as `"method" Marker (Params) -> Answer`.
   */
  function coreCalls() {
    const file = `${CORE}/server/calls.rs`;
    const text = texts[SOURCES.indexOf(file)];
    const rows = new Map(
      [
        ...text.matchAll(
          /^\s*"([\w.]+)"\s*\w+\s*\((.*?)\)\s*->\s*(.+?):\s*[A-Z]\w*(?:,\s*\w+(?:\([^)]*\))?)*\s*=>/gm,
        ),
      ].map(([, method, takes, gives]) => [method, { takes, gives, file }]),
    );
    for (const [index, declFile] of SOURCES.entries()) {
      if (!declFile.startsWith(CALLS)) continue;
      for (const [, method, takes, gives] of texts[index].matchAll(
        /^\s*"([\w.]+)"\s*\w+\s*\((.*?)\)\s*->\s*(.+?);$/gm,
      ))
        rows.set(method, { takes, gives, file: declFile });
    }
    return phoneCalls.map((method) => {
      const row = rows.get(method);
      if (!row)
        fail(`mobile/wire.json names ${method}, which calls.rs does not type`);
      return {
        method,
        takes: parseType(row.takes, row.file),
        gives: parseType(row.gives, row.file),
      };
    });
  }

  /** The kind of Response each request in the core's `ask` module is answered with, by request. */
  function askAnswers() {
    const text = texts[SOURCES.indexOf(`${WIRE}/protocol/ask.rs`)];
    const block = (name) => {
      const at = text.indexOf(`\n${name}! {`);
      if (at < 0) fail(`ask.rs has no ${name}! table`);
      const open = text.indexOf("{", at);
      return text.slice(open + 1, balanced(text, open) - 1);
    };
    const answers = new Map();
    for (const name of splitTop(block("done"))) answers.set(name, "Done");
    for (const [, request, response] of block("answers").matchAll(
      /^\s*(\w+)\s*->.*=>\s*(\w+)\s*\{/gm,
    ))
      answers.set(request, response);
    return answers;
  }

  /** A constant's value, `const NAME: T = value;` in `file`. */
  function constant(file, name) {
    const text = texts[SOURCES.indexOf(file)];
    const value = new RegExp(
      `^(?:pub )?const ${name}:[^=]+=\\s*([\\s\\S]*?);$`,
      "m",
    ).exec(text)?.[1];
    if (value === undefined) fail(`${file} has no constant ${name}`);
    return value;
  }

  /** The declarations `roots` need, each before the first that uses it, but those in `alreadyDeclared`. */
  function closure(
    roots,
    fieldsOf = () => undefined,
    alreadyDeclared = [],
    read = parse,
  ) {
    const order = [];
    const seen = new Set(alreadyDeclared);
    const visit = (name) => {
      if (seen.has(name)) return;
      seen.add(name);
      const declaration = read(byClientName(name));
      const wanted = fieldsOf(name);
      if (declaration.kind === "struct" && wanted) {
        const missing = wanted.filter(
          (field) => !declaration.fields.some((f) => f.name === field),
        );
        if (missing.length) fail(`${name} has no ${missing.join(", ")}`);
        declaration.fields = declaration.fields.filter((field) =>
          wanted.includes(field.name),
        );
      }
      order.push(declaration);
      [
        ...(declaration.fields ?? []),
        ...(declaration.kind === "tagged"
          ? declaration.variants.flatMap((variant) => variant.fields)
          : []),
        ...(declaration.kind === "wrapped" ? declaration.variants : []),
        ...(declaration.kind === "untagged"
          ? declaration.variants.flatMap((variant) =>
              variant.fields ? variant.fields : [variant],
            )
          : []),
      ]
        .flatMap((field) => namedTypes(field.type))
        .forEach(visit);
      declaration.uses?.forEach(visit);
    };
    roots.forEach(visit);
    return order;
  }

  function namedTypes(type) {
    if (type.kind === "named") return [type.name];
    if (type.kind === "tuple") return type.of.flatMap(namedTypes);
    if (type.of) return namedTypes(type.of);
    return [];
  }

  return {
    root,
    SOURCES,
    sources,
    texts,
    declared,
    notchWire,
    limitValues,
    waitValues,
    uriValues,
    extensionlessNames,
    lookup,
    shapeName,
    byClientName,
    parse,
    closure,
    coreCalls,
    askAnswers,
    constant,
  };
}
