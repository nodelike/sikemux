# Sikemux Harness Calibration Evals (Track 5)

Two-tier evaluation harness for measuring real harness changes against empirical KPIs instead of vibes.

## Tiers

- **Tier 1 (`ALWAYS_PASSES`, CI on every PR, $0 LLM cost):** Deterministic Rust unit tests guarding `PinnedBrief` byte-stability across turns/time/count churn, Antigravity prefix-diff cache-cliff detection, and `harness_calibration_daily` SQLite migrations and KPI aggregation.
- **Tier 2 (`CALIBRATION`, weekly or on harness-prompt/policy PRs):** 20 sanitized production-waste A/B tasks plus 5 behavioral calibration suites (`ask_calibration`, `answer_vs_act`, `frugal_context`, `advisor_restraint`, `grader_fidelity`).

## Ship Gate Rule

Every harness addition (prompt rule, subagent, verifier, compaction change, or policy tweak) must prove one of the following on Tier 2 before landing:

- `>= +5%` task completion rate win at flat or lower token cost, OR
- `>= 15%` effective token reduction (`fresh_input + 0.1 * cache_read + 5 * output`) at flat or higher quality.

If neither threshold is met, delete the addition.

## Usage

```bash
# Validate suite config and print Tier 1/Tier 2 commands (no side effects)
node scripts/evals/run_eval.mjs --dry-run

# Run Tier 1 deterministic CI checks
node scripts/evals/run_eval.mjs --tier 1

# Read the 7 empirical KPIs from local activity.sqlite3
node scripts/evals/run_eval.mjs --kpis --days 14
```
