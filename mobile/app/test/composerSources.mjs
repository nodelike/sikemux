import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const appRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');

export function readAppSource(rel) {
  return readFileSync(resolve(appRoot, rel), 'utf8');
}
