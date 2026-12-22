#!/usr/bin/env node
/**
 * Sikemux Track 5 Harness Calibration Eval Runner.
 * Zero external dependencies; uses local `cargo` (via scripts/bin) and `sqlite3` CLI.
 */

import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(here, "../..");
const suitePath = join(here, "suite.json");

function parseArgs(argv) {
  const opts = {
    tier: null,
    dryRun: false,
    kpis: false,
    json: false,
    days: 14,
    db: defaultActivityDb(),
    armA: "main",
    armB: "HEAD",
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--dry-run") opts.dryRun = true;
    else if (arg === "--kpis") opts.kpis = true;
    else if (arg === "--json") opts.json = true;
    else if (arg === "--tier" && argv[i + 1]) opts.tier = Number(argv[++i]);
    else if (arg === "--days" && argv[i + 1]) opts.days = Math.max(1, Number(argv[++i]));
    else if (arg === "--db" && argv[i + 1]) opts.db = argv[++i];
    else if (arg === "--arm-a" && argv[i + 1]) opts.armA = argv[++i];
    else if (arg === "--arm-b" && argv[i + 1]) opts.armB = argv[++i];
    else if (arg === "--help" || arg === "-h") {
      console.log(
        "Usage: node scripts/evals/run_eval.mjs [--dry-run] [--tier 1|2] [--kpis] [--days 14] [--db <activity.sqlite3>] [--arm-a main] [--arm-b HEAD] [--json]",
      );
      process.exit(0);
    } else {
      console.error(`Unknown argument: ${arg}`);
      process.exit(2);
    }
  }
  return opts;
}

function defaultActivityDb() {
  const appSupport = join(homedir(), "Library/Application Support/com.nodelike.sikemux/activity.sqlite3");
  if (existsSync(appSupport)) return appSupport;
  return join(homedir(), ".local/share/sikemux/activity.sqlite3");
}

function loadSuite() {
  const raw = JSON.parse(readFileSync(suitePath, "utf8"));
  if (!Array.isArray(raw.tier1_checks) || raw.tier1_checks.length === 0) {
    throw new Error("suite.json missing tier1_checks");
  }
  if (!Array.isArray(raw.ab_tasks) || raw.ab_tasks.length < 20) {
    throw new Error("suite.json must define at least 20 ab_tasks");
  }
  if (!Array.isArray(raw.behavioral_evals) || raw.behavioral_evals.length < 5) {
    throw new Error("suite.json must define all 5 behavioral_evals");
  }
  return raw;
}

function queryKpis(dbPath, days) {
  if (!existsSync(dbPath)) {
    return { db: dbPath, exists: false, harnesses: {} };
  }
  const todayUtc = Math.floor(Date.now() / 86_400_000);
  const sinceDay = todayUtc - days;
  const sql = `
    SELECT
      harness,
      SUM(asks_opened) AS asks_opened,
      SUM(asks_withdrawn) AS asks_withdrawn,
      SUM(asks_taste_answered) AS asks_taste_answered,
      SUM(asks_taste_picked_first) AS asks_taste_picked_first,
      SUM(completed_works) AS completed_works,
      SUM(work_reopened) AS work_reopened,
      SUM(grader_revisions) AS grader_revisions,
      SUM(tool_calls) AS tool_calls,
      SUM(tool_failures) AS tool_failures,
      SUM(tool_retries_after_error) AS tool_retries_after_error,
      SUM(fresh_input_tokens) AS fresh_input_tokens,
      SUM(cache_read_tokens) AS cache_read_tokens,
      SUM(output_tokens) AS output_tokens,
      SUM(cache_eligible_turns) AS cache_eligible_turns,
      SUM(cache_cliff_turns) AS cache_cliff_turns,
      SUM(cold_rewrites) AS cold_rewrites,
      SUM(guard_blocks) AS guard_blocks,
      SUM(guard_false_blocks) AS guard_false_blocks
    FROM harness_calibration_daily
    WHERE day >= ${sinceDay}
    GROUP BY harness
    ORDER BY harness;
  `;
  const out = execFileSync("sqlite3", ["-json", dbPath, sql], { encoding: "utf8" }).trim();
  const rows = out ? JSON.parse(out) : [];
  const ratio = (num, den) => (den > 0 ? Number((num / den).toFixed(4)) : null);
  const harnesses = {};
  for (const row of rows) {
    const effectiveTokens =
      row.fresh_input_tokens + 0.1 * row.cache_read_tokens + 5.0 * row.output_tokens;
    harnesses[row.harness] = {
      counts: row,
      kpis: {
        ask_interruption_rate: ratio(row.asks_opened, row.completed_works),
        ask_rubber_stamp_rate: ratio(row.asks_taste_picked_first, row.asks_taste_answered),
        ask_withdrawn_rate: ratio(row.asks_withdrawn, row.asks_opened),
        tool_failure_rate: ratio(row.tool_failures, row.tool_calls),
        tool_retry_after_error_rate: ratio(row.tool_retries_after_error, row.tool_failures),
        rework_rate: ratio(row.work_reopened + row.grader_revisions, row.completed_works),
        effective_tokens_per_work: ratio(effectiveTokens, row.completed_works),
        cache_cliff_rate: ratio(row.cache_cliff_turns, row.cache_eligible_turns),
        guard_false_block_rate: ratio(row.guard_false_blocks, row.guard_blocks),
      },
    };
  }
  return { db: dbPath, exists: true, days, since_utc_day: sinceDay, harnesses };
}

function runTier1(suite, dryRun) {
  const env = {
    ...process.env,
    PATH: `${join(repoRoot, "scripts/bin")}:${process.env.PATH ?? ""}`,
  };
  const results = [];
  for (const check of suite.tier1_checks) {
    const args = ["test", "-p", check.crate, check.filter];
    if (dryRun) {
      results.push({ id: check.id, command: `cargo ${args.join(" ")}`, status: "dry_run" });
      continue;
    }
    execFileSync("cargo", args, { cwd: repoRoot, env, stdio: "inherit" });
    results.push({ id: check.id, command: `cargo ${args.join(" ")}`, status: "passed" });
  }
  return results;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const suite = loadSuite();
  const report = {
    suite_version: suite.version,
    ship_gate: suite.ship_gate,
  };

  if (opts.kpis) {
    report.kpis = queryKpis(opts.db, opts.days);
  }
  if (opts.tier === 1 || (opts.dryRun && !opts.kpis && opts.tier === null)) {
    report.tier1 = runTier1(suite, opts.dryRun);
  }
  if (opts.tier === 2 || (opts.dryRun && !opts.kpis && opts.tier === null)) {
    report.tier2 = {
      arm_a: opts.armA,
      arm_b: opts.armB,
      ab_task_count: suite.ab_tasks.length,
      behavioral_evals: suite.behavioral_evals.map((e) => e.id),
      status: opts.dryRun ? "dry_run" : "scaffold_ready",
      note: "Tier 2 live A/B execution requires paired harness runs against sanitized task snapshots and grading against ship_gate.",
    };
  }

  if (opts.json || opts.dryRun || opts.kpis || opts.tier === 2) {
    console.log(JSON.stringify(report, null, 2));
  }
}

main();
