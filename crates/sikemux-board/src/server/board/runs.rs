//! Append-only sidecar run ledger for Standing Works (`<data_dir>/runs/<project_stem>/<work_id>.jsonl`).
//!
//! Keeps `boards/*.json` fast and compact by storing per-run execution history out-of-line while
//! computing the hot `StandingSummary` rollup (`last_run_at`, `last_run_outcome`, `runs_30d`,
//! `auto_handled_30d`) on demand and updating the card's summary on every run state transition.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::work::{RunOutcome, StandingSummary, WorkRun, WorkRunFilter};

use super::{kept, waits_on_person_with_sole_owner, Card, CardStatus, Core};
use crate::server::board_state::BoardParts;
use crate::server::project_move::ProjectMove;
use crate::server::workspace_state::WorkspaceParts;

const RUNS_FOLDER: &str = "runs";
const THIRTY_DAYS_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const MAX_SUMMARY_CHARS: usize = 240;

static RUN_SEQ: AtomicU64 = AtomicU64::new(1);

/// Tracks an agent currently executing a standing work run so turn completion settles the run.
#[derive(Clone, Debug)]
pub struct ActiveRun {
    pub project: String,
    pub key: String,
    pub work_id: u64,
    pub run_id: String,
}

#[derive(Default)]
pub struct RunStore {
    root: Option<PathBuf>,
    cache: Mutex<HashMap<(String, u64), Vec<WorkRun>>>,
    active_agents: Mutex<HashMap<String, ActiveRun>>,
}

impl RunStore {
    pub fn new(data_dir: Option<&Path>) -> Self {
        let root = data_dir.map(|dir| dir.join(RUNS_FOLDER));
        if let Some(Err(error)) = root.as_deref().map(std::fs::create_dir_all) {
            eprintln!("sikemux core: standing run ledger folder was not created: {error}");
        }
        Self {
            root,
            cache: Mutex::default(),
            active_agents: Mutex::default(),
        }
    }

    fn stem(key: &str) -> String {
        let file = kept::file_for(key);
        Path::new(&file)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(&file)
            .to_owned()
    }

    fn dir_for(&self, key: &str) -> Option<PathBuf> {
        Some(self.root.as_ref()?.join(Self::stem(key)))
    }

    fn file_for(&self, key: &str, work_id: u64) -> Option<PathBuf> {
        Some(self.dir_for(key)?.join(format!("{work_id}.jsonl")))
    }

    fn load_from_disk(&self, key: &str, work_id: u64) -> Vec<WorkRun> {
        let Some(path) = self.file_for(key, work_id) else {
            return Vec::new();
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        let mut by_id: HashMap<String, WorkRun> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(run) = sikemux_base::json::from_str::<WorkRun>(trimmed) {
                if !by_id.contains_key(&run.run_id) {
                    order.push(run.run_id.clone());
                }
                by_id.insert(run.run_id.clone(), run);
            }
        }
        order
            .into_iter()
            .filter_map(|id| by_id.remove(&id))
            .collect()
    }

