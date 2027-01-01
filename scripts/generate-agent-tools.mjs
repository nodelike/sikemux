// Emits the native method lists from tools/tools.json and proves every declared
// method still has a handler. Agent tools span the Rust backend and the TypeScript
// harness; without this check a method can exist on one side and be unreachable
// from the other.
import { execFileSync } from "node:child_process";
import { readdir, readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { emit } from "./lib/generated.mjs";

const root = resolve(import.meta.dirname, "..");
const manifestPath = resolve(root, "tools/tools.json");
const rustOutputPath = resolve(root, "crates/sikemux-base/src/cli/methods.rs");
const browserHandlersPath = resolve(
  root,
  "crates/sikemux-browser/src/tools.rs",
);
const simulatorHandlersPath = resolve(
  root,
  "crates/sikemux-simulator/src/tools.rs",
);
const desktopHandlersPath = resolve(
  root,
  "crates/sikemux-desktop/src/tools.rs",
);
const windowHandlersPath = resolve(root, "app/src/opening.rs");
const pluginsPath = resolve(root, "plugins");
const rowsOutputPath = resolve(root, "crates/sikemux-fold/src/tool_rows.rs");
const rowIconsPath = resolve(root, "shared/chat/toolRows.ts");
const wireTypesPath = resolve(root, "shared/wire.generated.ts");
const coreHandlersPath = resolve(
  root,
  "crates/sikemux-core/src/server/harness.rs",
);
const cliProtocolPath = resolve(
  root,
  "crates/sikemux-base/src/cli/protocol.rs",
);

const manifest = JSON.parse(await readFile(manifestPath, "utf8"));
const methods = manifest.tools.map((tool) => tool.method);
const names = manifest.tools.map((tool) => tool.name);

if (methods.length === 0) throw new Error("tools/tools.json declares no tools");
if (new Set(methods).size !== methods.length)
  throw new Error("tools/tools.json declares a duplicate method");
if (new Set(names).size !== names.length)
  throw new Error("tools/tools.json declares a duplicate tool name");

const browserMethods = methods.filter((method) =>
  method.startsWith("browser."),
);
const simulatorMethods = methods.filter((method) => method.startsWith("sim."));
const desktopMethods = methods.filter((method) =>
  method.startsWith("desktop."),
);
const harnessMethods = methods.filter(
  (method) =>
    !method.startsWith("browser.") &&
    !method.startsWith("sim.") &&
    !method.startsWith("desktop."),
);

// A Rust arm may list several methods ("browser.back" | "browser.forward" => ...),
// so collect every literal in the pattern, not just the one next to the arrow.
function handlersIn(source, pattern, prefix) {
  const handled = new Set();
  for (const match of source.matchAll(pattern)) {
    for (const [, method] of match[1].matchAll(/"([a-zA-Z0-9.]+)"/gu)) {
      if (method.startsWith(prefix)) handled.add(method);
    }
  }
  return handled;
}

function compare(declared, handled, where) {
  const missing = declared.filter((method) => !handled.has(method));
  const orphaned = [...handled].filter((method) => !declared.includes(method));
  if (missing.length > 0)
    throw new Error(
      `${where} has no handler for ${missing.join(", ")}; implement it or drop it from tools/tools.json`,
    );
  if (orphaned.length > 0)
    throw new Error(
      `${where} handles ${orphaned.join(", ")}, which no tool exposes; declare it in tools/tools.json or delete the handler`,
    );
}

compare(
  browserMethods,
  handlersIn(
    await readFile(browserHandlersPath, "utf8"),
    /((?:"[a-z.]+"\s*\|\s*)*"[a-z.]+")\s*=>/gu,
    "browser.",
  ),
  "crates/sikemux-browser/src/tools.rs",
);
compare(
  simulatorMethods,
  handlersIn(
    await readFile(simulatorHandlersPath, "utf8"),
    /((?:"[a-zA-Z0-9.]+"\s*\|\s*)*"[a-zA-Z0-9.]+")\s*=>/gu,
    "sim.",
  ),
  "crates/sikemux-simulator/src/tools.rs",
);
compare(
  desktopMethods,
  handlersIn(
    await readFile(desktopHandlersPath, "utf8"),
    /((?:"[a-zA-Z0-9.]+"\s*\|\s*)*"[a-zA-Z0-9.]+")\s*=>/gu,
    "desktop.",
  ),
  "crates/sikemux-desktop/src/tools.rs",
);
// The core answers some harness methods itself and hands the rest to the
// window, so a method counts as handled by either side's dispatch.
const coreSource = await readFile(coreHandlersPath, "utf8");
const coreDispatch = coreSource.slice(
  coreSource.indexOf("async fn dispatch("),
  coreSource.indexOf("\n}\n", coreSource.indexOf("async fn dispatch(")),
);
// The core may also look at a browser or simulator call on its way to the window.
// Plugin tools are offered per plugin at run time, so `PLUGIN_METHODS` lists their methods.
const coreHandled = handlersIn(
  coreDispatch,
  /((?:"[a-z.]+"\s*\|\s*)*"[a-z.]+")\s*=>/gu,
  "",
);
const pluginMethods = handlersIn(
  await readFile(cliProtocolPath, "utf8"),
  /PLUGIN_METHODS: &\[&str\] = &\[([^\]]*)\]/gu,
  "",
);
for (const method of pluginMethods) coreHandled.delete(method);
for (const method of coreHandled) {
  if (
    !method.startsWith("browser.") &&
    !method.startsWith("sim.") &&
    !method.startsWith("desktop.")
  )
    continue;
  if (!methods.includes(method))
    throw new Error(
      `the core's harness dispatch handles ${method}, which no tool exposes`,
    );
  coreHandled.delete(method);
}
const windowSource = await readFile(windowHandlersPath, "utf8");
const windowHandled = handlersIn(
  windowSource,
  /^\s*("[a-z]+\.[a-z]+")\s*=>/gmu,
  "",
);
compare(
  harnessMethods,
  new Set([...coreHandled, ...windowHandled]),
  "the core's harness dispatch and the GPUI window's in app/src/opening.rs",
);

