#!/usr/bin/env node
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const manifestPath = join(root, "tools", "tools.json");

const MAX_LINE_BYTES = 160;
const MAX_TOTAL_BYTES = 3600;

function isOffered(offered) {
  return offered == null || offered === "setup" || offered === "git";
}

function familyAction(family, toolName) {
  const prefix = `${family.name}_`;
  return toolName.startsWith(prefix) ? toolName.slice(prefix.length) : null;
}

const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
const families = Array.isArray(manifest.families) ? manifest.families : [];
const allOffered = (manifest.tools ?? []).filter((tool) =>
  isOffered(tool.offered),
);
const eagerTools = allOffered.filter((tool) => !tool.gatewayOnly);

function buildDeclarations(tools) {
  const declarations = [];
  const merged = new Set();
  for (const tool of tools) {
    const family = families.find((f) => familyAction(f, tool.name) !== null);
    if (family) {
      if (merged.has(family.name)) continue;
      merged.add(family.name);
      const lines = [family.description ?? ""];
      for (const candidate of tools) {
        const action = familyAction(family, candidate.name);
        if (action !== null) {
          lines.push(`${action}: ${candidate.description ?? ""}`);
        }
      }
      declarations.push({
        name: family.name,
        description: lines.join("\n"),
      });
    } else {
      declarations.push({
        name: tool.name,
        description: tool.description ?? "",
      });
    }
  }
  if (manifest.guide) {
    declarations.push({
      name: manifest.guide.name,
      description: manifest.guide.description ?? "",
    });
  }
  return declarations;
}

const errors = [];

for (const decl of buildDeclarations(allOffered)) {
  const lines = decl.description.replace(/\r\n/g, "\n").split("\n");
  if (lines.length > 0 && lines[lines.length - 1] === "") {
    lines.pop();
  }
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index];
    let said = line;
    if (index > 0) {
      const sep = line.indexOf(": ");
      if (sep !== -1) {
        said = line.slice(sep + 2);
      }
    }
    const bytes = Buffer.byteLength(said, "utf8");
    if (bytes > MAX_LINE_BYTES) {
      errors.push(
        `${decl.name} description belongs in the guide (${bytes} > ${MAX_LINE_BYTES} bytes): ${said}`,
      );
    }
  }
}

const declarations = buildDeclarations(eagerTools);
let prose = 0;
for (const decl of declarations) {
  const lines = decl.description.replace(/\r\n/g, "\n").split("\n");
  if (lines.length > 0 && lines[lines.length - 1] === "") {
    lines.pop();
  }
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index];
    let said = line;
    if (index > 0) {
      const sep = line.indexOf(": ");
      if (sep !== -1) {
        said = line.slice(sep + 2);
      }
    }
    prose += Buffer.byteLength(said, "utf8");
  }
}

if (prose > MAX_TOTAL_BYTES) {
  errors.push(
    `tool descriptions are paid on every request; explain it in SIKEMUX_GUIDE.md instead (${prose} > ${MAX_TOTAL_BYTES} bytes)`,
  );
}

if (errors.length > 0) {
  console.error(errors.join("\n"));
  process.exit(1);
}

console.log(
  `check-mcp-schemas: ${declarations.length} declarations, ${prose}/${MAX_TOTAL_BYTES} bytes ok`,
);
