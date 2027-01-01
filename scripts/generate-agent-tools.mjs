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
const hintsOutputPath = resolve(
  root,
  "crates/sikemux-base/src/cli/tool_hints.rs",
);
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

// Generate manifest-verified runtime tool hints so core hints can never drift from tools/tools.json.
const toolsByName = new Map(manifest.tools.map((tool) => [tool.name, tool]));
const builtInFamilies = new Set((manifest.families ?? []).map((f) => f.name));

function resolveInvocation(toolName, paramNames = []) {
  const tool = toolsByName.get(toolName);
  if (!tool) {
    throw new Error(
      `tool_hints: '${toolName}' does not exist in tools/tools.json`,
    );
  }
  const props = tool.properties ?? {};
  for (const param of paramNames) {
    if (!Object.hasOwn(props, param)) {
      throw new Error(
        `tool_hints: parameter '${param}' does not exist on '${toolName}' in tools/tools.json`,
      );
    }
  }
  for (const fam of builtInFamilies) {
    if (toolName.startsWith(`${fam}_`)) {
      const action = toolName.slice(fam.length + 1);
      return {
        family: fam,
        action,
        gatewayOnly: Boolean(tool.gatewayOnly),
        name: toolName,
      };
    }
  }
  return {
    family: null,
    action: null,
    gatewayOnly: Boolean(tool.gatewayOnly),
    name: toolName,
  };
}

function formatCallHint(toolName, argSpecs = []) {
  const info = resolveInvocation(
    toolName,
    argSpecs.map(([k]) => k),
  );
  const pairs = [];
  if (info.action !== null) {
    pairs.push(`action: "${info.action}"`);
  }
  for (const [k, v] of argSpecs) {
    pairs.push(`${k}: ${v}`);
  }
  const joined = pairs.join(", ");
  if (info.gatewayOnly) {
    const target = info.family ?? info.name;
    return joined.length > 0
      ? `call(name: "${target}", arguments: { ${joined} })`
      : `call(name: "${target}")`;
  }
  const callName = info.family ?? info.name;
  return `${callName}(${joined})`;
}