    fn append_to_disk(&self, key: &str, work_id: u64, run: &WorkRun) {
        let Some(path) = self.file_for(key, work_id) else {
            return;
        };
        let line = match serde_json::to_string(run) {
            Ok(line) => line,
            Err(error) => {
                eprintln!("sikemux core: standing run was not serialized: {error}");
                return;
            }
        };
        if let Some(parent) = path.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                eprintln!(
                    "sikemux core: {} was not created: {error}",
                    parent.display()
                );
                return;
            }
        }
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(error) = writeln!(file, "{line}") {
                    eprintln!("sikemux core: {} was not appended: {error}", path.display());
                }
            }
            Err(error) => {
                eprintln!("sikemux core: {} was not opened: {error}", path.display());
            }
        }
    }

    fn ensure_loaded<'a>(
        &self,
        cache: &'a mut HashMap<(String, u64), Vec<WorkRun>>,
        key: &str,
        work_id: u64,
    ) -> &'a mut Vec<WorkRun> {
        let cache_key = (key.to_owned(), work_id);
        cache
            .entry(cache_key)
            .or_insert_with(|| self.load_from_disk(key, work_id))
    }

    fn upsert(&self, key: &str, work_id: u64, run: WorkRun) -> WorkRun {
        {
            let mut cache = self.cache.locked();
            let runs = self.ensure_loaded(&mut cache, key, work_id);
            match runs
                .iter_mut()
                .find(|existing| existing.run_id == run.run_id)
            {
                Some(existing) => *existing = run.clone(),
                None => runs.push(run.clone()),
            }
        }
        self.append_to_disk(key, work_id, &run);
        run
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_run(
        &self,
        key: &str,
        project_folder: &str,
        work_id: u64,
        trigger_id: Option<u64>,
        trigger_label: Option<String>,
        agent_id: Option<String>,
        now: u64,
    ) -> WorkRun {
        self.start_run_with_epoch(
            key,
            project_folder,
            work_id,
            trigger_id,
            trigger_label,
            agent_id,
            None,
            now,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_run_with_epoch(
        &self,
        key: &str,
        project_folder: &str,
        work_id: u64,
        trigger_id: Option<u64>,
        trigger_label: Option<String>,
        agent_id: Option<String>,
        lease_epoch: Option<u64>,
        now: u64,
    ) -> WorkRun {
        let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
        let run_id = format!("run-{now}-{seq}");
        let run = WorkRun {
            run_id: run_id.clone(),
            work_id,
            started_at: now,
            ended_at: None,
            trigger_id,
            trigger_label,
            agent_id: agent_id.clone(),
            outcome: RunOutcome::Running,
            summary: None,
            ask_ids: Vec::new(),
            promoted_work_id: None,
            artifact_ids: Vec::new(),
            owner_pid: Some(std::process::id()),
            lease_epoch,
            last_heartbeat_at: Some(now),
            updated_at: Some(now),
            interrupted_reason: None,
        };
        let saved = self.upsert(key, work_id, run);
        if let Some(agent_id) = agent_id {
            self.active_agents.locked().insert(
                agent_id,
                ActiveRun {
                    project: project_folder.to_owned(),
                    key: key.to_owned(),
                    work_id,
                    run_id,
                },
            );
        }
        saved
    }

    pub fn heartbeat_run(
        &self,
        key: &str,
        work_id: u64,
        run_id: &str,
        now: u64,
    ) -> Option<WorkRun> {
        let updated = {
            let mut cache = self.cache.locked();
            let runs = self.ensure_loaded(&mut cache, key, work_id);
            let run = runs.iter_mut().find(|run| run.run_id == run_id)?;
            if run.outcome != RunOutcome::Running {
                return None;
            }
            run.last_heartbeat_at = Some(now);
            run.updated_at = Some(now.max(run.updated_at.unwrap_or(run.started_at)));
            run.clone()
        };
        self.append_to_disk(key, work_id, &updated);
        Some(updated)
    }

    pub fn bind_agent(
        &self,
        key: &str,
        project_folder: &str,
        work_id: u64,
        run_id: &str,
        agent_id: &str,
    ) -> Option<WorkRun> {
        let now = epoch_ms();
        let updated = {
            let mut cache = self.cache.locked();
            let runs = self.ensure_loaded(&mut cache, key, work_id);
            let run = runs.iter_mut().find(|run| run.run_id == run_id)?;
            run.agent_id = Some(agent_id.to_owned());
            run.owner_pid = Some(std::process::id());
            run.last_heartbeat_at = Some(now);
            run.updated_at = Some(now.max(run.updated_at.unwrap_or(run.started_at)));
            run.clone()
        };
        self.append_to_disk(key, work_id, &updated);
        self.active_agents.locked().insert(
            agent_id.to_owned(),
            ActiveRun {
                project: project_folder.to_owned(),
                key: key.to_owned(),
                work_id,
                run_id: run_id.to_owned(),
            },
        );
        Some(updated)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_run(
        &self,
        key: &str,
        work_id: u64,
        run_id: &str,
        outcome: RunOutcome,
        summary: String,
        ask_id: Option<String>,
        promoted_work_id: Option<u64>,
        now: u64,
    ) -> Option<WorkRun> {
        let updated = {
            let mut cache = self.cache.locked();
            let runs = self.ensure_loaded(&mut cache, key, work_id);
            let run = runs.iter_mut().find(|run| run.run_id == run_id)?;
            run.outcome = outcome;
            if outcome != RunOutcome::Running {
                run.ended_at = Some(now.max(run.started_at));
            }
            run.updated_at = Some(now.max(run.updated_at.unwrap_or(run.started_at)));
            if !summary.trim().is_empty() {
                run.summary = Some(crate::text::clipped(
                    &crate::text::one_line(&summary),
                    MAX_SUMMARY_CHARS,
                ));
            }
            if let Some(ask_id) = ask_id {
                if !run.ask_ids.contains(&ask_id) {
                    run.ask_ids.push(ask_id);
                }
            }
            if promoted_work_id.is_some() {
                run.promoted_work_id = promoted_work_id;
            }
            run.clone()
        };
        self.append_to_disk(key, work_id, &updated);
        if outcome != RunOutcome::Running {
            if let Some(agent_id) = updated.agent_id.as_deref() {
                let mut active = self.active_agents.locked();
                if active
                    .get(agent_id)
                    .is_some_and(|entry| entry.run_id == run_id)
                {
                    active.remove(agent_id);
                }
            }
        }
        Some(updated)
    }

    pub fn mark_escalated(
        &self,
        key: &str,
        work_id: u64,
        ask_id: &str,
        now: u64,
    ) -> Option<WorkRun> {
        let updated = {
            let mut cache = self.cache.locked();
            let runs = self.ensure_loaded(&mut cache, key, work_id);
            let run = runs
                .iter_mut()
                .rev()
                .find(|run| run.outcome == RunOutcome::Running)?;
            run.outcome = RunOutcome::Escalated;
            run.ended_at = Some(now.max(run.started_at));
            run.updated_at = Some(now.max(run.updated_at.unwrap_or(run.started_at)));
            if !run.ask_ids.iter().any(|existing| existing == ask_id) {
                run.ask_ids.push(ask_id.to_owned());
            }
            if run
                .summary
                .as_deref()
                .is_none_or(|text| text.trim().is_empty())
            {
                run.summary = Some("Escalated for review".to_owned());
            }
            run.clone()
        };
        self.append_to_disk(key, work_id, &updated);
        if let Some(agent_id) = updated.agent_id.as_deref() {
            let mut active = self.active_agents.locked();
            if active
                .get(agent_id)
                .is_some_and(|entry| entry.run_id == updated.run_id)
            {
                active.remove(agent_id);
            }
        }
        Some(updated)
    }

    pub fn mark_promoted(
        &self,
        key: &str,
        work_id: u64,
        run_id: &str,
        promoted_work_id: u64,
        now: u64,
    ) -> Option<WorkRun> {
        let updated = {
            let mut cache = self.cache.locked();
            let runs = self.ensure_loaded(&mut cache, key, work_id);
            let run = runs.iter_mut().find(|run| run.run_id == run_id)?;
            run.outcome = RunOutcome::Promoted;
            if run.ended_at.is_none() {
                run.ended_at = Some(now.max(run.started_at));
            }
            run.updated_at = Some(now.max(run.updated_at.unwrap_or(run.started_at)));
            run.promoted_work_id = Some(promoted_work_id);
            run.clone()
        };
        self.append_to_disk(key, work_id, &updated);
        Some(updated)
    }

    pub fn get(&self, key: &str, work_id: u64, run_id: &str) -> Option<WorkRun> {
        let mut cache = self.cache.locked();
        let runs = self.ensure_loaded(&mut cache, key, work_id);
        runs.iter().find(|run| run.run_id == run_id).cloned()
    }

    pub fn has_active_run(&self, key: &str, work_id: u64) -> bool {
        let mut cache = self.cache.locked();
        let runs = self.ensure_loaded(&mut cache, key, work_id);
        runs.iter().any(|run| run.outcome == RunOutcome::Running)
    }

    pub fn active_run_for_agent(&self, agent_id: &str) -> Option<ActiveRun> {
        self.active_agents.locked().get(agent_id).cloned()
    }

    pub fn active_run_count_for_key(&self, key: &str) -> usize {
        self.active_agents
            .locked()
            .values()
            .filter(|entry| entry.key == key)
            .count()
    }

    /// Reconciles any runs left in `Running` state for `key` after a crash or restart where
    /// no live agent in this process holds them, transitioning them to `Failed` with an explicit
    /// `interrupted_reason`. Returns the reconciled `(work_id, run_id)` pairs.
    pub fn reconcile_orphaned_runs_for_key(
        &self,
        key: &str,
        work_ids: &[u64],
        now: u64,
    ) -> Vec<(u64, String)> {
        let mut discovered: Vec<u64> = work_ids.to_vec();
        if let Some(dir) = self.dir_for(key) {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                        continue;
                    }
                    if let Some(work_id) = path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .and_then(|stem| stem.parse::<u64>().ok())
                    {
                        if !discovered.contains(&work_id) {
                            discovered.push(work_id);
                        }
                    }
                }
            }
        }
        let active_ids: std::collections::HashSet<String> = self
            .active_agents
            .locked()
            .values()
            .filter(|entry| entry.key == key)
            .map(|entry| entry.run_id.clone())
            .collect();
        let mut reconciled = Vec::new();
        let mut to_append = Vec::new();
        {
            let mut cache = self.cache.locked();
            for work_id in discovered {
                let runs = self.ensure_loaded(&mut cache, key, work_id);
                for run in runs.iter_mut() {
                    if run.outcome != RunOutcome::Running {
                        continue;
                    }
                    if active_ids.contains(&run.run_id) {
                        continue;
                    }
                    run.outcome = RunOutcome::Failed;
                    run.ended_at = Some(now.max(run.started_at));
                    run.updated_at = Some(now.max(run.updated_at.unwrap_or(run.started_at)));
                    run.interrupted_reason = Some("process_restarted_or_crashed".to_owned());
                    if run
                        .summary
                        .as_deref()
                        .is_none_or(|text| text.trim().is_empty())
                    {
                        run.summary =
                            Some("Interrupted: host restarted before run completed".to_owned());
                    }
                    reconciled.push((work_id, run.run_id.clone()));
                    to_append.push((work_id, run.clone()));
                }
            }
        }
        for (work_id, run) in to_append {
            self.append_to_disk(key, work_id, &run);
        }
        reconciled
    }

    /// Marks all currently active runs on this host as interrupted for graceful Shed drain.
    pub fn interrupt_active_for_drain(&self, reason: &str, now: u64) -> usize {
        let active: Vec<ActiveRun> = self
            .active_agents
            .locked()
            .drain()
            .map(|(_, entry)| entry)
            .collect();
        let mut interrupted = 0usize;
        for entry in active {
            let updated = {
                let mut cache = self.cache.locked();
                let runs = self.ensure_loaded(&mut cache, &entry.key, entry.work_id);
                let Some(run) = runs.iter_mut().find(|run| run.run_id == entry.run_id) else {
                    continue;
                };
                if run.outcome != RunOutcome::Running {
                    continue;
                }
                run.outcome = RunOutcome::Failed;
                run.ended_at = Some(now.max(run.started_at));
                run.updated_at = Some(now.max(run.updated_at.unwrap_or(run.started_at)));
                run.interrupted_reason = Some(reason.to_owned());
                run.summary = Some(format!("Interrupted for host drain: {reason}"));
                run.clone()
            };
            self.append_to_disk(&entry.key, entry.work_id, &updated);
            interrupted += 1;
        }
        interrupted
    }

    /// Exports all known runs for `key` (disk + cache) for failover/record replication.
    pub fn export_deltas(&self, key: &str) -> Vec<WorkRun> {
        let mut work_ids = Vec::new();
        if let Some(dir) = self.dir_for(key) {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                        continue;
                    }
                    if let Some(work_id) = path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .and_then(|stem| stem.parse::<u64>().ok())
                    {
                        work_ids.push(work_id);
                    }
                }
            }
        }
        let mut cache = self.cache.locked();
        for (cached_key, work_id) in cache.keys() {
            if cached_key == key && !work_ids.contains(work_id) {
                work_ids.push(*work_id);
            }
        }
        work_ids.sort_unstable();
        let mut out = Vec::new();
        for work_id in work_ids {
            let runs = self.ensure_loaded(&mut cache, key, work_id);
            out.extend(runs.iter().cloned());
        }
        out
    }

    /// CRDT union of replicated runs by `run_id`, preferring higher
    /// `(lease_epoch, ended_at.is_some(), updated_at)` and merging `ask_ids`/`artifact_ids`.
    pub fn merge_deltas(&self, key: &str, deltas: Vec<WorkRun>) -> usize {
        let mut to_append = Vec::new();
        {
            let mut cache = self.cache.locked();
            for incoming in deltas {
                let work_id = incoming.work_id;
                let runs = self.ensure_loaded(&mut cache, key, work_id);
                match runs
                    .iter_mut()
                    .find(|existing| existing.run_id == incoming.run_id)
                {
                    None => {
                        runs.push(incoming.clone());
                        to_append.push((work_id, incoming));
                    }
                    Some(existing) => {
                        let existing_rank = run_rank(existing);
                        let incoming_rank = run_rank(&incoming);
                        let mut changed = false;
                        if incoming_rank > existing_rank {
                            let mut merged = incoming.clone();
                            for ask_id in &existing.ask_ids {
                                if !merged.ask_ids.contains(ask_id) {
                                    merged.ask_ids.push(ask_id.clone());
                                }
                            }
                            for artifact_id in &existing.artifact_ids {
                                if !merged.artifact_ids.contains(artifact_id) {
                                    merged.artifact_ids.push(artifact_id.clone());
                                }
                            }
                            *existing = merged;
                            changed = true;
                        } else {
                            for ask_id in &incoming.ask_ids {
                                if !existing.ask_ids.contains(ask_id) {
                                    existing.ask_ids.push(ask_id.clone());
                                    changed = true;
                                }
                            }
                            for artifact_id in &incoming.artifact_ids {
                                if !existing.artifact_ids.contains(artifact_id) {
                                    existing.artifact_ids.push(artifact_id.clone());
                                    changed = true;
                                }
                            }
                        }
                        if changed {
                            to_append.push((work_id, existing.clone()));
                        }
                    }
                }
            }
        }
        let count = to_append.len();
        for (work_id, run) in to_append {
            self.append_to_disk(key, work_id, &run);
        }
        count
    }

    pub fn list(
        &self,
        key: &str,
        work_id: u64,
        filter: Option<WorkRunFilter>,
        cursor: Option<&str>,
        limit: usize,
    ) -> (Vec<WorkRun>, Option<String>) {
        let mut cache = self.cache.locked();
        let runs = self.ensure_loaded(&mut cache, key, work_id);
        let mut ordered: Vec<WorkRun> = runs
            .iter()
            .filter(|run| matches_filter(run, filter))
            .cloned()
            .collect();
        sikemux_base::sort::by(&mut ordered, |left, right| {
            right
                .started_at
                .cmp(&left.started_at)
                .then_with(|| right.run_id.cmp(&left.run_id))
        });
        let start = match cursor {
            Some(cursor_id) => ordered
                .iter()
                .position(|run| run.run_id == cursor_id)
                .map_or(0, |idx| idx + 1),
            None => 0,
        };
        let cap = limit.clamp(1, 200);
        let page: Vec<WorkRun> = ordered.iter().skip(start).take(cap).cloned().collect();
        let next_cursor = if start + page.len() < ordered.len() {
            page.last().map(|run| run.run_id.clone())
        } else {
            None
        };
        (page, next_cursor)
    }

    pub fn summary(
        &self,
        key: &str,
        work_id: u64,
        now: u64,
        existing: Option<&StandingSummary>,
    ) -> StandingSummary {
        let mut cache = self.cache.locked();
        let runs = self.ensure_loaded(&mut cache, key, work_id);
        rollup(runs, now, existing)
    }

    /// Points the runs under way at the board their card moved to.
    pub(super) fn follow(&self, moving: &ProjectMove) {
        for run in self.active_agents.locked().values_mut() {
            if run.key == moving.from.key && (!moving.back || moving.cards.took(run.work_id)) {
                run.work_id = moving.card(run.work_id);
                run.key.clone_from(&moving.into.key);
                run.project.clone_from(&moving.into.folder);
            }
        }
    }

    pub fn rekey(&self, old_key: &str, new_key: &str) {
        if old_key == new_key {
            return;
        }
        {
            let mut cache = self.cache.locked();
            let moving: Vec<((String, u64), Vec<WorkRun>)> = cache
                .iter()
                .filter(|((key, _), _)| key == old_key)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for ((_, work_id), runs) in moving {
                cache.remove(&(old_key.to_owned(), work_id));
                cache.insert((new_key.to_owned(), work_id), runs);
            }
        }
        {
            let mut active = self.active_agents.locked();
            for entry in active.values_mut() {
                if entry.key == old_key {
                    entry.key = new_key.to_owned();
                }
            }
        }
        if let (Some(old_dir), Some(new_dir)) = (self.dir_for(old_key), self.dir_for(new_key)) {
            if old_dir.exists() && old_dir != new_dir {
                if !new_dir.exists() {
                    let _ = std::fs::rename(&old_dir, &new_dir);
                } else if let Ok(entries) = std::fs::read_dir(&old_dir) {
                    for entry in entries.flatten() {
                        let dest = new_dir.join(entry.file_name());
                        if !dest.exists() {
                            let _ = std::fs::rename(entry.path(), dest);
                        }
                    }
                    let _ = std::fs::remove_dir(&old_dir);
                }
            }
        }
    }
}

