//! What the land queue keeps per base, and the per-repo checkout its checks take turns in.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// How many changes one check takes in by default.
pub const MAX_TOGETHER: usize = 3;

struct RepoGate {
    checkout: Arc<tokio::sync::Mutex<()>>,
    pushing: AtomicUsize,
    pushed: tokio::sync::Notify,
}

impl Default for RepoGate {
    fn default() -> Self {
        Self {
            checkout: Arc::new(tokio::sync::Mutex::new(())),
            pushing: AtomicUsize::new(0),
            pushed: tokio::sync::Notify::new(),
        }
    }
}

struct PushingGuard {
    gate: Arc<RepoGate>,
}

impl Drop for PushingGuard {
    fn drop(&mut self) {
        self.gate.pushing.fetch_sub(1, Ordering::SeqCst);
        self.gate.pushed.notify_waiters();
    }
}

fn gate_for(repo: &Path) -> Arc<RepoGate> {
    static GATES: OnceLock<Mutex<HashMap<PathBuf, Arc<RepoGate>>>> = OnceLock::new();
    let root = sikemux_process::files::real_path(repo).unwrap_or_else(|_| repo.to_path_buf());
    let mut gates = GATES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    gates.entry(root).or_default().clone()
}

/// Waits for `repo`'s merge-queue checkout, which one check uses at a time. A check of
/// commits bound for the remote goes before any check that only lands on a
/// local branch, such as a teammate's land into its lead's checkout.
pub async fn checkout_turn(repo: &Path, to_remote: bool) -> tokio::sync::OwnedMutexGuard<()> {
    let gate = gate_for(repo);
    if to_remote {
        gate.pushing.fetch_add(1, Ordering::SeqCst);
        let _pushing = PushingGuard { gate: gate.clone() };
        return gate.checkout.clone().lock_owned().await;
    }
    loop {
        let pushed = gate.pushed.notified();
        tokio::pin!(pushed);
        pushed.as_mut().enable();
        if gate.pushing.load(Ordering::SeqCst) > 0 {
            pushed.await;
            continue;
        }
        let turn = gate.checkout.clone().lock_owned().await;
        if gate.pushing.load(Ordering::SeqCst) == 0 {
            return turn;
        }
    }
}

/// What the land queue keeps about one base while the core runs.
#[derive(Default)]
pub struct Lane {
    pub running: bool,
}

impl Lane {
    /// How many of `waiting` lands, from the front, the next check takes together.
    /// High-risk (`solo`) lands always run alone (batch size 1) and never batch with
    /// unrelated commits ahead of or behind them; regular lands batch up to `max_batch`.
    pub fn take(&self, solo_flags: &[bool], max_batch: usize) -> usize {
        select_batch_len(solo_flags, max_batch)
    }
}

/// Selects the next prefix of queued lands to check together while preserving FIFO order:
/// - Empty queue -> 0
/// - Front item is solo -> 1 (high-risk item lands alone)
/// - Otherwise -> consecutive leading non-solo items, capped at `max_batch.max(1)`
pub fn select_batch_len(solo_flags: &[bool], max_batch: usize) -> usize {
    let cap = max_batch.max(1);
    let Some(&first_solo) = solo_flags.first() else {
        return 0;
    };
    if first_solo {
        return 1;
    }
    let consecutive_non_solo = solo_flags.iter().take_while(|&&solo| !solo).count();
    consecutive_non_solo.min(cap)
}

/// Built-in high-risk path patterns that always land solo rather than batching with
/// unrelated commits, even when a repository has not customized `landQueue.soloPaths`.
pub fn is_default_solo_path(path: &str) -> bool {
    let normalized = path.trim().replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with(".github/workflows/")
        || matches!(lower.as_str(), "sikemux.json" | ".sikemux/checks.json")
    {
        return true;
    }
    let mut parts = lower.split('/').peekable();
    while let Some(part) = parts.next() {
        let is_file = parts.peek().is_none();
        if !is_file {
            if matches!(
                part,
                "migrations" | "sandbox" | "auth" | "rbac" | "policies" | "updater" | "vault"
            ) {
                return true;
            }
        } else {
            let stem = part.split('.').next().unwrap_or(part);
            if matches!(
                stem,
                "migration"
                    | "migrations"
                    | "sandbox"
                    | "auth"
                    | "rbac"
                    | "policies"
                    | "updater"
                    | "vault"
            ) {
                return true;
            }
        }
    }
    false
}

