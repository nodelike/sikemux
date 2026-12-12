#!/usr/bin/env node
// Writes the types clients read the core's JSON with, from the Rust that
// serializes it: TypeScript for the phone and the web, Swift for iOS and the
// notch, and Kotlin for Android. Reads serde declarations directly and fails
// on unknown attributes. Leaves outputs untouched while contents match.

import { mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { OUTPUTS } from "./wire/config.mjs";
import { emitPhoneKotlin } from "./wire/emit-kotlin.mjs";
import {
  emitCardSwift,
  emitNotchSwift,
  emitPhoneAndGlanceSwift,
} from "./wire/emit-swift.mjs";
import { emitTypeScript } from "./wire/emit-ts.mjs";
import { loadWireContext } from "./wire/parse.mjs";
import { phoneShapes } from "./wire/shapes.mjs";

const shapesIndex = process.argv.indexOf("--shapes");
const shapesOf = shapesIndex >= 0 ? process.argv[shapesIndex + 1] : undefined;
const checkOnly = process.argv.includes("--check");
const root = resolve(shapesOf ?? resolve(import.meta.dirname, ".."));

const ctx = await loadWireContext(root, { shapesOf });

async function emit(path, contents) {
  const full = resolve(root, path);
  let actual = null;
  try {
    actual = await readFile(full, "utf8");
  } catch (error) {
    if (error?.code !== "ENOENT") throw error;
  }
  if (actual === contents) return;
  await mkdir(dirname(full), { recursive: true });
  await writeFile(full, contents);
}

if (shapesOf) {
  process.stdout.write(JSON.stringify(phoneShapes(ctx)));
} else {
  const { phone, glance } = await emitPhoneAndGlanceSwift(ctx);
  const outputs = [
    [OUTPUTS.ts, await emitTypeScript(ctx)],
    [OUTPUTS.phone, phone],
    [OUTPUTS.notch, emitNotchSwift(ctx)],
    [OUTPUTS.cardSwift, emitCardSwift(ctx)],
    [OUTPUTS.glanceSwift, glance],
    [OUTPUTS.androidKotlin, await emitPhoneKotlin(ctx)],
  ];
  if (!checkOnly) {
    for (const [path, contents] of outputs) {
      await emit(path, contents);
    }
  }
}
