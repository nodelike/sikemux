import { GLANCE_ROOTS, named, PHONE_ROOTS, TS_ROOTS, WIRE } from "./config.mjs";
import { readMember, splitTop } from "./parse.mjs";

const STD_TYPES = new Set(
  "Self Option Vec Box Arc Rc Cow String PathBuf Value Send Sync Fn FnMut FnOnce Mutex RwLock BTreeMap BTreeSet HashMap HashSet Instant Duration AtomicBool AtomicU64 Notify".split(
    " ",
  ),
);

/** Strips serde-transparent `Box<T>` wrappers from Rust source comparisons. */
function stripBox(text) {
  let out = "";
  let i = 0;
  while (i < text.length) {
    const match = /\b(?:(?:std|alloc)::boxed::)?Box\s*</y;
    match.lastIndex = i;
    const hit = match.exec(text);
    if (!hit) {
      out += text[i++];
      continue;
    }
    const open = i + hit[0].length - 1;
    let depth = 0;
    let close = -1;
    for (let j = open; j < text.length; j++) {
      if (text[j] === "<") depth++;
      else if (text[j] === ">") {
        depth--;
        if (depth === 0) {
          close = j;
          break;
        }
      }
    }
    if (close < 0) {
      out += text[i++];
      continue;
    }
    out += stripBox(text.slice(open + 1, close).trim());
    i = close + 1;
  }
  return out;
}

/** A declaration's Rust without comments, member by member, with the types it names. */
function rustOf(ctx, item) {
  const plain = (text) =>
    stripBox(text.replace(/\/\/.*$/gm, ""))
      .replace(/\s+/g, " ")
      .trim();
  const braced = item.body.startsWith("{");
  const rust = plain(
    [
      ...item.attrs,
      item.kind,
      item.generics ?? "",
      braced ? "" : item.body,
    ].join(" "),
  );
  const members = Object.fromEntries(
    (braced ? splitTop(item.body.slice(1, -1)) : []).flatMap((member) => {
      const { attrs, rest } = readMember(member);
      if (!rest) return [];
      const name = /^(?:pub(?:\([^)]*\))?\s+)?([\w#]+)/.exec(rest)[1];
      return [[name, plain([...attrs, rest].join(" "))]];
    }),
  );
  const resolves = (name) => {
    if (STD_TYPES.has(name) || name === item.name) return false;
    try {
      return ctx.lookup(item.file, name) === ctx.byClientName(name);
    } catch {
      return false;
    }
  };
  const types = item.body
    .replace(/\/\/.*$/gm, "")
    .replace(/#\[[^\]]*\]/g, "")
    .replace(/([{,]\s*)[A-Z]\w*(?=\s*[{(,}])/g, "$1");
  const uses = [...new Set(types.match(/\b[A-Z]\w*/g))].filter(resolves);
  return { rust, members, uses };
}

/** A declaration with its Rust beside it, or only its Rust and the types it names when the parser cannot read it. */
function parseOrRust(ctx, item) {
  const source = rustOf(ctx, item);
  try {
    return { ...ctx.parse(item), source };
  } catch {
    return {
      name: ctx.shapeName(item),
      kind: "rust",
      source,
      uses: source.uses,
    };
  }
}

/** What the phone reads of the core and sends it, for scripts/check-phone-compat.mjs. */
export function phoneShapes(ctx) {
  const calls = ctx.coreCalls();
  // An older phone build lacks the types added since, and so never reads them.
  const read = [
    ...TS_ROOTS,
    ...PHONE_ROOTS,
    ...GLANCE_ROOTS,
    "ServerMessage",
  ].filter((name) => ctx.declared.has(name));
  const sent = ["ClientMessage"];
  const roots = [
    ...read,
    ...sent,
    ...calls.flatMap((call) => [...named(call.takes), ...named(call.gives)]),
  ];
  return {
    protocol: {
      version: Number(ctx.constant(`${WIRE}/protocol.rs`, "PROTOCOL_VERSION")),
      oldest: Number(
        ctx.constant(`${WIRE}/protocol.rs`, "OLDEST_PROTOCOL_VERSION"),
      ),
    },
    calls,
    read,
    sent,
    declarations: Object.fromEntries(
      ctx
        .closure(roots, undefined, [], (item) => parseOrRust(ctx, item))
        .map((d) => [d.name, d]),
    ),
  };
}