/// Outcome of checking a candidate sub-batch during `O(log N)` binary bisection.
pub enum CheckOutcome<S, E, A = ()> {
    /// The candidate sub-batch passed and produced the checked stack `S`.
    Passed(S),
    /// The candidate sub-batch failed with diagnostic `E`.
    Failed(E),
    /// The check could not complete (e.g. timeout or transient infra error); stop bisecting
    /// and report the abort cause `A`.
    Aborted(A),
}

/// Result of `O(log N)` binary bisection on a failed batch.
pub struct BisectResult<T, S, E, A = ()> {
    /// Checked passing stack of innocent items, if any passed.
    pub passed: Option<S>,
    /// Culprit items isolated by bisection, each paired with the failure it caused.
    pub culprits: Vec<(T, E)>,
    /// Unclassified items left in line if bisection aborted early.
    pub remaining: Vec<T>,
    /// Cause of early abort, when bisection stopped before classifying every item.
    pub aborted: Option<A>,
}

/// Isolates culprit items from a failed batch in `O(log N)` checks per culprit by
/// binary-searching for the first failing prefix, evicting that culprit, and re-checking
/// the remaining innocent tail together so clean items still land without linear fallback.
pub async fn bisect_batch<T, S, E, A, F, Fut>(
    items: Vec<T>,
    initial_failure: E,
    mut check: F,
) -> BisectResult<T, S, E, A>
where
    T: Clone,
    F: FnMut(&[T]) -> Fut,
    Fut: std::future::Future<Output = CheckOutcome<S, E, A>>,
{
    let mut good: Vec<T> = Vec::new();
    let mut good_stack: Option<S> = None;
    let mut remaining: Vec<T> = items;
    let mut culprits: Vec<(T, E)> = Vec::new();
    let mut known_bad: Option<E> = Some(initial_failure);
    let mut aborted: Option<A> = None;

    while !remaining.is_empty() {
        let mut hi_err = match known_bad.take() {
            Some(err) => err,
            None => {
                let candidate = concat_slices(&good, &remaining);
                match check(&candidate).await {
                    CheckOutcome::Passed(stack) => {
                        good.extend(remaining);
                        good_stack = Some(stack);
                        remaining = Vec::new();
                        break;
                    }
                    CheckOutcome::Failed(err) => err,
                    CheckOutcome::Aborted(reason) => {
                        aborted = Some(reason);
                        break;
                    }
                }
            }
        };

        let mut lo: usize = 0;
        let mut hi: usize = remaining.len();
        while hi.saturating_sub(lo) > 1 {
            let mid = lo + (hi - lo) / 2;
            let prefix = remaining.get(..mid).unwrap_or(&remaining);
            let candidate = concat_slices(&good, prefix);
            match check(&candidate).await {
                CheckOutcome::Passed(stack) => {
                    lo = mid;
                    good_stack = Some(stack);
                }
                CheckOutcome::Failed(err) => {
                    hi = mid;
                    hi_err = err;
                }
                CheckOutcome::Aborted(reason) => {
                    aborted = Some(reason);
                    break;
                }
            }
        }
        if aborted.is_some() {
            let rest = remaining.split_off(lo);
            good.extend(remaining);
            remaining = rest;
            break;
        }

        let tail = remaining.split_off(lo);
        good.extend(remaining);
        let mut tail_iter = tail.into_iter();
        if let Some(culprit) = tail_iter.next() {
            culprits.push((culprit, hi_err));
        }
        remaining = tail_iter.collect();
    }

    BisectResult {
        passed: good_stack,
        culprits,
        remaining,
        aborted,
    }
}

