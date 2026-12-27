#!/usr/bin/env node
// Fails when /v1 routes or schemas in server/protocol/{routes.json,schema/} break
// compatibility with the latest stable release tag (vX.Y.Z). /v1 may only grow.

import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "../../..");
const ROUTES_PATH = "server/protocol/routes.json";
const SCHEMA_DIR = "server/protocol/schema";

const git = (...args) =>
  execFileSync("git", args, {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 1 << 28,
  });

function tryGit(...args) {
  try {
    return execFileSync("git", args, {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 1 << 28,
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
  } catch {
    return null;
  }
}

const SEMVER_TAG = /^v(\d+)\.(\d+)\.(\d+)$/;

function compareSemverTag(a, b) {
  const ma = SEMVER_TAG.exec(a);
  const mb = SEMVER_TAG.exec(b);
  for (let i = 1; i <= 3; i++) {
    const diff = Number(mb[i]) - Number(ma[i]);
    if (diff !== 0) return diff;
  }
  return 0;
}

function resolveBaseRef() {
  const at = process.argv.indexOf("--base");
  if (at !== -1) {
    const ref = process.argv[at + 1];
    if (!ref) throw new Error("--base requires a git ref");
    if (tryGit("rev-parse", "--verify", `${ref}^{commit}`)) return ref;
    const depth =
      tryGit("rev-parse", "--is-shallow-repository") === "true"
        ? ["--depth=1"]
        : [];
    tryGit("fetch", "-q", "--no-tags", ...depth, "origin", ref);
    if (tryGit("rev-parse", "--verify", `${ref}^{commit}`)) return ref;
    return null;
  }

  const localTags = (tryGit("tag", "-l", "v[0-9]*.[0-9]*.[0-9]*") ?? "")
    .split("\n")
    .filter((tag) => SEMVER_TAG.test(tag))
    .sort(compareSemverTag);
  if (localTags.length > 0) return localTags[0];

  const remoteOut = tryGit(
    "ls-remote",
    "--tags",
    "--refs",
    "origin",
    "refs/tags/v[0-9]*.[0-9]*.[0-9]*",
  );
  if (!remoteOut) return null;
  const remoteTags = remoteOut
    .split("\n")
    .map((line) => line.split("\t")[1]?.replace(/^refs\/tags\//, ""))
    .filter((tag) => tag && SEMVER_TAG.test(tag))
    .sort(compareSemverTag);
  if (remoteTags.length === 0) return null;

  const latest = remoteTags[0];
  const depth =
    tryGit("rev-parse", "--is-shallow-repository") === "true"
      ? ["--depth=1"]
      : [];
  tryGit("fetch", "-q", ...depth, "origin", "tag", latest);
  return tryGit("rev-parse", "--verify", `refs/tags/${latest}^{commit}`)
    ? latest
    : null;
}

function loadFromDisk() {
  const routes = JSON.parse(readFileSync(join(root, ROUTES_PATH), "utf8"));
  const files = readdirSync(join(root, SCHEMA_DIR))
    .filter((name) => name.endsWith(".json"))
    .sort();
  const schemas = new Map();
  for (const file of files) {
    schemas.set(
      file,
      JSON.parse(readFileSync(join(root, SCHEMA_DIR, file), "utf8")),
    );
  }
  return { routes, schemas };
}

function loadFromGit(ref) {
  const routesRaw = tryGit("show", `${ref}:${ROUTES_PATH}`);
  if (!routesRaw) return null;
  const routes = JSON.parse(routesRaw);
  const tree = tryGit("ls-tree", "--name-only", ref, `${SCHEMA_DIR}/`) ?? "";
  const schemas = new Map();
  for (const path of tree.split("\n").filter((p) => p.endsWith(".json"))) {
    const file = path.slice(SCHEMA_DIR.length + 1);
    schemas.set(file, JSON.parse(git("show", `${ref}:${path}`)));
  }
  return { routes, schemas };
}

function indexDefs(schemas) {
  const byName = new Map();
  const byFile = new Map();
  for (const [file, doc] of schemas) {
    const fileMap = new Map();
    for (const [name, def] of Object.entries(doc.$defs ?? {})) {
      fileMap.set(name, { file, name, schema: def });
      byName.set(name, { file, name, schema: def });
    }
    byFile.set(file, fileMap);
  }
  return { byName, byFile };
}

function resolveRef(ref, currentFile, index) {
  if (typeof ref !== "string") return null;
  const match = /^([^#]*)#\/\$defs\/(.+)$/.exec(ref);
  if (!match) return null;
  const [, filePart, defName] = match;
  const file = filePart || currentFile;
  return (
    index.byFile.get(file)?.get(defName) ?? index.byName.get(defName) ?? null
  );
}

const AUTH_CALLERS = {
  none: new Set(["anonymous", "session", "host", "device", "webhook"]),
  sessionOrHost: new Set(["session", "host"]),
  sessionOrDevice: new Set(["session", "device"]),
  session: new Set(["session"]),
  host: new Set(["host"]),
  device: new Set(["device"]),
  webhook: new Set(["webhook"]),
};

function authCompatible(oldAuth, newAuth) {
  if (oldAuth === newAuth) return true;
  const oldSet = AUTH_CALLERS[oldAuth];
  const newSet = AUTH_CALLERS[newAuth];
  if (!oldSet || !newSet) return false;
  for (const caller of oldSet) {
    if (!newSet.has(caller)) return false;
  }
  return true;
}

function typeSet(schema) {
  if (!schema || schema.type === undefined) return null;
  return new Set(Array.isArray(schema.type) ? schema.type : [schema.type]);
}

function deepEqual(a, b) {
  return JSON.stringify(a) === JSON.stringify(b);
}

const baseRef = resolveBaseRef();
if (!baseRef) {
  console.log(
    "Skipping server /v1 compatibility check: no release tag available.",
  );
  process.exit(0);
}

const before = loadFromGit(baseRef);
if (!before) {
  console.log(
    `Skipping server /v1 compatibility check: ${baseRef} predates ${ROUTES_PATH}.`,
  );
  process.exit(0);
}
const after = loadFromDisk();

const oldIndex = indexDefs(before.schemas);
const newIndex = indexDefs(after.schemas);
const problems = [];
const compared = new Set();

function compareSchema(oldNode, oldFile, newNode, newFile, way, where) {
  if (!oldNode && !newNode) return;
  if (!oldNode || !newNode) {
    problems.push(
      `${where}: schema missing on ${!newNode ? "current" : baseRef}`,
    );
    return;
  }

  let a = oldNode;
  let aFile = oldFile;
  if (a.$ref) {
    const resolved = resolveRef(a.$ref, aFile, oldIndex);
    if (resolved) {
      a = resolved.schema;
      aFile = resolved.file;
    }
  }

  let b = newNode;
  let bFile = newFile;
  if (b.$ref) {
    const resolved = resolveRef(b.$ref, bFile, newIndex);
    if (!resolved) {
      problems.push(`${where}: unresolved $ref ${b.$ref}`);
      return;
    }
    b = resolved.schema;
    bFile = resolved.file;
  }

  if (oldNode.$ref && newNode.$ref) {
    const key = `${way}|${aFile}#${oldNode.$ref}|${bFile}#${newNode.$ref}`;
    if (compared.has(key)) return;
    compared.add(key);
  }

  if (a.const !== undefined && !deepEqual(a.const, b.const)) {
    problems.push(
      `${where}: const changed from ${JSON.stringify(a.const)} to ${JSON.stringify(b.const)}`,
    );
    return;
  }

  if (Array.isArray(a.enum)) {
    if (!Array.isArray(b.enum)) {
      problems.push(`${where}: enum removed`);
    } else {
      for (const value of a.enum) {
        if (!b.enum.some((item) => deepEqual(item, value))) {
          problems.push(
            `${where}: enum value ${JSON.stringify(value)} removed`,
          );
        }
      }
    }
  }

  const aTypes = typeSet(a);
  const bTypes = typeSet(b);
  if (aTypes && bTypes) {
    if (way === "sent") {
      for (const t of aTypes) {
        if (!bTypes.has(t)) {
          problems.push(`${where}: request no longer accepts type ${t}`);
        }
      }
    } else {
      for (const t of bTypes) {
        if (!aTypes.has(t)) {
          problems.push(`${where}: response added incompatible type ${t}`);
        }
      }
      for (const t of aTypes) {
        if (!bTypes.has(t)) {
          problems.push(`${where}: response changed type from ${t}`);
        }
      }
    }
  } else if (Boolean(aTypes) !== Boolean(bTypes)) {
    if (!a.oneOf && !a.anyOf && !b.oneOf && !b.anyOf) {
      problems.push(`${where}: schema type shape changed`);
    }
  }

  for (const combinator of ["oneOf", "anyOf"]) {
    if (Array.isArray(a[combinator])) {
      if (!Array.isArray(b[combinator])) {
        problems.push(`${where}: ${combinator} removed`);
      } else if (b[combinator].length < a[combinator].length) {
        problems.push(
          `${where}: ${combinator} shrank from ${a[combinator].length} to ${b[combinator].length} branches`,
        );
      }
    }
  }

  if (a.properties) {
    const bProps = b.properties ?? {};
    for (const [prop, oldPropSchema] of Object.entries(a.properties)) {
      if (!(prop in bProps)) {
        problems.push(`${where}.${prop}: property removed`);
        continue;
      }
      compareSchema(
        oldPropSchema,
        aFile,
        bProps[prop],
        bFile,
        way,
        `${where}.${prop}`,
      );
    }

    const oldReq = new Set(a.required ?? []);
    const newReq = new Set(b.required ?? []);
    if (way === "sent") {
      for (const prop of newReq) {
        if (!oldReq.has(prop)) {
          problems.push(`${where}.${prop}: newly required in request`);
        }
      }
    } else {
      for (const prop of oldReq) {
        if (!newReq.has(prop)) {
          problems.push(`${where}.${prop}: no longer required in response`);
        }
      }
    }
  }

  if (a.items && b.items) {
    compareSchema(a.items, aFile, b.items, bFile, way, `${where}[]`);
  }

  if (
    a.additionalProperties &&
    typeof a.additionalProperties === "object" &&
    b.additionalProperties &&
    typeof b.additionalProperties === "object"
  ) {
    compareSchema(
      a.additionalProperties,
      aFile,
      b.additionalProperties,
      bFile,
      way,
      `${where}.*`,
    );
  }

  if (way === "sent") {
    if (a.additionalProperties !== false && b.additionalProperties === false) {
      problems.push(`${where}: additionalProperties tightened to false`);
    }
    if (
      typeof a.minLength === "number" &&
      typeof b.minLength === "number" &&
      b.minLength > a.minLength
    ) {
      problems.push(
        `${where}: minLength tightened from ${a.minLength} to ${b.minLength}`,
      );
    }
    if (
      typeof a.maxLength === "number" &&
      typeof b.maxLength === "number" &&
      b.maxLength < a.maxLength
    ) {
      problems.push(
        `${where}: maxLength tightened from ${a.maxLength} to ${b.maxLength}`,
      );
    }
    if (
      typeof a.minimum === "number" &&
      typeof b.minimum === "number" &&
      b.minimum > a.minimum
    ) {
      problems.push(
        `${where}: minimum tightened from ${a.minimum} to ${b.minimum}`,
      );
    }
    if (
      typeof a.maximum === "number" &&
      typeof b.maximum === "number" &&
      b.maximum < a.maximum
    ) {
      problems.push(
        `${where}: maximum tightened from ${a.maximum} to ${b.maximum}`,
      );
    }
    if (
      typeof a.minItems === "number" &&
      typeof b.minItems === "number" &&
      b.minItems > a.minItems
    ) {
      problems.push(
        `${where}: minItems tightened from ${a.minItems} to ${b.minItems}`,
      );
    }
    if (
      typeof a.maxItems === "number" &&
      typeof b.maxItems === "number" &&
      b.maxItems < a.maxItems
    ) {
      problems.push(
        `${where}: maxItems tightened from ${a.maxItems} to ${b.maxItems}`,
      );
    }
  }
}

function compareNamed(oldName, newName, way, where) {
  const oldDef = oldIndex.byName.get(oldName);
  const newDef = newIndex.byName.get(newName);
  if (!oldDef) return;
  if (!newDef) {
    problems.push(`${where}: schema ${newName} was removed`);
    return;
  }
  const key = `${way}|def|${oldName}|${newName}`;
  if (compared.has(key)) return;
  compared.add(key);
  compareSchema(
    oldDef.schema,
    oldDef.file,
    newDef.schema,
    newDef.file,
    way,
    where,
  );
}

const newRoutes = new Map(
  (after.routes.routes ?? []).map((route) => [
    `${route.method.toLowerCase()} ${route.path}`,
    route,
  ]),
);

for (const oldRoute of before.routes.routes ?? []) {
  if (!oldRoute.path.startsWith("/v1/")) continue;
  const routeKey = `${oldRoute.method.toLowerCase()} ${oldRoute.path}`;
  const newRoute = newRoutes.get(routeKey);
  if (!newRoute) {
    problems.push(`route ${routeKey} (${oldRoute.operationId}): removed`);
    continue;
  }
  if (!authCompatible(oldRoute.auth, newRoute.auth)) {
    problems.push(
      `route ${routeKey}: auth tightened from ${oldRoute.auth} to ${newRoute.auth}`,
    );
  }
  if (oldRoute.upgrade !== newRoute.upgrade) {
    problems.push(
      `route ${routeKey}: upgrade changed from ${oldRoute.upgrade ?? "none"} to ${newRoute.upgrade ?? "none"}`,
    );
  }
  if (oldRoute.bytes !== newRoute.bytes) {
    problems.push(
      `route ${routeKey}: bytes mode changed from ${oldRoute.bytes ?? "none"} to ${newRoute.bytes ?? "none"}`,
    );
  }

  if (oldRoute.request) {
    if (newRoute.request) {
      compareNamed(
        oldRoute.request,
        newRoute.request,
        "sent",
        `${routeKey} request`,
      );
    }
  } else if (newRoute.request && !newRoute.requestOptional) {
    problems.push(
      `route ${routeKey}: newly requires request body ${newRoute.request}`,
    );
  }
  if (
    oldRoute.requestOptional &&
    newRoute.request &&
    !newRoute.requestOptional
  ) {
    problems.push(
      `route ${routeKey}: request body changed from optional to required`,
    );
  }

  for (const [param, oldParamSpec] of Object.entries(oldRoute.query ?? {})) {
    const newParamSpec = newRoute.query?.[param];
    if (!newParamSpec) {
      problems.push(`route ${routeKey}: query parameter '${param}' removed`);
      continue;
    }
    if (typeof oldParamSpec === "string" && typeof newParamSpec === "string") {
      compareNamed(
        oldParamSpec,
        newParamSpec,
        "sent",
        `${routeKey} query.${param}`,
      );
    }
  }

  if (oldRoute.messages?.send && newRoute.messages?.send) {
    compareNamed(
      oldRoute.messages.send,
      newRoute.messages.send,
      "sent",
      `${routeKey} ws.send`,
    );
  }
  if (oldRoute.messages?.receive && newRoute.messages?.receive) {
    compareNamed(
      oldRoute.messages.receive,
      newRoute.messages.receive,
      "read",
      `${routeKey} ws.receive`,
    );
  }

  for (const [status, oldResp] of Object.entries(oldRoute.responses ?? {})) {
    const newResp = newRoute.responses?.[status];
    if (!newResp) {
      if (
        status.startsWith("1") ||
        status.startsWith("2") ||
        status.startsWith("3")
      ) {
        problems.push(`route ${routeKey}: response status ${status} removed`);
      }
      continue;
    }
    if (oldResp.body) {
      if (!newResp.body) {
        problems.push(
          `route ${routeKey} ${status}: response body ${oldResp.body} removed`,
        );
      } else {
        compareNamed(
          oldResp.body,
          newResp.body,
          "read",
          `${routeKey} ${status}`,
        );
      }
    }
  }
}

for (const [name, oldDef] of oldIndex.byName) {
  if (!newIndex.byName.has(name)) {
    problems.push(`schema ${oldDef.file}#/$defs/${name}: removed`);
  }
}

if (problems.length > 0) {
  console.error(
    `/v1 server protocol breaks compatibility with ${baseRef} (/v1 routes and schemas may only grow):\n`,
  );
  for (const problem of problems) console.error(`  ${problem}`);
  process.exit(1);
}

console.log(`✓ Server /v1 protocol is backwards-compatible with ${baseRef}`);