const hintDefs = [
  ["WORK_CREATE", formatCallHint("work_create", [["title", '"..."']])],
  [
    "WORK_CREATE_TEAMMATE",
    formatCallHint("work_create", [
      ["to", '"<teammate>"'],
      ["kind", '"work_request"'],
      ["title", '"..."'],
    ]),
  ],
  ["WORK_READ", formatCallHint("work_read", [["work_id", '"<work_id>"']])],
  ["WORK_CLAIM", formatCallHint("work_claim", [["work_id", '"<work_id>"']])],
  ["WORK_UPDATE", formatCallHint("work_update", [["work_id", '"<work_id>"']])],
  ["WORK_UPDATE_ASKED", formatCallHint("work_update", [["asked", "<n>"]])],
  ["WORK_CLOSE", formatCallHint("work_close", [["work_id", '"<work_id>"']])],
  ["ASK", formatCallHint("ask", [["question", '"..."']])],
  [
    "ASK_TEAMMATE",
    formatCallHint("ask", [
      ["to", '"<teammate>"'],
      ["question", '"..."'],
    ]),
  ],
  [
    "MESSAGE",
    formatCallHint("message", [
      ["to", '"<target>"'],
      ["text", '"..."'],
    ]),
  ],
  [
    "MESSAGE_TEAMMATE",
    formatCallHint("message", [
      ["to", '"<teammate>#@Chief"'],
      ["text", '"..."'],
    ]),
  ],
  ["WORKER_LIST", formatCallHint("worker_list", [])],
  ["WORKER_LIST_ALL", formatCallHint("worker_list", [["allProjects", "true"]])],
  [
    "WORKER_SPAWN",
    formatCallHint("worker_spawn", [
      ["title", '"..."'],
      ["prompt", '"..."'],
    ]),
  ],
  [
    "WORKER_SPAWN_RESUME",
    formatCallHint("worker_spawn", [["resume", '"<session_id>"']]),
  ],
  ["WORKER_READ", formatCallHint("worker_read", [["agent", '"<agent>"']])],
  [
    "WORKER_READ_ASIDE",
    formatCallHint("worker_read", [
      ["agent", '"<agent>"'],
      ["question", '"..."'],
    ]),
  ],
  [
    "WORKER_STEER",
    formatCallHint("worker_steer", [
      ["to", '"<worker>"'],
      ["text", '"..."'],
    ]),
  ],
  ["WORKER_STOP", formatCallHint("worker_stop", [["agents", '["<worker>"]']])],
  [
    "WORKER_CLOSE",
    formatCallHint("worker_close", [["agents", '["<worker>"]']]),
  ],
  [
    "WORKER_LIST_MODELS",
    formatCallHint("worker_list", [["models", '"<provider>"']]),
  ],
  ["WORKER_ACCOUNT", formatCallHint("worker_account", [])],
  ["WORKER_SESSIONS", formatCallHint("worker_sessions", [["query", '"..."']])],
  ["WAIT_ON", formatCallHint("wait_on", [["executionId", '"<executionId>"']])],
  [
    "WAIT_ON_READY",
    formatCallHint("wait_on", [
      ["executionId", '"<executionId>"'],
      ["until", '"ready"'],
    ]),
  ],
  ["WAIT_ON_WORKERS", formatCallHint("wait_on", [["agents", '["<worker>"]']])],
  [
    "WAIT_SCHEDULE_CI",
    formatCallHint("wait_schedule", [
      ["title", '"..."'],
      ["prompt", '"..."'],
      ["ci", '"<ref>"'],
    ]),
  ],
  [
    "WAIT_SCHEDULE_PROCESS",
    formatCallHint("wait_schedule", [
      ["title", '"..."'],
      ["prompt", '"..."'],
      ["process", '"<executionId>"'],
    ]),
  ],
  ["WAIT_CANCEL", formatCallHint("wait_cancel", [["trigger", "<id>"]])],
  [
    "WAIT_BARRIER_CHASE",
    formatCallHint("wait_barrier", [
      ["work_id", '"<work_id>"'],
      ["op", '"chase"'],
      ["barrierId", '"<barrierId>"'],
    ]),
  ],
  ["WAIT_BARRIER", formatCallHint("wait_barrier", [])],
  ["PAGE_LIST", formatCallHint("page_list", [])],
  [
    "PAGE_SHOW",
    formatCallHint("page_show", [
      ["path", '"<path>"'],
      ["title", '"..."'],
    ]),
  ],
  [
    "PROCESS_START",
    formatCallHint("process_start", [["idempotencyKey", '"<key>"']]),
  ],
  [
    "PROCESS_READ",
    formatCallHint("process_read", [["executionId", '"<executionId>"']]),
  ],
  [
    "GIT_COMMIT_PUSH",
    formatCallHint("git_commit", [
      ["push", "true"],
      ["paths", '["<path>"]'],
    ]),
  ],
  ["DECIDE", formatCallHint("decide", [["decision", "<id>"]])],
  ["SIM_ATTACH", formatCallHint("sim_attach", [])],
];

const hintConsts = hintDefs
  .map(([k, v]) => `pub const ${k}: &str = ${JSON.stringify(v)};`)
  .join("\n");

const verifiedEntries = hintDefs
  .map(([k]) => `(${JSON.stringify(k)}, ${k}),`)
  .join("\n");