fn run_rank(run: &WorkRun) -> (u64, bool, u64) {
    (
        run.lease_epoch.unwrap_or(0),
        run.ended_at.is_some(),
        run.updated_at.unwrap_or(run.started_at),
    )
}

fn matches_filter(run: &WorkRun, filter: Option<WorkRunFilter>) -> bool {
    match filter.unwrap_or(WorkRunFilter::All) {
        WorkRunFilter::All => true,
        WorkRunFilter::AutoHandled => run.outcome == RunOutcome::AutoHandled,
        WorkRunFilter::Escalated => run.outcome == RunOutcome::Escalated || !run.ask_ids.is_empty(),
        WorkRunFilter::Promoted => {
            run.outcome == RunOutcome::Promoted || run.promoted_work_id.is_some()
        }
        WorkRunFilter::Failed => run.outcome == RunOutcome::Failed,
    }
}

pub fn rollup(runs: &[WorkRun], now: u64, existing: Option<&StandingSummary>) -> StandingSummary {
    let mut summary = existing.cloned().unwrap_or_default();
    let cutoff = now.saturating_sub(THIRTY_DAYS_MS);
    let mut runs_30d: u32 = 0;
    let mut auto_handled_30d: u32 = 0;
    let mut latest: Option<&WorkRun> = None;
    for run in runs {
        if run.started_at >= cutoff {
            runs_30d = runs_30d.saturating_add(1);
            if run.outcome == RunOutcome::AutoHandled {
                auto_handled_30d = auto_handled_30d.saturating_add(1);
            }
        }
        if latest.is_none_or(|prev| {
            run.started_at > prev.started_at
                || (run.started_at == prev.started_at && run.run_id > prev.run_id)
        }) {
            latest = Some(run);
        }
    }
    summary.runs_30d = runs_30d;
    summary.auto_handled_30d = auto_handled_30d;
    if let Some(last) = latest {
        summary.last_run_at = Some(last.ended_at.unwrap_or(last.started_at));
        summary.last_run_outcome = Some(last.outcome);
        summary.last_run_summary = last
            .summary
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| last.trigger_label.clone());
    }
    summary
}

