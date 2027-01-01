//! `sikemux friction digest`: local zero-prompt friction summary over the
//! SQLite Work Graph (`work_graph.sqlite3`) and Evolution Ledger.

use std::env;
use std::fmt::Write as _;
use std::path::PathBuf;

use sikemux_core::work_graph::{digest_for_data_dir, FrictionDigest, NamedCount};

const DEFAULT_WINDOW_DAYS: u32 = 7;
const MAX_WINDOW_DAYS: u32 = 3650;
const TOP_ITEMS: usize = 5;

const USAGE: &str =
    "usage: sikemux friction digest [--window 7d | --days N] [--data-dir PATH] [--json]";

pub(super) fn friction(args: &[String]) -> Result<i32, String> {
    let Some((subcommand, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    match subcommand.as_str() {
        "digest" => digest(rest),
        other => Err(format!("unknown friction subcommand {other}; {USAGE}")),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct DigestOptions {
    window_days: u32,
    data_dir: Option<PathBuf>,
    json: bool,
}

fn parse_digest_args(args: &[String]) -> Result<DigestOptions, String> {
    let mut window_days = DEFAULT_WINDOW_DAYS;
    let mut data_dir = None;
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--window" | "-w" => {
                let raw = iter
                    .next()
                    .ok_or("--window expects a duration in days (for example: 7d or 30d)")?;
                window_days = parse_window_days(raw)?;
            }
            "--days" => {
                let raw = iter
                    .next()
                    .ok_or("--days expects a positive integer number of days")?;
                window_days = parse_window_days(raw)?;
            }
            "--data-dir" => {
                let raw = iter.next().ok_or("--data-dir expects a directory path")?;
                if raw.is_empty() {
                    return Err("--data-dir cannot be empty".into());
                }
                data_dir = Some(PathBuf::from(raw));
            }
            "--json" => json = true,
            value => {
                if let Some(raw) = value.strip_prefix("--window=") {
                    window_days = parse_window_days(raw)?;
                } else if let Some(raw) = value.strip_prefix("--days=") {
                    window_days = parse_window_days(raw)?;
                } else if let Some(raw) = value.strip_prefix("--data-dir=") {
                    if raw.is_empty() {
                        return Err("--data-dir cannot be empty".into());
                    }
                    data_dir = Some(PathBuf::from(raw));
                } else {
                    return Err(format!(
                        "unknown option for friction digest: {value}; {USAGE}"
                    ));
                }
            }
        }
    }
    Ok(DigestOptions {
        window_days,
        data_dir,
        json,
    })
}

fn parse_window_days(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    let numeric = trimmed
        .strip_suffix('d')
        .or_else(|| trimmed.strip_suffix('D'))
        .unwrap_or(trimmed);
    let days: u32 = numeric
        .parse()
        .map_err(|_| format!("invalid window '{raw}'; expected days like 7d, 14d, or 30"))?;
    if days == 0 || days > MAX_WINDOW_DAYS {
        return Err(format!(
            "window '{raw}' must be between 1 and {MAX_WINDOW_DAYS} days"
        ));
    }
    Ok(days)
}

fn resolve_data_dir(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    if let Some(from_env) = env::var_os("SIKEMUX_DATA_DIR") {
        if !from_env.is_empty() {
            return Ok(PathBuf::from(from_env));
        }
    }
    crate::login_item::data_dir().ok_or_else(|| "data directory is unavailable".into())
}

fn digest(args: &[String]) -> Result<i32, String> {
    let options = parse_digest_args(args)?;
    let data_dir = resolve_data_dir(options.data_dir)?;
    let report = digest_for_data_dir(&data_dir, options.window_days)?;
    if options.json {
        let json = sikemux_base::json::to_string_pretty(&report)
            .map_err(|error| format!("serialize friction digest: {error}"))?;
        sikemux_hostkit::outln!("{json}");
    } else {
        sikemux_hostkit::out!("{}", format_digest(&report));
    }
    Ok(0)
}

fn format_digest(digest: &FrictionDigest) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Friction digest (last {}d, {} structural events)",
        digest.window_days, digest.total_events
    );

    let evo = &digest.evolution_summary;
    let evo_total = evo.proposed + evo.applied + evo.rolled_back + evo.rejected;
    if digest.total_events == 0 && evo_total == 0 {
        let _ = writeln!(
            out,
            "No friction events recorded in this window (zero-prompt structural log only)."
        );
        return out;
    }

    let _ = writeln!(out, "  Work reopens          {}", digest.work_reopened);
    let _ = writeln!(out, "  Check overrides       {}", digest.check_overrides);

    if digest.ask_total == 0 {
        let _ = writeln!(out, "  Asks                  0");
    } else {
        let pct = digest
            .ask_low_scrutiny
            .saturating_mul(100)
            .checked_div(digest.ask_total)
            .unwrap_or(0);
        let mut details = vec![format!("{} low-scrutiny ({pct}%)", digest.ask_low_scrutiny)];
        if digest.ask_withdrawn > 0 {
            details.push(format!("{} withdrawn", digest.ask_withdrawn));
        }
        if let Some(median) = digest.ask_median_dwell_ms {
            details.push(format!("median dwell {}", format_duration_ms(median)));
        }
        if let Some(avg) = digest.ask_avg_dwell_ms {
            details.push(format!("avg {}", format_duration_ms(avg)));
        }
        let _ = writeln!(
            out,
            "  Asks                  {} ({})",
            digest.ask_total,
            details.join(", ")
        );
    }

    if digest.browser_takeovers == 0 {
        let _ = writeln!(out, "  Browser takeovers     0");
    } else {
        let mut details = vec![format!(
            "total {}",
            format_duration_ms(digest.browser_takeover_total_dwell_ms)
        )];
        if let Some(avg) = digest.browser_takeover_avg_dwell_ms {
            details.push(format!("avg {}", format_duration_ms(avg)));
        }
        let _ = writeln!(
            out,
            "  Browser takeovers     {} ({})",
            digest.browser_takeovers,
            details.join(", ")
        );
        if !digest.browser_takeover_domains.is_empty() {
            let _ = writeln!(
                out,
                "    domains             {}",
                format_named_counts(&digest.browser_takeover_domains, TOP_ITEMS)
            );
        }
        if !digest.browser_takeover_reasons.is_empty() {
            let _ = writeln!(
                out,
                "    reasons             {}",
                format_named_counts(&digest.browser_takeover_reasons, TOP_ITEMS)
            );
        }
    }

    let _ = writeln!(
        out,
        "  Work -> Chat bounces  {}",
        digest.work_to_chat_bounces
    );

    write_count_with_breakdown(
        &mut out,
        "Executor switches",
        digest.executor_switches,
        &digest.executor_switches_by_kind,
    );
    write_count_with_breakdown(
        &mut out,
        "Baton hops",
        digest.baton_hops,
        &digest.baton_hops_by_kind,
    );
    write_count_with_breakdown(
        &mut out,
        "Drafts abandoned",
        digest.drafts_abandoned,
        &digest.drafts_abandoned_by_kind,
    );

    if !digest.by_harness.is_empty() {
        let _ = writeln!(
            out,
            "  By harness            {}",
            format_named_counts(&digest.by_harness, TOP_ITEMS)
        );
    }

    let _ = writeln!(
        out,
        "  Evolution ledger      {} proposed, {} applied, {} rolled back, {} rejected",
        evo.proposed, evo.applied, evo.rolled_back, evo.rejected
    );

    out
}

