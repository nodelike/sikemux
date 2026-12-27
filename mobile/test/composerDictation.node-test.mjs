import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { basename, join, relative, resolve } from "node:path";
import test from "node:test";

const root = resolve(import.meta.dirname, "../..");

const phones = {
  Android: {
    source: join(root, "mobile/android/app/src/main/java/com/nodelike/sikemux"),
    extension: ".kt",
    box: "chat/composer/ComposerBox.kt",
    reply: "chat/composer/DraftReplyComposer.kt",
    input: /\bComposerInput\s*\(/,
    surfaces: {
      Chat: { file: "chat/composer/Composer.kt", on: "ComposerBox", target: "chat" },
      "New Chat": { file: "chat/composer/NewChatBox.kt", on: "ComposerBox", target: "newChat" },
      Artifact: { file: "artifacts/ArtifactComposerBar.kt", on: "DraftReplyComposer", target: "artifact" },
      Ask: { file: "asks/StoryDeckComposer.kt", on: "DraftReplyComposer", target: "ask" },
      "Work request note": { file: "asks/WorkCallDock.kt", on: "ComposerBox", target: "ask" },
    },
  },
  iOS: {
    source: join(root, "mobile/ios/Sikemux"),
    extension: ".swift",
    box: "Chat/Composer/ComposerBox.swift",
    reply: "Chat/Composer/ReplyComposer.swift",
    input: /\bComposerInput\s*\(/,
    surfaces: {
      Chat: { file: "Chat/Composer/Composer.swift", on: "ComposerBox", target: "chat" },
      "New Chat": { file: "Chat/Composer/NewChatBox.swift", on: "ComposerBox", target: "newChat" },
      Artifact: { file: "Artifacts/ArtifactComposerBar.swift", on: "DraftReplyComposer", target: "artifact" },
      Ask: { file: "Calls/StoryDeckComposer.swift", on: "DraftReplyComposer", target: "ask" },
      "Work request note": { file: "Calls/WorkCallCard.swift", on: "ComposerBox", target: "ask" },
    },
  },
};

const code = (path) =>
  readFileSync(path, "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/(^|\s)\/\/.*$/gm, "$1");

function files(dir, extension) {
  return readdirSync(dir, { recursive: true })
    .filter((name) => name.endsWith(extension))
    .map((name) => join(dir, name));
}

for (const [phone, { source, extension, box, reply, input, surfaces }] of Object.entries(phones)) {
  const read = (file) => code(join(source, file));

  test(`${phone}: the shared composer box always has the mic, the listening bar and the voice banner`, () => {
    const shared = read(box);
    for (const part of [/\bDictateButton\s*\(/, /\bComposerDictation\s*\(/, /\bComposerVoiceBanner\s*\(/, input]) {
      assert.match(shared, part, `${box} lost ${part}`);
    }
    assert.match(read(reply), /\bComposerBox\s*\(/, `${reply} must draw the shared box`);
  });

  for (const [surface, { file, on, target }] of Object.entries(surfaces)) {
    test(`${phone}: ${surface} is written in the shared composer and can be dictated into`, () => {
      const text = read(file);
      assert.match(text, new RegExp(`\\b${on}\\s*\\(`), `${file} must use ${on}`);
      assert.match(
        text,
        new RegExp(`(?:DictationTarget|target:)[^\\n]*\\.${target}\\s*\\(`),
        `${file} must say its dictated words are for the ${surface} composer`,
      );
    });
  }

  test(`${phone}: nothing but the shared box holds a composer's input or mic`, () => {
    const owners = { input: [], mic: [], composers: [] };
    const known = new Set([box, reply, ...Object.values(surfaces).map(({ file }) => file)]);
    for (const path of files(source, extension)) {
      const file = relative(source, path).replaceAll("\\", "/");
      const text = code(path)
        .replace(/\b(?:fun|struct)\s+\w+/g, "");
      if (input.test(text)) owners.input.push(file);
      if (/\bDictateButton\s*\(/.test(text)) owners.mic.push(file);
      const composes = /\b(?:ComposerBox|DraftReplyComposer)\s*\(/.test(text);
      const handmade =
        /Composer|NewChat/.test(basename(file)) &&
        /\b(?:BasicTextField|OutlinedTextField|TextField|TextEditor)\s*\(/.test(text) &&
        !/ComposerInput\.(?:kt|swift)$/.test(file);
      if (handmade || (composes && !known.has(file))) owners.composers.push(file);
    }
    assert.deepEqual(owners.input, [box], "a composer draws its own input instead of ComposerBox");
    assert.deepEqual(owners.mic, [box], "a composer draws its own mic instead of ComposerBox");
    assert.deepEqual(owners.composers, [], "a new composer: add it to this check's surfaces, on the shared box");
  });
}