/// Settles a standing work run when its executing agent finishes or errors out on a turn.
pub fn on_agent_turn_ended(core: &Core, agent_id: &str, failed: Option<&str>) {
    let Some(active) = core.boards().runs.active_run_for_agent(agent_id) else {
        return;
    };
    let now = epoch_ms();
    let boards = core.boards();
    let mut state = boards.state.locked();
    let Some(board) = state.of_mut(&active.project) else {
        return;
    };
    let sole_progress_owner = board
        .card(active.work_id)
        .ok()
        .and_then(Card::owner_id)
        .is_some_and(|owner| {
            !core.workspaces().is_chief(owner)
                && !board.has_other_progress_card_owned_by(active.work_id, owner)
        });
    let Ok(card) = board.card_mut(active.work_id) else {
        return;
    };
    let waits = waits_on_person_with_sole_owner(core, card, sole_progress_owner);
    let is_quiet_noop = failed.is_none()
        && !waits
        && card
            .result
            .as_deref()
            .is_some_and(super::arrival::is_noop_outcome);
    let outcome = if failed.is_some() {
        RunOutcome::Failed
    } else if waits {
        RunOutcome::Escalated
    } else {
        RunOutcome::AutoHandled
    };
    let summary_text = match failed {
        Some(message) => format!("Failed: {}", crate::text::one_line(message)),
        None if waits => "Waiting on your decision".to_owned(),
        None => card
            .result
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| "Completed standing run".to_owned()),
    };
    let ask_id = waits.then(|| card.active_asks.first().cloned()).flatten();
    let _ = boards.runs.finish_run(
        &active.key,
        active.work_id,
        &active.run_id,
        outcome,
        summary_text,
        ask_id,
        None,
        now,
    );
    let has_running = boards.runs.has_active_run(&active.key, active.work_id);
    card.standing = Some(boards.runs.summary(
        &active.key,
        active.work_id,
        now,
        card.standing.as_ref(),
    ));
    if card.is_standing() {
        card.result = None;
    }
    if card.is_standing()
        && card.status != CardStatus::Paused
        && card.status != CardStatus::Done
        && card.dropped.is_none()
        && card.active_asks.is_empty()
        && !waits
        && !has_running
    {
        card.status = CardStatus::Watching;
    }
    if !is_quiet_noop {
        card.updated_at = now;
    }
    boards.save(&mut state, &active.project);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "sikemux-{label}-{}-{}",
                std::process::id(),
                sikemux_process::clock::epoch_ms()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create test dir");
            Self(path)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn orphan_reconciliation_drain_and_crdt_merge_behave_deterministically() {
        let dir = TestDir::new("runs-reconcile");
        let store = RunStore::new(Some(&dir.0));
        let run = store.start_run_with_epoch(
            "org/ops",
            "/tmp/ops",
            11,
            Some(99),
            Some("Daily check".to_owned()),
            Some("agent-1".to_owned()),
            Some(4),
            1_000,
        );
        assert_eq!(run.lease_epoch, Some(4));
        assert_eq!(run.owner_pid, Some(std::process::id()));
        assert_eq!(store.active_run_count_for_key("org/ops"), 1);

        // Simulate crash restart with a brand new RunStore reading the same disk directory.
        let after_crash = RunStore::new(Some(&dir.0));
        let reconciled = after_crash.reconcile_orphaned_runs_for_key("org/ops", &[11], 5_000);
        assert_eq!(reconciled.len(), 1);
        let recovered = after_crash.get("org/ops", 11, &run.run_id).unwrap();
        assert_eq!(recovered.outcome, RunOutcome::Failed);
        assert_eq!(
            recovered.interrupted_reason.as_deref(),
            Some("process_restarted_or_crashed")
        );

        // Start a fresh run and interrupt it via graceful shed drain.
        let run2 = after_crash.start_run_with_epoch(
            "org/ops",
            "/tmp/ops",
            11,
            None,
            Some("Manual audit".to_owned()),
            Some("agent-2".to_owned()),
            Some(5),
            6_000,
        );
        assert_eq!(
            after_crash.interrupt_active_for_drain("shed_drain", 7_000),
            1
        );
        let drained = after_crash.get("org/ops", 11, &run2.run_id).unwrap();
        assert_eq!(drained.outcome, RunOutcome::Failed);
        assert_eq!(drained.interrupted_reason.as_deref(), Some("shed_drain"));

        // CRDT delta merge ranks by (lease_epoch, ended_at.is_some(), updated_at) and unions ask/artifact ids.
        let mut higher = drained.clone();
        higher.lease_epoch = Some(6);
        higher.outcome = RunOutcome::Escalated;
        higher.ask_ids = vec!["ask-9".to_owned()];
        higher.artifact_ids = vec!["art-3".to_owned()];
        higher.updated_at = Some(8_000);
        assert_eq!(after_crash.merge_deltas("org/ops", vec![higher]), 1);
        let merged = after_crash.get("org/ops", 11, &run2.run_id).unwrap();
        assert_eq!(merged.lease_epoch, Some(6));
        assert_eq!(merged.outcome, RunOutcome::Escalated);
        assert_eq!(merged.ask_ids, vec!["ask-9"]);
        assert_eq!(merged.artifact_ids, vec!["art-3"]);
    }
}
