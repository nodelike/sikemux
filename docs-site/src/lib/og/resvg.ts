import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { initWasm, Resvg } from "@resvg/resvg-wasm";

const require = createRequire(import.meta.url);
const wasmPath = require.resolve("@resvg/resvg-wasm/index_bg.wasm");

let initialized = false;

export async function getResvg() {
  if (!initialized) {
    await initWasm(await readFile(wasmPath));
    initialized = true;
  }
  return Resvg;
}
