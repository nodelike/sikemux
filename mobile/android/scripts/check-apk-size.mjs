#!/usr/bin/env node
// Hard CI budget and alignment gate for the native Android release APK.
// Verifies:
// 1. Total APK size <= 15 MB (15,728,640 bytes) with per-category breakdown.
// 2. zipalign -c -P 16 4 passes (Android 15 16 KB uncompressed .so page alignment).
// 3. Every embedded ELF .so has LOAD segments aligned to >= 16 KB (0x4000).

import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { inflateRawSync } from 'node:zlib';

const DEFAULT_MAX_BYTES = 15 * 1024 * 1024;
const REQUIRED_ELF_ALIGN = 0x4000;

function parseArgs(argv) {
  let apkPath = null;
  let maxBytes = DEFAULT_MAX_BYTES;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--max-bytes') {
      maxBytes = Number(argv[i + 1]);
      if (!Number.isFinite(maxBytes) || maxBytes <= 0) {
        throw new Error(`Invalid --max-bytes value: ${argv[i + 1]}`);
      }
      i += 1;
    } else if (arg === '-h' || arg === '--help') {
      console.log('Usage: check-apk-size.mjs [path/to/app.apk] [--max-bytes 15728640]');
      process.exit(0);
    } else if (!arg.startsWith('-')) {
      apkPath = arg;
    } else {
      throw new Error(`Unknown option: ${arg}`);
    }
  }
  return { apkPath, maxBytes };
}

function findDefaultApk() {
  const androidDir = resolve(import.meta.dirname, '..');
  const releaseDir = resolve(androidDir, 'app/build/outputs/apk/prod/release');
  if (!existsSync(releaseDir)) return null;
  const apks = readdirSync(releaseDir)
    .filter((name) => name.endsWith('.apk'))
    .sort();
  const arm64 = apks.find((name) => name.includes('arm64-v8a'));
  const chosen = arm64 ?? apks[0];
  return chosen ? resolve(releaseDir, chosen) : null;
}

function sdkRoot() {
  return process.env.ANDROID_HOME ?? process.env.ANDROID_SDK_ROOT ?? join(homedir(), 'Library/Android/sdk');
}

function newestDir(parent) {
  if (!existsSync(parent)) return null;
  const entries = readdirSync(parent)
    .filter((name) => statSync(join(parent, name)).isDirectory())
    .sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
  return entries.length ? join(parent, entries.at(-1)) : null;
}

function which(name) {
  try {
    return execFileSync('which', [name], { encoding: 'utf8' }).trim();
  } catch {
    return null;
  }
}

function findZipalign() {
  const onPath = which('zipalign');
  if (onPath) return onPath;
  const buildTools = newestDir(join(sdkRoot(), 'build-tools'));
  if (buildTools) {
    const candidate = join(buildTools, 'zipalign');
    if (existsSync(candidate)) return candidate;
  }
  throw new Error('zipalign not found on PATH or under ANDROID_HOME/build-tools');
}

function findReadelf() {
  const ndkRoot = process.env.ANDROID_NDK_HOME ?? process.env.ANDROID_NDK_ROOT ?? newestDir(join(sdkRoot(), 'ndk'));
  if (ndkRoot) {
    const prebuiltDir = join(ndkRoot, 'toolchains/llvm/prebuilt');
    if (existsSync(prebuiltDir)) {
      for (const host of readdirSync(prebuiltDir)) {
        const candidate = join(prebuiltDir, host, 'bin/llvm-readelf');
        if (existsSync(candidate)) return candidate;
      }
    }
  }
  for (const tool of ['llvm-readelf', 'readelf', 'greadelf']) {
    const found = which(tool);
    if (found) return found;
  }
  throw new Error('llvm-readelf / readelf not found in ANDROID_NDK_HOME or on PATH');
}

function parseZipEntries(buf) {
  let eocdOffset = -1;
  const minOffset = Math.max(0, buf.length - 65557);
  for (let i = buf.length - 22; i >= minOffset; i -= 1) {
    if (buf.readUInt32LE(i) === 0x06054b50) {
      eocdOffset = i;
      break;
    }
  }
  if (eocdOffset < 0) throw new Error('Not a valid ZIP/APK (missing EOCD)');

  const totalEntries = buf.readUInt16LE(eocdOffset + 10);
  const cdOffset = buf.readUInt32LE(eocdOffset + 16);
  const entries = [];
  let pos = cdOffset;

  for (let i = 0; i < totalEntries; i += 1) {
    if (buf.readUInt32LE(pos) !== 0x02014b50) {
      throw new Error(`Invalid ZIP central directory entry at offset ${pos}`);
    }
    const method = buf.readUInt16LE(pos + 10);
    const compressedSize = buf.readUInt32LE(pos + 20);
    const uncompressedSize = buf.readUInt32LE(pos + 24);
    const nameLen = buf.readUInt16LE(pos + 28);
    const extraLen = buf.readUInt16LE(pos + 30);
    const commentLen = buf.readUInt16LE(pos + 32);
    const localHeaderOffset = buf.readUInt32LE(pos + 42);
    const name = buf.subarray(pos + 46, pos + 46 + nameLen).toString('utf8');
    entries.push({
      name,
      method,
      compressedSize,
      uncompressedSize,
      localHeaderOffset,
    });
    pos += 46 + nameLen + extraLen + commentLen;
  }
  return entries;
}

function extractEntry(buf, entry) {
  const offset = entry.localHeaderOffset;
  if (buf.readUInt32LE(offset) !== 0x04034b50) {
    throw new Error(`Invalid local file header for ${entry.name}`);
  }
  const nameLen = buf.readUInt16LE(offset + 26);
  const extraLen = buf.readUInt16LE(offset + 28);
  const dataStart = offset + 30 + nameLen + extraLen;
  const raw = buf.subarray(dataStart, dataStart + entry.compressedSize);
  if (entry.method === 0) return raw;
  if (entry.method === 8) return inflateRawSync(raw);
  throw new Error(`Unsupported ZIP compression method ${entry.method} for ${entry.name}`);
}

