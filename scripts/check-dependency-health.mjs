import { readFile } from "node:fs/promises";
import { spawnSync } from "node:child_process";
import { resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const policy = JSON.parse(
  await readFile(resolve(root, "dependency-audit.json"), "utf8"),
);
const reviewBy = new Date(`${policy.reviewBy}T00:00:00Z`);
if (!Number.isFinite(reviewBy.valueOf()) || reviewBy < new Date()) {
  throw new Error(`dependency warning policy expired on ${policy.reviewBy}`);
}

function run(command, args) {
  const result = spawnSync(command, args, {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 32 * 1024 * 1024,
  });
  if (result.error) throw result.error;
  return result;
}

function parseSemver(version) {
  const match = /^(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$/.exec(version ?? "");
  if (!match) return null;
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

function sameMajorAtLeast(actual, minimum) {
  const a = parseSemver(actual);
  const b = parseSemver(minimum);
  if (!a || !b || a[0] !== b[0]) return false;
  if (a[1] !== b[1]) return a[1] > b[1];
  return a[2] >= b[2];
}

const lockfile = "Cargo.lock";
const observedWarnings = new Set();
const rust = run("cargo", ["audit", "--file", lockfile, "--json"]);
let rustReport;
try {
  rustReport = JSON.parse(rust.stdout);
} catch {
  process.stderr.write(rust.stderr);
  throw new Error(`cargo audit did not return a JSON report for ${lockfile}`);
}
const patchedRules = policy.patchedRustAdvisories ?? {};
const matchedPatched = new Set();
const unpatchedVulnerabilities = [];
for (const entry of rustReport.vulnerabilities?.list ?? []) {
  const id = entry.advisory?.id ?? "unknown";
  const packageName = entry.package?.name ?? "unknown";
  const packageVersion = entry.package?.version ?? "unknown";
  const rule = patchedRules[id];
  const expires = rule ? new Date(`${rule.expires}T00:00:00Z`) : null;
  const covered =
    Boolean(rule) &&
    Number.isFinite(expires?.valueOf()) &&
    expires >= new Date() &&
    packageName === rule.package &&
    sameMajorAtLeast(packageVersion, rule.minVersion);
  if (covered) {
    matchedPatched.add(id);
  } else {
    unpatchedVulnerabilities.push(`${id} (${packageName}@${packageVersion})`);
  }
}
if (
  unpatchedVulnerabilities.length > 0 ||
  (rustReport.vulnerabilities?.found &&
    (rustReport.vulnerabilities?.list?.length ?? 0) === 0)
) {
  const detail =
    unpatchedVulnerabilities.length > 0
      ? `: ${unpatchedVulnerabilities.join(", ")}`
      : "";
  throw new Error(
    `cargo audit found ${unpatchedVulnerabilities.length || rustReport.vulnerabilities.count} vulnerable package(s) in ${lockfile}${detail}`,
  );
}
for (const [id, rule] of Object.entries(patchedRules)) {
  if (!matchedPatched.has(id)) {
    console.warn(
      `advisory: ${id} (${rule.package}>=${rule.minVersion}) is now recognized by RustSec; remove it from patchedRustAdvisories`,
    );
  }
}
const yankedWarnings = [];
for (const [kind, entries] of Object.entries(rustReport.warnings ?? {})) {
  for (const entry of entries) {
    const id = entry.advisory?.id;
    const packageName = entry.package?.name;
    const packageVersion = entry.package?.version;
    if (kind === "yanked" && packageName && packageVersion) {
      yankedWarnings.push(`${packageName}@${packageVersion}`);
      continue;
    }
    if (id) observedWarnings.add(id);
    else if (packageName && packageVersion)
      observedWarnings.add(`cargo:${kind}:${packageName}@${packageVersion}`);
    else
      throw new Error(
        `cargo audit returned an unidentifiable ${kind} warning for ${lockfile}`,
      );
  }
}
if (yankedWarnings.length > 0) {
  console.warn(
    `advisory: yanked Rust crate(s) in ${lockfile}: ${yankedWarnings.join(", ")}`,
  );
}
const allowedWarnings = new Set(Object.keys(policy.allowedRustWarnings ?? {}));
const unexpected = [...observedWarnings].filter(
  (id) => !allowedWarnings.has(id),
);
const stale = [...allowedWarnings].filter((id) => !observedWarnings.has(id));
if (unexpected.length > 0)
  throw new Error(
    `unreviewed Rust dependency warnings: ${unexpected.join(", ")}`,
  );
if (stale.length > 0)
  throw new Error(
    `remove resolved Rust warning exceptions: ${stale.join(", ")}`,
  );

const node = run("pnpm", ["audit", "--prod", "--json"]);
let nodeReport;
try {
  nodeReport = JSON.parse(node.stdout);
} catch {
  process.stderr.write(node.stderr);
  throw new Error("pnpm audit did not return a JSON report");
}
const nodeVulnerabilities = nodeReport.metadata?.vulnerabilities;
const nodeTotal =
  nodeVulnerabilities?.total ?? nodeReport.advisories?.length ?? 0;
if (node.status !== 0 || nodeTotal !== 0)
  throw new Error(
    `pnpm audit found ${nodeTotal} production vulnerability/vulnerabilities`,
  );

console.log(
  `dependency health ok: no known vulnerabilities; ${observedWarnings.size} reviewed Rust warnings expire ${policy.reviewBy}`,
);
