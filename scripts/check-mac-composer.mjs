#!/usr/bin/env node
// Fails when a file in app/src creates a duplicate composer or an unallowlisted Textarea.
// Chat and calls share app/src/chat/composer.rs (Composer / ComposerView).

import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");

const ALLOWED_TEXTAREA_FILES = new Set([
  "app/src/bug_ui.rs",
  "app/src/chat/composer.rs",
  "app/src/chat/edit.rs",
  "app/src/chat/cards.rs",
  "app/src/playbook/memory.rs",
  "app/src/playbook/new_trigger.rs",
  "app/src/settings/pages/actions.rs",
  "app/src/settings/pages/agents/setup.rs",
  "app/src/settings/pages/agents/skills.rs",
]);

const ALLOWED_COMPOSER_STRUCT_FILES = new Set([
  "app/src/chat/composer.rs",
  "app/src/chat/composer_tests.rs",
  "app/src/chat/composing.rs",
]);

const ALLOWED_COMPOSER_KEY_CONTEXT_FILES = new Set([
  "app/src/chat/composing.rs",
]);

const TEXTAREA_NEW = /\bTextarea::new\(/;
const COMPOSER_STRUCT = /\bstruct\s+\w*Composer\w*\b/;
const COMPOSER_KEY_CONTEXT = /\.key_context\(\s*"ChatComposer"\s*\)/;

function* rustFiles(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) yield* rustFiles(path);
    else if (entry.name.endsWith(".rs")) yield path;
  }
}

const failures = [];
for (const path of rustFiles(join(root, "app/src"))) {
  const rel = relative(root, path);
  const src = readFileSync(path, "utf8");
  if (TEXTAREA_NEW.test(src) && !ALLOWED_TEXTAREA_FILES.has(rel)) {
    failures.push(
      `${rel}: unallowlisted Textarea::new(; reuse app/src/chat/composer.rs (Composer / ComposerView) for message inputs`,
    );
  }
  if (COMPOSER_STRUCT.test(src) && !ALLOWED_COMPOSER_STRUCT_FILES.has(rel)) {
    failures.push(
      `${rel}: duplicate *Composer* struct; reuse Composer / ComposerView from app/src/chat/composer.rs`,
    );
  }
  if (
    COMPOSER_KEY_CONTEXT.test(src) &&
    !ALLOWED_COMPOSER_KEY_CONTEXT_FILES.has(rel)
  ) {
    failures.push(
      `${rel}: duplicate .key_context("ChatComposer"); only app/src/chat/composing.rs may register it`,
    );
  }
}

if (failures.length) {
  for (const msg of failures) console.error(msg);
  console.error(
    "Mac GPUI surfaces (chat, calls) must share app/src/chat/composer.rs.",
  );
  process.exit(1);
}

// Guard against regressing an opaque full-width dock slab or top hairline behind
// the artifact or ask composer's left/right margins (regressed in b1342767f).
function extractBraceBlock(src, startRegex) {
  const match = startRegex.exec(src);
  if (!match) return null;
  const openIdx = src.indexOf("{", match.index);
  if (openIdx === -1) return null;
  let depth = 0;
  for (let i = openIdx; i < src.length; i++) {
    if (src[i] === "{") depth++;
    else if (src[i] === "}") {
      depth--;
      if (depth === 0) return src.slice(openIdx, i + 1);
    }
  }
  return null;
}

const dockFailures = [];

const callsPagePath = join(root, "app/src/calls/page.rs");
const callsPage = readFileSync(callsPagePath, "utf8");

const footBlock = extractBraceBlock(
  callsPage,
  /\bimpl\s+Render\s+for\s+Foot\b/,
);
if (!footBlock) {
  dockFailures.push(
    "app/src/calls/page.rs: missing `impl Render for Foot` block",
  );
} else {
  if (/\.bg\(/.test(footBlock)) {
    dockFailures.push(
      "app/src/calls/page.rs (Foot::render): outer artifact composer wrapper must not set .bg(...); keep transparent sides over the artifact",
    );
  }
  if (/\.border_t\(/.test(footBlock)) {
    dockFailures.push(
      "app/src/calls/page.rs (Foot::render): outer artifact composer wrapper must not add a full-width .border_t(...) bar",
    );
  }
  if (!/\.absolute\(/.test(footBlock) || !/\.bottom_0\(/.test(footBlock)) {
    dockFailures.push(
      "app/src/calls/page.rs (Foot::render): artifact composer must float (.absolute().bottom_0()) over the artifact with transparent sides",
    );
  }
  if (
    !/engine\.set_foot\(/.test(footBlock) ||
    /engine\.set_foot\([^,]+,\s*0(?:\.0?)?\s*\)/.test(footBlock)
  ) {
    dockFailures.push(
      "app/src/calls/page.rs (Foot::render): must pass measured composer height to engine.set_foot(...) (never hardcoded 0.)",
    );
  }
}

const composerRowBlock = extractBraceBlock(callsPage, /\bfn\s+composer_row\b/);
if (!composerRowBlock) {
  dockFailures.push("app/src/calls/page.rs: missing `fn composer_row` block");
} else {
  if (
    /\.bg\(/.test(composerRowBlock) ||
    /\.border_t\(/.test(composerRowBlock)
  ) {
    dockFailures.push(
      "app/src/calls/page.rs (composer_row): ask/story-deck composer dock must not set .bg(...) or .border_t(...)",
    );
  }
}

const deskPath = join(root, "app/src/desk/render.rs");
const deskSrc = readFileSync(deskPath, "utf8");
const pagesDeskBlock = extractBraceBlock(deskSrc, /\bfn\s+pages_desk\b/);
if (!pagesDeskBlock) {
  dockFailures.push("app/src/desk/render.rs: missing `fn pages_desk` block");
} else {
  const footIdx = pagesDeskBlock.indexOf(".children(foot)");
  const bodyChildIdx = pagesDeskBlock.indexOf(".child(body)");
  if (footIdx === -1) {
    dockFailures.push(
      "app/src/desk/render.rs (pages_desk): missing `.children(foot)` in artifact body",
    );
  } else if (bodyChildIdx !== -1 && footIdx > bodyChildIdx) {
    dockFailures.push(
      "app/src/desk/render.rs (pages_desk): `.children(foot)` must float inside `body`, not as a sibling footer below `.child(body)`",
    );
  }
}

if (dockFailures.length) {
  for (const msg of dockFailures) console.error(msg);
  console.error(
    "Mac composer docks must keep transparent sides (no full-width opaque bar behind the composer).",
  );
  process.exit(1);
}