function categoryOf(name) {
  if (name.endsWith('.so')) return '.so';
  if (name.endsWith('.dex')) return '.dex';
  if (name.startsWith('res/') || name === 'resources.arsc') return 'res/';
  if (name.startsWith('assets/')) return 'assets/';
  return 'other';
}

function formatMiB(bytes) {
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

function formatKiB(bytes) {
  return `${(bytes / 1024).toFixed(1)} KiB`;
}

function verifyElfAlignment(readelf, buf, soEntries) {
  const failures = [];
  const tempDir = mkdtempSync(join(tmpdir(), 'sikemux-apk-elf-'));
  try {
    for (const entry of soEntries) {
      const outPath = join(tempDir, entry.name.replaceAll('/', '_') || basename(entry.name));
      writeFileSync(outPath, extractEntry(buf, entry));
      const out = execFileSync(readelf, ['-l', outPath], {
        encoding: 'utf8',
      });
      const loadLines = out.split('\n').filter((line) => /^\s*LOAD\b/.test(line));
      if (loadLines.length === 0) {
        failures.push(`${entry.name}: no LOAD segments found`);
        continue;
      }
      const aligns = [];
      for (const line of loadLines) {
        const match = /0x([0-9a-fA-F]+)\s*$/.exec(line.trim());
        if (!match) {
          failures.push(`${entry.name}: could not parse LOAD align: ${line}`);
          continue;
        }
        const align = Number.parseInt(match[1], 16);
        aligns.push(align);
        if (align < REQUIRED_ELF_ALIGN || align % REQUIRED_ELF_ALIGN !== 0) {
          failures.push(`${entry.name}: LOAD segment align 0x${align.toString(16)} < 0x${REQUIRED_ELF_ALIGN.toString(16)} (16 KB)`);
        }
      }
      const minAlign = Math.min(...aligns);
      console.log(
        `  ELF ${entry.name}: ${loadLines.length} LOAD segments, min Align 0x${minAlign.toString(16)} (${minAlign >= REQUIRED_ELF_ALIGN ? 'OK' : 'FAIL'})`,
      );
    }
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
  return failures;
}

const { apkPath: givenApk, maxBytes } = parseArgs(process.argv.slice(2));
const apkPath = givenApk ? resolve(givenApk) : findDefaultApk();

if (!apkPath || !existsSync(apkPath)) {
  console.error(`APK not found${apkPath ? `: ${apkPath}` : ' (pass APK path or build prodRelease first)'}`);
  process.exit(1);
}

const apkBuf = readFileSync(apkPath);
const totalBytes = apkBuf.length;
const entries = parseZipEntries(apkBuf);

const totals = {
  '.so': { compressed: 0, uncompressed: 0, count: 0 },
  '.dex': { compressed: 0, uncompressed: 0, count: 0 },
  'res/': { compressed: 0, uncompressed: 0, count: 0 },
  'assets/': { compressed: 0, uncompressed: 0, count: 0 },
  other: { compressed: 0, uncompressed: 0, count: 0 },
};

for (const entry of entries) {
  const cat = totals[categoryOf(entry.name)];
  cat.compressed += entry.compressedSize;
  cat.uncompressed += entry.uncompressedSize;
  cat.count += 1;
}

console.log(`APK: ${apkPath}`);
console.log(
  `Size: ${totalBytes.toLocaleString()} bytes (${formatMiB(totalBytes)}) / budget ${maxBytes.toLocaleString()} bytes (${formatMiB(maxBytes)})`,
);
console.log('\nCategory breakdown:');
for (const [cat, stats] of Object.entries(totals)) {
  const pct = ((stats.compressed / totalBytes) * 100).toFixed(1).padStart(5);
  console.log(
    `  ${cat.padEnd(8)} ${formatMiB(stats.compressed).padStart(10)} (${pct}%)  raw ${formatMiB(stats.uncompressed).padStart(10)}  [${stats.count} entries]`,
  );
}

const soEntries = entries.filter((e) => e.name.endsWith('.so')).sort((a, b) => b.compressedSize - a.compressedSize);
if (soEntries.length) {
  console.log('\nNative libraries:');
  for (const so of soEntries) {
    const mode = so.method === 0 ? 'stored' : 'deflated';
    console.log(`  ${so.name}: ${formatKiB(so.compressedSize)} (${mode}, raw ${formatKiB(so.uncompressedSize)})`);
  }
}

const errors = [];

if (totalBytes > maxBytes) {
  errors.push(`APK size ${totalBytes} bytes (${formatMiB(totalBytes)}) exceeds budget ${maxBytes} bytes (${formatMiB(maxBytes)})`);
}

const zipalign = findZipalign();
try {
  execFileSync(zipalign, ['-c', '-P', '16', '4', apkPath], {
    stdio: 'pipe',
  });
  console.log('\nzipalign -c -P 16 4: OK');
} catch (error) {
  const detail = error.stderr?.toString().trim() || error.message;
  errors.push(`zipalign -c -P 16 4 failed: ${detail}`);
}

if (soEntries.length) {
  console.log('\nELF 16 KB LOAD alignment:');
  const readelf = findReadelf();
  errors.push(...verifyElfAlignment(readelf, apkBuf, soEntries));
}

if (errors.length) {
  console.error('\nAPK check FAILED:');
  for (const err of errors) console.error(`  - ${err}`);
  process.exit(1);
}

console.log('\nAPK check PASSED.');
