//! Recurring check failures (CI workflows, workspace checks, or policy checks)
//! that fail the same way on two runs in a row become work on the board. What
//! failed is known by its check and item, so an open card holding one absorbs
//! repeat failures instead of filing duplicates.

use crate::server::board_state::BoardParts;
use crate::server::repo_state::RepoParts;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;

use super::{add_card, Adding, By, MAX_TITLE_CHARS};
use crate::git::short;
use crate::server::codehost::repo::FailedJob;
use crate::server::Core;
use crate::text::clipped;

/// Failures kept from one run, and on one card.
const MAX_FAILURES: usize = 8;
const MAX_OUTPUT_CHARS: usize = 4000;

/// A CI job that failed, and the test in it when its log names one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    /// The workflow and the job, such as `CI / clippy`.
    check: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    test: Option<String>,
}

impl Failure {
    /// Whether the two name the same failure, one perhaps more closely: a
    /// workflow covers its jobs, and a job without a test covers its tests,
    /// for when a run's jobs or a job's log could not be read.
    fn same(&self, other: &Failure) -> bool {
        self == other || self.covers(other) || other.covers(self)
    }

    fn covers(&self, other: &Failure) -> bool {
        self.test.is_none()
            && (self.check == other.check
                || (other.check.strip_prefix(self.check.as_str()))
                    .is_some_and(|job| job.starts_with(" / ")))
    }

    pub(super) fn label(&self) -> String {
        match &self.test {
            Some(test) => format!("{}: {test}", self.check),
            None => self.check.clone(),
        }
    }
}

/// What failed on two runs in a row, as of `sha` (a commit SHA or run identifier).
pub struct Broke {
    pub failures: Vec<Failure>,
    pub sha: String,
    /// What the failing checks printed.
    pub output: String,
    /// Human-readable source label (e.g. `"CI"`, `"Check"`, `"Policy"`).
    pub source: String,
}

impl Broke {
    fn source_label(&self) -> &str {
        if self.source.trim().is_empty() {
            "Check"
        } else {
            self.source.as_str()
        }
    }

    fn ref_label(&self) -> Option<&str> {
        let trimmed = self.sha.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.len() >= 7 && trimmed.chars().all(|ch| ch.is_ascii_hexdigit()) {
            Some(short(trimmed))
        } else {
            Some(trimmed)
        }
    }

    pub fn held_by(&self, card: &[Failure]) -> bool {
        (self.failures.iter()).any(|failure| card.iter().any(|held| held.same(failure)))
    }

    /// Keeps its failures on `card`'s, up to as many as a card holds.
    pub fn hold(&self, card: &mut Vec<Failure>) {
        for failure in &self.failures {
            if card.len() < MAX_FAILURES && !card.contains(failure) {
                card.push(failure.clone());
            }
        }
    }

    /// What whoever answers for the card that holds it is told.
    pub fn said(&self) -> String {
        let source = self.source_label();
        match self.ref_label() {
            Some(run_ref) => format!(
                "{source} failed again on {run_ref} with {}",
                labels(&self.failures)
            ),
            None => format!("{source} failed again with {}", labels(&self.failures)),
        }
    }
}

/// A generic failing check entry used by both CI and non-CI workspace checks.
#[derive(Clone, Debug)]
pub struct RecurringFailure {
    pub check: String,
    pub detail: Option<String>,
    pub url: Option<String>,
    pub error: Option<String>,
}

/// The latest failing CI run on a project's branch, kept while the core runs.
#[derive(Default)]
pub struct Latest {
    sha: String,
    failures: Vec<Failure>,
}

impl Latest {
    /// Forgets the failures of a card that is done or deleted, so they need
    /// two failing runs again before they make a card.
    pub fn forget(&mut self, card: &[Failure]) {
        (self.failures).retain(|failure| !card.iter().any(|held| held.same(failure)));
    }
}

fn labels(failures: &[Failure]) -> String {
    failures
        .iter()
        .map(Failure::label)
        .collect::<Vec<_>>()
        .join(", ")
}

