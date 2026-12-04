import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { basename, join, relative, resolve } from "node:path";
import test from "node:test";

const root = resolve(import.meta.dirname, "../..");
const iosSourceRoot = join(root, "mobile/ios/Sikemux");

const composerPrimitivePattern =
  /\b(ComposerCard|ComposerAttachments|ComposerInput|AttachSheet|SendCircle)\s*\(|\.\s*attachSheet\s*\(/g;
const composerTypeDeclPattern = /\b(?:struct|class)\s+\w*Composer\b/;
const rawTextInputPattern = /\b(TextField|TextEditor)\s*\(|\bUITextView\b/g;
const multilineInputPattern = /\bTextEditor\s*\(|\bUITextView\b/g;

const primitiveAllowlist = new Set(["Devices/NewChatScreen.swift"]);
const textViewAllowlist = new Set(["Calls/SecretField.swift"]);

function walkSwiftFiles(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      walkSwiftFiles(full, out);
    } else if (entry.name.endsWith(".swift")) {
      out.push(full);
    }
  }
  return out;
}

function stripSwiftComments(source) {
  let out = "";
  let i = 0;
  let blockDepth = 0;
  let inLineComment = false;
  let inString = false;

  while (i < source.length) {
    const ch = source[i];
    const next = source[i + 1];

    if (inLineComment) {
      if (ch === "\n") {
        inLineComment = false;
        out += "\n";
      }
      i += 1;
      continue;
    }

    if (blockDepth > 0) {
      if (ch === "/" && next === "*") {
        blockDepth += 1;
        i += 2;
      } else if (ch === "*" && next === "/") {
        blockDepth -= 1;
        i += 2;
      } else {
        if (ch === "\n") out += "\n";
        i += 1;
      }
      continue;
    }

    if (inString) {
      out += ch;
      if (ch === "\\" && next !== undefined) {
        out += next;
        i += 2;
        continue;
      }
      if (ch === '"') inString = false;
      i += 1;
      continue;
    }

    if (ch === "/" && next === "/") {
      inLineComment = true;
      i += 2;
      continue;
    }

    if (ch === "/" && next === "*") {
      blockDepth = 1;
      i += 2;
      continue;
    }

    if (ch === '"') {
      inString = true;
      out += ch;
      i += 1;
      continue;
    }

    out += ch;
    i += 1;
  }

  return out;
}

function uniqueMatches(text, pattern) {
  const seen = new Set();
  for (const match of text.matchAll(pattern)) {
    seen.add(match[0].replace(/\s+/g, ""));
  }
  return [...seen];
}

test("iOS shared composer entrypoints exist under Chat/Composer/", () => {
  const composer = stripSwiftComments(
    readFileSync(join(iosSourceRoot, "Chat/Composer/Composer.swift"), "utf8"),
  );
  const replyComposer = stripSwiftComments(
    readFileSync(
      join(iosSourceRoot, "Chat/Composer/ReplyComposer.swift"),
      "utf8",
    ),
  );

  assert.match(composer, /\bstruct\s+Composer\s*:/);
  assert.match(replyComposer, /\bstruct\s+ReplyComposer\s*:/);
  assert.match(replyComposer, /\bstruct\s+DraftReplyComposer\s*:/);
});

test("non-composer iOS SwiftUI views reuse Chat/Composer/ instead of building bespoke composers", () => {
  const violations = [];

  for (const file of walkSwiftFiles(iosSourceRoot)) {
    const rel = relative(iosSourceRoot, file).replaceAll("\\", "/");
    if (rel.startsWith("Chat/Composer/")) continue;

    const code = stripSwiftComments(readFileSync(file, "utf8"));

    if (!primitiveAllowlist.has(rel)) {
      for (const hit of uniqueMatches(code, composerPrimitivePattern)) {
        violations.push(
          `${rel} must reuse DraftReplyComposer, ReplyComposer, or Composer from Chat/Composer/ instead of assembling '${hit}' directly`,
        );
      }
    }

    if (
      basename(file).includes("Composer") ||
      composerTypeDeclPattern.test(code)
    ) {
      for (const hit of uniqueMatches(code, rawTextInputPattern)) {
        violations.push(
          `${rel} must reuse Chat/Composer/ instead of building a bespoke composer with '${hit}'`,
        );
      }
    }

    if (!textViewAllowlist.has(rel)) {
      for (const hit of uniqueMatches(code, multilineInputPattern)) {
        violations.push(
          `${rel} must reuse Chat/Composer/ instead of introducing a bespoke multiline editor '${hit}'`,
        );
      }
    }
  }

  assert.deepEqual(
    violations,
    [],
    `iOS shared-composer architecture check failed:\n${violations.map((v) => ` - ${v}`).join("\n")}`,
  );
});
