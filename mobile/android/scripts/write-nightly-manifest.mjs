#!/usr/bin/env node
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { parseArgs } from 'node:util';

export function buildNightlyManifest({
  version,
  versionCode,
  commit = '',
  apkUrl,
  apkPath,
  notes = '',
  minVersion = null,
}) {
  if (!version || typeof version !== 'string') {
    throw new Error('version must be a non-empty string');
  }
  const code = Number(versionCode);
  if (!Number.isInteger(code) || code <= 0) {
    throw new Error(`versionCode must be a positive integer, got ${versionCode}`);
  }
  if (!apkUrl || !apkUrl.startsWith('https://')) {
    throw new Error(`apkUrl must use HTTPS, got ${apkUrl}`);
  }
  const apkBytes = readFileSync(apkPath);
  const sizeBytes = statSync(apkPath).size;
  if (sizeBytes <= 0) {
    throw new Error(`APK is empty: ${apkPath}`);
  }
  const sha256 = createHash('sha256').update(apkBytes).digest('hex');
  return {
    version,
    versionCode: code,
    commit,
    apkUrl,
    sha256,
    sizeBytes,
    notes,
    minVersion,
  };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const { values } = parseArgs({
    options: {
      version: { type: 'string' },
      'version-code': { type: 'string' },
      commit: { type: 'string', default: '' },
      'apk-url': { type: 'string' },
      apk: { type: 'string' },
      notes: { type: 'string', default: '' },
      'min-version': { type: 'string' },
      out: { type: 'string' },
    },
  });
  if (!values.version || !values['version-code'] || !values['apk-url'] || !values.apk || !values.out) {
    console.error(
      'usage: write-nightly-manifest.mjs --version <ver> --version-code <int> --apk-url <https://...> --apk <file.apk> --out <nightly-android.json> [--commit <sha>] [--notes <text>] [--min-version <ver>]',
    );
    process.exit(2);
  }
  const manifest = buildNightlyManifest({
    version: values.version,
    versionCode: values['version-code'],
    commit: values.commit,
    apkUrl: values['apk-url'],
    apkPath: resolve(values.apk),
    notes: values.notes,
    minVersion: values['min-version'] ?? null,
  });
  const outPath = resolve(values.out);
  mkdirSync(dirname(outPath), { recursive: true });
  writeFileSync(outPath, `${JSON.stringify(manifest, null, 2)}\n`);
  console.log(`Wrote ${outPath} (${manifest.version}, code ${manifest.versionCode}, ${manifest.sizeBytes} bytes, sha256 ${manifest.sha256})`);
}