fn recurring_failures(items: &[RecurringFailure]) -> Vec<Failure> {
    let mut failures: Vec<Failure> = items
        .iter()
        .map(|item| Failure {
            check: item.check.clone(),
            test: item.detail.clone(),
        })
        .collect();
    let mut seen = Vec::new();
    failures.retain(|failure| {
        let new = !seen.contains(failure);
        seen.push(failure.clone());
        new
    });
    failures.truncate(MAX_FAILURES);
    failures
}

/// Records recurring check failures for `project` under `source` (such as `"CI"`, `"Check"`, or
/// `"Policy"`). Any failure seen on two runs in a row opens or updates a board card.
pub fn record_recurring_failures(
    core: &Arc<Core>,
    project: &str,
    source: &str,
    run_ref: &str,
    remediation_hint: Option<&str>,
    items: &[RecurringFailure],
) {
    if ((core.board_above().records_elsewhere)(core).iter()).any(|folder| folder == project) {
        return;
    }
    let source_label = if source.trim().is_empty() {
        "Check"
    } else {
        source.trim()
    };
    let failed = recurring_failures(items);
    let again: Vec<Failure> = {
        let mut state = core.boards().state.locked();
        let board = state.made(project);
        if !run_ref.is_empty() && board.ci_failing.sha == run_ref {
            return;
        }
        let before = std::mem::replace(
            &mut board.ci_failing,
            Latest {
                sha: run_ref.to_owned(),
                failures: failed.clone(),
            },
        );
        failed
            .into_iter()
            .filter(|failure| before.failures.iter().any(|was| was.same(failure)))
            .collect()
    };
    if again.is_empty() {
        return;
    }
    let output = items
        .iter()
        .filter(|item| again.iter().any(|failure| failure.check == item.check))
        .map(|item| {
            let mut said = item.check.clone();
            if let Some(url) = &item.url {
                said = format!("{said} ({url})");
            }
            match &item.error {
                Some(error) => format!("{said}\n{error}"),
                None => said,
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let broke = Broke {
        output: clipped(&output, MAX_OUTPUT_CHARS),
        sha: run_ref.to_owned(),
        failures: again,
        source: source_label.to_owned(),
    };
    let more = match broke.failures.len() {
        1 => String::new(),
        n => format!(" and {} more", n - 1),
    };
    let owner = core.checks().failure_owner(project);
    let Some(first) = broke.failures.first() else {
        return;
    };
    let title = format!("{source_label} keeps failing: {}{more}", first.label());
    let ref_clause = match broke.ref_label() {
        Some(run_id) => format!(", most recently on {run_id},"),
        None => String::new(),
    };
    let hint = remediation_hint
        .map(str::trim)
        .filter(|hint| !hint.is_empty())
        .unwrap_or("Inspect the failing output and resolve the underlying issue.");
    let adding = Adding {
        title: clipped(&title, MAX_TITLE_CHARS),
        details: format!(
            "{source_label} failed on the last two runs{ref_clause} with {}. {hint}",
            labels(&broke.failures)
        ),
        ci: Some(broke),
        ..super::Adding::default()
    };
    let by_label = if source_label.eq_ignore_ascii_case("ci") {
        "CI"
    } else {
        "Check"
    };
    if let Err(error) = add_card(core, project, &By::Auto(by_label), adding, owner.as_deref()) {
        eprintln!("sikemux core: {source_label} failing on {project} made no card: {error}");
    }
}

/// CI ruled on `sha`, the pushed tip of `project`'s branch: it passed when
/// no `jobs` failed. What failed on the run before too goes on a card.
pub fn ci_ruled(core: &Arc<Core>, project: &str, sha: &str, jobs: &[FailedJob]) {
    let items: Vec<RecurringFailure> = jobs
        .iter()
        .flat_map(|job| {
            let details: Vec<Option<String>> = if job.tests.is_empty() {
                vec![None]
            } else {
                job.tests.iter().cloned().map(Some).collect()
            };
            details.into_iter().map(|detail| RecurringFailure {
                check: job.check.clone(),
                detail,
                url: job.url.clone(),
                error: job.error.clone(),
            })
        })
        .collect();
    let hint = if Path::new(project).join(".git").exists() {
        "Mend it with a commit."
    } else {
        "Inspect the failing check output and resolve it."
    };
    record_recurring_failures(core, project, "CI", sha, Some(hint), &items);
}