const hintsSource = `// Generated by scripts/generate-agent-tools.mjs from tools/tools.json. Do not edit by hand.
//! Manifest-generated runtime tool hints. Every constant is verified against \`tools/tools.json\`
//! during codegen and CI so runtime hints cannot drift from the live tool schema.

${hintConsts}

pub const ALL_HINTS: &[(&str, &str)] = &[
${verifiedEntries}
];

pub fn message_to(target: &str) -> String {
    format!("message(to: {target:?}, text: \\"...\\")")
}

pub fn worker_read_target(target: &str) -> String {
    format!("worker(action: \\"read\\", agent: {target:?})")
}

pub fn worker_read_aside(target: &str) -> String {
    format!("worker(action: \\"read\\", agent: {target:?}, question: \\"...\\")")
}

pub fn worker_spawn_resume(session_id: &str) -> String {
    format!("worker(action: \\"spawn\\", resume: {session_id:?})")
}

pub fn worker_list_models(provider: &str) -> String {
    format!("worker(action: \\"list\\", models: {provider:?})")
}

pub fn work_create_for(teammate: &str) -> String {
    format!("work(action: \\"create\\", to: {teammate:?}, kind: \\"work_request\\", title: \\"...\\")")
}

pub fn work_read_id(id: i64) -> String {
    format!("work(action: \\"read\\", work_id: \\"work_{id}\\")")
}

pub fn work_claim_id(id: i64) -> String {
    format!("work(action: \\"claim\\", work_id: \\"work_{id}\\")")
}

pub fn ask_teammate(teammate: &str) -> String {
    format!("ask(to: {teammate:?}, question: \\"...\\")")
}

pub fn wait_cancel_id(id: i64) -> String {
    format!("wait(action: \\"cancel\\", trigger: {id})")
}

pub fn wait_schedule_ci(target: &str) -> String {
    format!("wait(action: \\"schedule\\", ci: {target:?}, title: \\"...\\", prompt: \\"...\\")")
}
`;

await emit(
  hintsOutputPath,
  execFileSync("rustfmt", ["--edition", "2021"], {
    input: hintsSource,
    encoding: "utf8",
  }),
);

// CI drift guard: fail if any non-test runtime Rust string literal contains retired tool names
// or schema-invalid hints (like `agent(action: "teammate")` or direct calls to gatewayOnly tools).
const staleHintPattern =
  /\b(?:agent|task|trigger)\(action:|\bwait\(action:\s*\\?"barrier|\b(?:agent_teammate|agent_send|agent_spawn|agent_read|agent_list|agent_wait|agent_close|agent_stop|agent_account|agent_sessions|agent_hire|task_add|task_list|task_claim|task_update|trigger_add|trigger_list|trigger_remove|events_wait|work_wait)\b/u;
const hintScanRoots = [
  "crates/sikemux-core/src",
  "crates/sikemux-board/src",
  "crates/sikemux-repo/src",
  "crates/sikemux-corekit/src",
  "crates/sikemux-agents/src",
  "crates/sikemux-chat/src",
  "crates/sikemux-workspace/src",
  "crates/sikemux-host/src",
];
const staleHintHits = [];
for (const relRoot of hintScanRoots) {
  const absRoot = resolve(root, relRoot);
  const files = await readdir(absRoot, { recursive: true });
  for (const relFile of files) {
    if (
      !relFile.endsWith(".rs") ||
      relFile.endsWith("_tests.rs") ||
      relFile === "tests.rs" ||
      relFile.endsWith("/tests.rs") ||
      relFile.includes("/tests/") ||
      relFile.startsWith("tests/") ||
      relFile.includes("_tests/")
    ) {
      continue;
    }
    const content = await readFile(resolve(absRoot, relFile), "utf8");
    const testStart = content.indexOf("#[cfg(test)]");
    const runtimePart =
      testStart === -1 ? content : content.slice(0, testStart);
    const lines = runtimePart.split("\n");
    for (let i = 0; i < lines.length; i += 1) {
      const trimmed = lines[i].trim();
      if (
        trimmed.startsWith("//") ||
        trimmed.startsWith("/*") ||
        trimmed.startsWith("*")
      ) {
        continue;
      }
      // Match only inside string literals so Rust identifiers (like module/var names) never false-positive.
      const strings = lines[i].match(/"(?:\\.|[^"\\])*"/gu);
      if (!strings) continue;
      for (const literal of strings) {
        if (staleHintPattern.test(literal)) {
          staleHintHits.push(`${relRoot}/${relFile}:${i + 1}: ${literal}`);
        }
      }
    }
  }
}
if (staleHintHits.length > 0) {
  throw new Error(
    `stale runtime tool hints found (use sikemux_base::cli::tool_hints::* instead):\n${staleHintHits.join("\n")}`,
  );
}

console.log(
  `✓ ${methods.length} agent tools: ${browserMethods.length} browser, ${simulatorMethods.length} simulator, ${harnessMethods.length} harness; ${Object.keys(rows).length} chat rows; ${hintDefs.length} manifest-verified hints (0 stale hints)`,
);