fn write_count_with_breakdown(out: &mut String, label: &str, total: u64, items: &[NamedCount]) {
    if total == 0 || items.is_empty() {
        let _ = writeln!(out, "  {label:<22}{total}");
    } else {
        let _ = writeln!(
            out,
            "  {label:<22}{total} ({})",
            format_named_counts(items, TOP_ITEMS)
        );
    }
}

fn format_named_counts(items: &[NamedCount], limit: usize) -> String {
    items
        .iter()
        .take(limit)
        .map(|entry| format!("{}: {}", entry.name, entry.count))
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_duration_ms(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else {
        let total_secs = ms / 1_000;
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        format!("{mins}m {secs}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_core::work_graph::EvolutionSummary;

    #[test]
    fn parses_window_variants_and_rejects_invalid_values() {
        assert_eq!(parse_window_days("7d").unwrap(), 7);
        assert_eq!(parse_window_days("14D").unwrap(), 14);
        assert_eq!(parse_window_days("30").unwrap(), 30);
        assert!(parse_window_days("0d").is_err());
        assert!(parse_window_days("0").is_err());
        assert!(parse_window_days("9999d").is_err());
        assert!(parse_window_days("7h").is_err());
        assert!(parse_window_days("abc").is_err());

        let parsed = parse_digest_args(&[
            "--window".into(),
            "14d".into(),
            "--data-dir=/tmp/work-graph".into(),
            "--json".into(),
        ])
        .unwrap();
        assert_eq!(
            parsed,
            DigestOptions {
                window_days: 14,
                data_dir: Some(PathBuf::from("/tmp/work-graph")),
                json: true,
            }
        );
    }

    #[test]
    fn formats_empty_and_populated_friction_digests() {
        let empty = FrictionDigest {
            window_days: 7,
            ..FrictionDigest::default()
        };
        let rendered_empty = format_digest(&empty);
        assert!(rendered_empty.contains("last 7d, 0 structural events"));
        assert!(rendered_empty.contains("No friction events recorded"));

        let populated = FrictionDigest {
            window_days: 7,
            total_events: 18,
            work_reopened: 2,
            check_overrides: 1,
            ask_total: 4,
            ask_low_scrutiny: 3,
            ask_withdrawn: 1,
            ask_median_dwell_ms: Some(1_200),
            ask_avg_dwell_ms: Some(1_800),
            browser_takeovers: 2,
            browser_takeover_total_dwell_ms: 95_000,
            browser_takeover_avg_dwell_ms: Some(47_500),
            browser_takeover_domains: vec![NamedCount {
                name: "console.cloud.google.com".into(),
                count: 2,
            }],
            browser_takeover_reasons: vec![NamedCount {
                name: "auth_wall".into(),
                count: 2,
            }],
            executor_switches: 3,
            executor_switches_by_kind: vec![NamedCount {
                name: "model_changed".into(),
                count: 3,
            }],
            baton_hops: 5,
            baton_hops_by_kind: vec![NamedCount {
                name: "escalated".into(),
                count: 3,
            }],
            work_to_chat_bounces: 2,
            drafts_abandoned: 1,
            drafts_abandoned_by_kind: vec![NamedCount {
                name: "chat".into(),
                count: 1,
            }],
            by_harness: vec![NamedCount {
                name: "claude".into(),
                count: 10,
            }],
            evolution_summary: EvolutionSummary {
                proposed: 2,
                applied: 1,
                rolled_back: 0,
                rejected: 1,
            },
            ..FrictionDigest::default()
        };
        let rendered = format_digest(&populated);
        assert!(rendered.contains("Work reopens          2"));
        assert!(rendered.contains("Asks                  4 (3 low-scrutiny (75%), 1 withdrawn, median dwell 1.2s, avg 1.8s)"));
        assert!(rendered.contains("Browser takeovers     2 (total 1m 35s, avg 47.5s)"));
        assert!(rendered.contains("console.cloud.google.com: 2"));
        assert!(rendered.contains("Work -> Chat bounces  2"));
        assert!(rendered.contains("Executor switches     3 (model_changed: 3)"));
        assert!(rendered.contains("Baton hops            5 (escalated: 3)"));
        assert!(rendered.contains("Drafts abandoned      1 (chat: 1)"));
        assert!(rendered.contains("1 applied"));
    }
}
