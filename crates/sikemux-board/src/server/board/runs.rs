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

use super::{kept, waits_on_person, CardStatus, Core};
use crate::server::board_state::BoardParts;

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
            if let Ok(run) = serde_json::from_str::<WorkRun>(trimmed) {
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

    pub fn bind_agent(
        &self,
        key: &str,
        project_folder: &str,
        work_id: u64,
        run_id: &str,
        agent_id: &str,
    ) -> Option<WorkRun> {
        let updated = {
            let mut cache = self.cache.locked();
            let runs = self.ensure_loaded(&mut cache, key, work_id);
            let run = runs.iter_mut().find(|run| run.run_id == run_id)?;
            run.agent_id = Some(agent_id.to_owned());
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
        ordered.sort_by(|left, right| {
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
    let Ok(card) = board.card_mut(active.work_id) else {
        return;
    };
    let waits = waits_on_person(core, card);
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
    card.updated_at = now;
    boards.save(&mut state, &active.project);
}