fn concat_slices<T: Clone>(left: &[T], right: &[T]) -> Vec<T> {
    let mut out = Vec::with_capacity(left.len() + right.len());
    out.extend_from_slice(left);
    out.extend_from_slice(right);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn different_repos_do_not_block_each_other_while_same_repo_serializes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo_a = dir.path().join("repo-a");
        let repo_b = dir.path().join("repo-b");
        std::fs::create_dir_all(&repo_a).expect("repo a");
        std::fs::create_dir_all(&repo_b).expect("repo b");

        let hold_a = checkout_turn(&repo_a, false).await;

        let hold_b =
            tokio::time::timeout(Duration::from_millis(200), checkout_turn(&repo_b, false))
                .await
                .expect("repo B should not be blocked by repo A");
        drop(hold_b);

        let same_via_dot = repo_a.join(".");
        let blocked = tokio::time::timeout(
            Duration::from_millis(50),
            checkout_turn(&same_via_dot, false),
        )
        .await;
        assert!(
            blocked.is_err(),
            "canonicalized same repo must still serialize"
        );

        drop(hold_a);
        let _acquired = tokio::time::timeout(
            Duration::from_millis(200),
            checkout_turn(&same_via_dot, false),
        )
        .await
        .expect("repo A acquires once released");
    }

    #[tokio::test]
    async fn cancelling_remote_waiter_does_not_deadlock_local_lands() {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo-cancel");
        std::fs::create_dir_all(&repo).expect("repo");

        let hold = checkout_turn(&repo, false).await;

        let remote_repo = repo.clone();
        let remote_waiter = tokio::spawn(async move {
            let _turn = checkout_turn(&remote_repo, true).await;
        });

        let gate = gate_for(&repo);
        tokio::time::timeout(Duration::from_millis(200), async {
            while gate.pushing.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("remote waiter registered");

        remote_waiter.abort();
        let _ = remote_waiter.await;
        assert_eq!(gate.pushing.load(Ordering::SeqCst), 0);

        drop(hold);
        let _local = tokio::time::timeout(Duration::from_millis(200), checkout_turn(&repo, false))
            .await
            .expect("local land should proceed after cancelled remote waiter");
    }

    #[test]
    fn max_together_caps_batches_at_three_and_respects_custom_limit() {
        assert_eq!(MAX_TOGETHER, 3);
        let lane = Lane::default();
        assert_eq!(lane.take(&[], MAX_TOGETHER), 0);
        assert_eq!(lane.take(&[false, false], MAX_TOGETHER), 2);
        assert_eq!(
            lane.take(&[false, false, false, false, false], MAX_TOGETHER),
            3
        );
        assert_eq!(lane.take(&[false, false, false, false, false], 5), 5);
        assert_eq!(lane.take(&[false, false], 0), 1);
    }

    #[test]
    fn solo_paths_isolate_high_risk_lands_without_reordering() {
        let lane = Lane::default();
        // Solo item at front runs alone even when regular items wait behind it.
        assert_eq!(lane.take(&[true, false, false], MAX_TOGETHER), 1);
        // Regular item ahead of a solo item runs before the solo item; never batched with it.
        assert_eq!(lane.take(&[false, true, false], MAX_TOGETHER), 1);
        // Two regular items ahead of a solo item batch together, stopping before the solo item.
        assert_eq!(lane.take(&[false, false, true, false], MAX_TOGETHER), 2);
        // Consecutive solo items still run one by one.
        assert_eq!(lane.take(&[true, true, false], MAX_TOGETHER), 1);

        // Built-in default solo path patterns cover high-risk areas.
        for path in [
            "server/api/migrations/042_add_users.sql",
            "migrations/001_init.sql",
            "crates/sikemux-core/src/server/sandbox/seatbelt.rs",
            "crates/sikemux-core/src/server/sandbox.rs",
            "crates/sikemux-accounts/src/auth/oidc.rs",
            "server/api/src/rbac/roles.ts",
            "crates/sikemux-core/src/server/policies/eval.rs",
            "crates/sikemux-core/src/server/updater/install.rs",
            "crates/sikemux-core/src/server/vault/store.rs",
            ".github/workflows/server.yml",
            "sikemux.json",
        ] {
            assert!(
                is_default_solo_path(path),
                "expected default solo path for {path}"
            );
        }

        // Routine non-high-risk paths stay eligible for batching.
        for path in [
            "crates/sikemux-repo/src/server/edits/queue.rs",
            "crates/sikemux-tasks/src/config.rs",
            "docs-site/src/content/docs/index.mdx",
            "shared/chat/format.ts",
        ] {
            assert!(
                !is_default_solo_path(path),
                "expected non-solo path for {path}"
            );
        }
    }

    #[tokio::test]
    async fn bisect_isolates_single_culprit_in_log_n_checks() {
        // Test every possible culprit index in a batch of 8 items.
        for culprit_idx in 0usize..8 {
            let items: Vec<usize> = (0..8).collect();
            let calls = Arc::new(AtomicUsize::new(0));
            let calls_ref = calls.clone();
            let result = bisect_batch(items, format!("fail-{culprit_idx}"), move |candidate| {
                let calls = calls_ref.clone();
                let candidate = candidate.to_vec();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    if candidate.contains(&culprit_idx) {
                        CheckOutcome::<_, _, ()>::Failed(format!("broken-by-{culprit_idx}"))
                    } else {
                        CheckOutcome::Passed(candidate)
                    }
                }
            })
            .await;

            let expected_passed: Vec<usize> = (0..8).filter(|&i| i != culprit_idx).collect();
            assert_eq!(
                result.passed,
                Some(expected_passed),
                "all 7 innocent items must pass for culprit_idx={culprit_idx}"
            );
            assert_eq!(result.culprits.len(), 1);
            assert_eq!(result.culprits[0].0, culprit_idx);
            assert!(result.remaining.is_empty());
            // O(log2 8) = 3 binary search probes + at most 1 confirmation of the clean tail = <= 4.
            assert!(
                calls.load(Ordering::SeqCst) <= 4,
                "expected <= 4 checks for N=8, got {} (culprit_idx={culprit_idx})",
                calls.load(Ordering::SeqCst)
            );
        }
    }

    #[tokio::test]
    async fn bisect_handles_multiple_culprits_all_bad_and_pairwise_interaction() {
        // Case 1: Two culprits mixed with innocent items: [0, 1(bad), 2, 3(bad), 4].
        let bad = [1usize, 3];
        let result = bisect_batch(vec![0, 1, 2, 3, 4], "initial".to_owned(), move |cand| {
            let cand = cand.to_vec();
            async move {
                if let Some(&first_bad) = cand.iter().find(|id| bad.contains(id)) {
                    CheckOutcome::<_, _, ()>::Failed(format!("err-{first_bad}"))
                } else {
                    CheckOutcome::Passed(cand)
                }
            }
        })
        .await;
        assert_eq!(result.passed, Some(vec![0, 2, 4]));
        assert_eq!(
            result.culprits,
            vec![(1, "err-1".to_owned()), (3, "err-3".to_owned())]
        );
        assert!(result.remaining.is_empty());

        // Case 2: Every item in the batch fails.
        let all_bad = bisect_batch(vec![0usize, 1, 2], "init".to_owned(), |cand| {
            let first = cand.first().copied().unwrap_or(99);
            async move { CheckOutcome::<Vec<usize>, _, ()>::Failed(format!("solo-{first}")) }
        })
        .await;
        assert_eq!(all_bad.passed, None);
        assert_eq!(
            all_bad.culprits,
            vec![
                (0, "solo-0".to_owned()),
                (1, "solo-1".to_owned()),
                (2, "solo-2".to_owned()),
            ]
        );
        assert!(all_bad.remaining.is_empty());

        // Case 3: Pairwise conflict (0 passes alone, 1 passes alone, 0+1 fails together).
        // 0 lands cleanly and 1 is isolated as failing on top of 0.
        let pair = bisect_batch(vec![0usize, 1], "conflict-0-1".to_owned(), |cand| {
            let cand = cand.to_vec();
            async move {
                if cand.contains(&0) && cand.contains(&1) {
                    CheckOutcome::<_, _, ()>::Failed("conflict-0-1".to_owned())
                } else {
                    CheckOutcome::Passed(cand)
                }
            }
        })
        .await;
        assert_eq!(pair.passed, Some(vec![0]));
        assert_eq!(pair.culprits, vec![(1, "conflict-0-1".to_owned())]);
        assert!(pair.remaining.is_empty());
    }

    #[tokio::test]
    async fn bisect_abort_preserves_verified_prefix_without_blaming_innocent_items() {
        // [0, 1, 2, 3]: [0, 1] passes, then [0, 1, 2] aborts (e.g. timeout).
        let result = bisect_batch(vec![0usize, 1, 2, 3], "init".to_owned(), |cand| {
            let cand = cand.to_vec();
            async move {
                if cand == [0, 1] {
                    CheckOutcome::Passed(cand)
                } else {
                    CheckOutcome::Aborted("timed out")
                }
            }
        })
        .await;
        assert_eq!(result.passed, Some(vec![0, 1]));
        assert!(result.culprits.is_empty());
        assert_eq!(result.remaining, vec![2, 3]);
        assert_eq!(result.aborted, Some("timed out"));
    }
}