// A method the core hands on to the window needs a GPUI handler, unless the core
// answers by itself when the window cannot.
const functionBody = (name) => {
  const start = coreSource.indexOf(`async fn ${name}(`);
  return start < 0
    ? ""
    : coreSource.slice(start, coreSource.indexOf("\n}\n", start));
};
const armBody = (method) => {
  const arm = new RegExp(
    `\\n {8}(?:"[a-z.]+"\\s*\\|\\s*)*"${method.replaceAll(".", "\\.")}"(?:\\s*\\|\\s*"[a-z.]+")*(?:\\s+if\\b(?:(?!=>)[\\s\\S])*?)?\\s*=>`,
    "u",
  ).exec(coreDispatch);
  if (!arm) return null;
  const rest = coreDispatch.slice(arm.index + arm[0].length);
  const next = /\n {8}(?:"[a-z.]+"|[A-Z_]+|_)\s*(?:\||=>|if\b)/u.exec(rest);
  const body = next ? rest.slice(0, next.index) : rest;
  const called = [...body.matchAll(/\b([a-z_]+)\(core,/gu)].map(([, name]) =>
    functionBody(name),
  );
  return [body, ...called].join("\n");
};
const missingInWindow = harnessMethods.filter((method) => {
  const body = armBody(method);
  const forwarded = body === null || body.includes("forward(");
  const fallsBack =
    body !== null && /forward\(core, request\)\.await\.ok\(\)/u.test(body);
  return forwarded && !fallsBack && !windowHandled.has(method);
});
if (missingInWindow.length > 0)
  throw new Error(
    `the core hands ${missingInWindow.join(", ")} to the window, which has no GPUI handler in app/src/opening.rs`,
  );
for (const [prefix, dispatcher] of [
  ["browser.", "is_browser_method"],
  ["sim.", "is_sim_method"],
  ["desktop.", "is_desktop_method"],
])
  if (!windowSource.includes(`${dispatcher}(&request.method)`))
    throw new Error(
      `the GPUI window no longer hands ${prefix}* calls on through ${dispatcher}`,
    );

const list = (values) =>
  values.map((value) => `    ${JSON.stringify(value)},`).join("\n");
const rustSlice = (name, values) =>
  values.length === 1
    ? `pub const ${name}: &[&str] = &[${JSON.stringify(values[0])}];`
    : `pub const ${name}: &[&str] = &[\n${list(values)}\n];`;
const rustOutput = `// Generated by scripts/generate-agent-tools.mjs from tools/tools.json. Do not edit by hand.
${rustSlice("BROWSER_METHODS", browserMethods)}

${rustSlice("SIM_METHODS", simulatorMethods)}

${rustSlice("DESKTOP_METHODS", desktopMethods)}

${rustSlice("HARNESS_METHODS", harnessMethods)}
`;

await emit(rustOutputPath, rustOutput);

// Every tool says how the chat pane draws a call to it, so a new tool or plugin
// never shows up there as a bare server and function name.
const plugins = [];
for (const entry of await readdir(pluginsPath, { withFileTypes: true })) {
  if (!entry.isDirectory()) continue;
  const path = resolve(pluginsPath, entry.name, "manifest.json");
  const plugin = JSON.parse(await readFile(path, "utf8"));
  plugins.push({
    where: `plugins/${entry.name}/manifest.json`,
    plugin: plugin.id,
    family: plugin.family,
    tools: plugin.tools ?? [],
  });
}

// A manifest's methods are only reached by name, so a typo shows only when
// someone fills in the form. Each must be a literal in the plugin's sources,
// or a method of the code host trait for a code host.
const codeHostSource = await readFile(
  resolve(root, "crates/sikemux-plugin-api/src/codehost/host.rs"),
  "utf8",
);
const codeHostMethods = [
  ...codeHostSource.matchAll(/^\s+[a-z_]+ "(\w+)"(?: read)? \(/gmu),
  ...codeHostSource.matchAll(/^\s+"(\w+)"\s*=>\s*finish\(host\./gmu),
].map(([, method]) => method);
const signinSource = await readFile(
  resolve(root, "crates/sikemux-plugin-api/src/signin.rs"),
  "utf8",
);
const browserStreamMethods = [
  ...signinSource.matchAll(/^\s+"(\w+)"\s*=>\s*\{/gmu),
].map(([, method]) => method);
for (const entry of await readdir(pluginsPath, { withFileTypes: true })) {
  if (!entry.isDirectory()) continue;
  const where = `plugins/${entry.name}`;
  const plugin = JSON.parse(
    await readFile(resolve(pluginsPath, entry.name, "manifest.json"), "utf8"),
  );
  const sources = resolve(pluginsPath, entry.name, "src");
  const files = await readdir(sources, { recursive: true });
  let source = "";
  for (const file of files.filter((name) => name.endsWith(".rs")))
    source += await readFile(resolve(sources, file), "utf8");
  const named = [
    ...(plugin.tools ?? []).flatMap((tool) => [
      tool.method,
      tool.approve?.check,
    ]),
    ...(plugin.accountMethods ?? []),
    plugin.tokenForm?.method,
    plugin.tokenForm?.otherWay?.method,
  ].filter(Boolean);
  for (const method of named) {
    const known =
      source.includes(`"${method}"`) ||
      (plugin.codeHost && codeHostMethods.includes(method)) ||
      (source.includes("browser_stream(") &&
        browserStreamMethods.includes(method));
    if (!known)
      throw new Error(
        `${where}/manifest.json names ${method}, which its sources never answer`,
      );
  }
}

const unionOf = (source, type) =>
  new Set(
    [
      ...new RegExp(`export type ${type} =([^;]+);`, "u")
        .exec(source)[1]
        .matchAll(/"([a-z_-]+)"/gu),
    ].map(([, value]) => value),
  );
const icons = unionOf(await readFile(rowIconsPath, "utf8"), "ToolRowIcon");
execFileSync(process.execPath, [
  resolve(root, "scripts/generate-wire-types.mjs"),
]);
const kinds = unionOf(await readFile(wireTypesPath, "utf8"), "ToolAction");
// A family is offered as one tool taking an action, so each must have members and
// no tool may take a family's own name.
const families = [
  ...(manifest.families ?? []).map((family) => ({
    where: "tools/tools.json",
    family,
    tools: manifest.tools,
  })),
  ...plugins
    .filter((plugin) => plugin.family)
    .map((plugin) => ({ ...plugin, family: plugin.family })),
];
for (const { where, family, tools } of families) {
  if (!/^[a-z]+$/u.test(family.name ?? ""))
    throw new Error(
      `${where}: family name "${family.name}" must be lowercase letters`,
    );
  if (!family.description)
    throw new Error(`${where}: family ${family.name} has no description`);
  if (!tools.some((tool) => tool.name.startsWith(`${family.name}_`)))
    throw new Error(
      `${where}: family ${family.name} has no tool named ${family.name}_*`,
    );
}
const familyNames = families.map(({ family }) => family.name);
if (new Set(familyNames).size !== familyNames.length)
  throw new Error("two families share a name");
for (const name of names)
  if (familyNames.includes(name))
    throw new Error(`tools/tools.json: ${name} takes a family's name`);

const described = [
  {
    where: "tools/tools.json",
    tools: [
      {
        ...manifest.guide,
        properties: { topic: {} },
      },
      ...manifest.tools,
    ],
  },
  ...plugins,
];
function arraysWithoutItems(schema, path) {
  if (Array.isArray(schema))
    return schema.flatMap((value, index) =>
      arraysWithoutItems(value, `${path}[${index}]`),
    );
  if (typeof schema !== "object" || schema === null) return [];
  const types = [schema.type].flat();
  const here =
    types.includes("array") && schema.items === undefined ? [path] : [];
  return [
    ...here,
    ...Object.entries(schema).flatMap(([key, value]) =>
      arraysWithoutItems(value, path ? `${path}.${key}` : key),
    ),
  ];
}
const rows = {};
for (const { where, plugin, tools } of described) {
  for (const tool of tools) {
    const fail = (problem) => {
      throw new Error(`${where}: ${tool.name} ${problem}`);
    };
    const { row } = tool;
    if (!row) fail('has no "row" saying how the chat pane draws it');
    const extra = Object.keys(row).filter(
      (key) => !["verb", "kind", "icon", "target", "detail"].includes(key),
    );
    if (extra.length > 0) fail(`row has unknown keys: ${extra.join(", ")}`);
    if (!/^[a-z]{2,8}( [a-z]{2,8})?$/u.test(row.verb ?? ""))
      fail("row verb must be one or two lowercase words of 2 to 8 letters");
    if (!kinds.has(row.kind))
      fail(
        `row kind "${row.kind}" is not one of ${[...kinds].join(", ")} (ToolAction in sikemux-view)`,
      );
    if (!icons.has(row.icon))
      fail(
        `row icon "${row.icon}" is not one of ${[...icons].join(", ")} (shared/chat/toolRows.ts)`,
      );
    for (const key of ["target", "detail"]) {
      const templates = row[key];
      if (templates === undefined && key === "detail") continue;
      if (
        !Array.isArray(templates) ||
        templates.length === 0 ||
        !templates.every((template) => typeof template === "string")
      )
        fail(`row ${key} must be a list of templates`);
      for (const template of templates) {
        for (const [, argument] of template.matchAll(/\{(\w+)\}/gu)) {
          if (!Object.hasOwn(tool.properties ?? {}, argument))
            fail(
              `row ${key} "${template}" names {${argument}}, which the tool does not take`,
            );
        }
      }
    }
    if (plugin) {
      const required = new Set(tool.required ?? []);
      const alwaysFills = row.target.some((template) =>
        [...template.matchAll(/\{(\w+)\}/gu)].every(([, arg]) =>
          required.has(arg),
        ),
      );
      if (!alwaysFills)
        fail(
          "row target needs a fallback whose placeholders are all required, so calls never draw as a bare verb",
        );
    }
    const itemless = arraysWithoutItems(tool.properties ?? {}, "");
    if (itemless.length > 0)
      fail(
        `takes a list with no "items" at ${itemless.join(", ")}; Gemini refuses the whole request over one`,
      );
    if (Object.hasOwn(rows, tool.name)) fail("is declared twice");
    rows[tool.name] = plugin ? { ...row, plugin } : row;
  }
}
// The evals answer tools by name, so an answer for a renamed tool would never be asked for.
const toolNames = new Set(
  described.flatMap(({ tools }) => tools.map((tool) => tool.name)),
);
const answers = await readFile(
  resolve(root, "evals/tools/lib/answers.mjs"),
  "utf8",
);
for (const [, name] of answers.matchAll(/\bcase '([a-z]+_[a-z_]+)'/gu))
  if (!toolNames.has(name))
    throw new Error(
      `evals/tools/lib/answers.mjs answers ${name}, which no tool is called`,
    );

const templates = (list) =>
  `&[${(list ?? []).map((template) => JSON.stringify(template)).join(", ")}]`;
const specs = Object.entries(rows)
  .map(
    ([name, row]) =>
      `(${JSON.stringify(name)}, Spec { verb: ${JSON.stringify(row.verb)}, kind: ${JSON.stringify(row.kind)}, icon: ${JSON.stringify(row.icon)}, target: ${templates(row.target)}, detail: ${templates(row.detail)}, plugin: ${row.plugin ? `Some(${JSON.stringify(row.plugin)})` : "None"} }),`,
  )
  .join("\n");
const rowsSource = `// Generated by scripts/generate-agent-tools.mjs from tools/tools.json and the plugin manifests. Do not edit by hand.
use super::row::Spec;

pub(super) const SPECS: &[(&str, Spec)] = &[
${specs}
];

pub(super) const FAMILIES: &[&str] = &[${familyNames.map((name) => JSON.stringify(name)).join(", ")}];
`;
await emit(
  rowsOutputPath,
  execFileSync("rustfmt", ["--edition", "2021"], {
    input: rowsSource,
    encoding: "utf8",
  }),
);

console.log(
  `✓ ${methods.length} agent tools: ${browserMethods.length} browser, ${simulatorMethods.length} simulator, ${harnessMethods.length} harness; ${Object.keys(rows).length} chat rows`,
);
