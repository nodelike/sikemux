#!/usr/bin/env node
// Fails when a file in app/src creates a duplicate composer or an unallowlisted Textarea.
// Chat, rooms, and calls share app/src/chat/composer.rs (Composer / ComposerView).

import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");

const ALLOWED_TEXTAREA_FILES = new Set([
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
    "Mac GPUI surfaces (chat, rooms, calls) must share app/src/chat/composer.rs.",
  );
  process.exit(1);
}
