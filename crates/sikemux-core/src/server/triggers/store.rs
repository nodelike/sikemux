use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use sikemux_process::sync::Locked;
use sikemux_view::chat::{ChatTrigger, TriggerWhen};
use sikemux_view::turn::{TurnWait, TurnWaitKind};

use super::super::kept::Kept;
use super::super::project_move::{Items, ProjectMove};
use super::super::wake::Wake;
use super::super::workspace::{Held, HeldChat};
use super::super::Core;
use super::dispatch::next_after;
use super::{
    check, cloud, dedupe, park, push_reminders, rundeck, Due, Firing, FiringGuard, Late,
    ReplicatedTrigger, Saved, Trigger, Triggers, FILE, LATE_GRACE_MS, MIRRORED_FILE,
};

impl Triggers {
    pub(crate) fn rename_project(
        &self,
        old_root: &std::path::Path,
        new_root: &std::path::Path,
        old_worktrees: &std::path::Path,
        new_worktrees: &std::path::Path,
    ) {
        let rebase_str = |text: &str| {
            sikemux_process::files::rebase_project_path(
                std::path::Path::new(text),
                old_root,
                new_root,
                old_worktrees,
                new_worktrees,
            )
            .map(|rebased| rebased.to_string_lossy().into_owned())
        };
        let rebase_path = |path: &std::path::Path| {
            sikemux_process::files::rebase_project_path(
                path,
                old_root,
                new_root,
                old_worktrees,
                new_worktrees,
            )
        };
        {
            let mut saved = self.state.locked();
            let mut changed = false;
            for trigger in &mut saved.triggers {
                if let Some(board) = trigger.board.as_mut() {
                    if let Some(next) = rebase_str(board) {
                        *board = next;
                        changed = true;
                    }
                }
                if let Some(work_project) = trigger.work_project.as_mut() {
                    if let Some(next) = rebase_str(work_project) {
                        *work_project = next;
                        changed = true;
                    }
                }
                if let Some(paused) = trigger.paused.as_mut() {
                    if let Some(next) = rebase_path(&paused.project) {
                        paused.project = next;
                        changed = true;
                    }
                    if let Some(next) = rebase_path(&paused.cwd) {
                        paused.cwd = next;
                        changed = true;
                    }
                }
                if let Some(ci) = trigger.ci.as_mut() {
                    if let Some(next) = rebase_str(&ci.dir) {
                        ci.dir = next;
                        changed = true;
                    }
                }
                if let Some(check) = trigger.check.as_mut() {
                    if let Some(next) = rebase_str(&check.dir) {
                        check.dir = next;
                        changed = true;
                    }
                }
            }
            if changed {
                self.kept.save(&*saved);
            }
        }
        {
            let mut mirrored = self.mirrored.locked();
            let mut changed = false;
            let entries: Vec<_> = std::mem::take(&mut *mirrored).into_iter().collect();
            for (key, list) in entries {
                let next = match rebase_str(&key) {
                    Some(next) => {
                        changed = true;
                        next
                    }
                    None => key,
                };
                mirrored.insert(next, list);
            }
            if changed {
                self.mirrored_kept.save(&*mirrored);
            }
        }
    }

    /// Moves what a merging project's triggers belong to; the folders they look at stay.
    pub(crate) fn move_project(&self, moving: &ProjectMove, items: &mut Items) {
        let follow = |saved: &mut Saved, items: &mut Items| {
            for trigger in &mut saved.triggers {
                let id = trigger.id;
                let mut ours = false;
                if let Some(board) = &mut trigger.board {
                    if moving.takes(items, board, &format!("{id}/board")) {
                        board.clone_from(&moving.into.folder);
                        ours = true;
                    }
                }
                if let Some(project) = &mut trigger.work_project {
                    if moving.takes(items, project, &format!("{id}/work")) {
                        project.clone_from(&moving.into.folder);
                        trigger.work_id = trigger.work_id.map(|work| moving.card(work));
                        ours = true;
                    }
                }
                if let Some(paused) = &mut trigger.paused {
                    let project = paused.project.to_string_lossy().into_owned();
                    if moving.takes(items, &project, &format!("{id}/paused")) {
                        paused.project = moving.into.folder.clone().into();
                        ours = true;
                    }
                }
                if ours || items.looking() || moving.back {
                    if let Some(chief) =
                        moving.answers_to(items, &trigger.agent_id, &id.to_string())
                    {
                        chief.clone_into(&mut trigger.agent_id);
                    }
                }
            }
        };
        if items.looking() {
            follow(&mut self.state.locked(), items);
        } else {
            self.change(|saved| follow(saved, items));
        }
    }

    /// Removes triggers bound to a replaced/revoked org project. When `preserve_local_triggers`
    /// is true (e.g. in-place cross-org migration), local triggers keyed by `folder` stay intact
    /// while old-org scoped triggers and cached org mirrors are removed.
    pub(crate) fn purge_org_project(
        &self,
        core: &Core,
        folder: &str,
        org_id: &str,
        org_project_id: &str,
        preserve_local_triggers: bool,
    ) -> usize {
        let canonical_org = crate::server::shares::canonical_org_id(core, org_id);
        let project_key =
            crate::server::shares::org_project_key_str(&canonical_org, org_project_id);
        let folder_path = std::path::Path::new(folder);
        let removed = self.change(|saved| {
            let (removed, kept) = std::mem::take(&mut saved.triggers)
                .into_iter()
                .partition::<Vec<_>, _>(|trigger| {
                    let trigger_on_folder = !folder.is_empty()
                        && (trigger.board.as_deref() == Some(folder)
                            || trigger.work_project.as_deref() == Some(folder)
                            || trigger
                                .paused
                                .as_ref()
                                .is_some_and(|paused| paused.project == folder_path));
                    let matches_folder = !preserve_local_triggers && trigger_on_folder;
                    let matches_scope = trigger.scope_id.as_deref().is_some_and(|scope| {
                        if let Some(rest) = scope
                            .strip_prefix("project:")
                            .or_else(|| scope.strip_prefix("orgproj:"))
                        {
                            return rest
                                .rsplit_once(':')
                                .is_some_and(|(scope_org, scope_proj)| {
                                    scope_proj == org_project_id
                                        && crate::server::shares::orgs_equal(
                                            core,
                                            scope_org,
                                            &canonical_org,
                                        )
                                });
                        }
                        if scope == org_project_id || scope == project_key {
                            // Unscoped legacy scope_id: require same folder or matching folder org
                            // so colliding project IDs/keys on another server are never purged.
                            if trigger_on_folder {
                                return true;
                            }
                            return trigger
                                .project_folder()
                                .and_then(|proj| crate::server::shares::boundary_org_id(core, proj))
                                .is_some_and(|trigger_org| {
                                    crate::server::shares::orgs_equal(
                                        core,
                                        &trigger_org,
                                        &canonical_org,
                                    )
                                });
                        }
                        false
                    });
                    matches_folder || matches_scope
                });
            saved.triggers = kept;
            removed
        });
        for trigger in &removed {
            push_reminders::sync_cancel_for_org_async(core, trigger, Some(org_id));
        }
        if !folder.is_empty() {
            let mut mirrored = self.mirrored.locked();
            if mirrored.remove(folder).is_some() {
                self.mirrored_kept.save(&*mirrored);
            }
        }
        removed.len()
    }

    pub(crate) fn new(data_dir: Option<&std::path::Path>) -> Self {
        let kept = Kept::new(data_dir, FILE);
        let saved = load_saved(&kept);
        let mirrored_kept = Kept::new(data_dir, MIRRORED_FILE);
        let mirrored = load_mirrored(&mirrored_kept);
        let parked = Mutex::new(park::index(&saved));
        let mail_state = super::mail::MailTriggerStore::new(data_dir);
        let dedupe = dedupe::DedupeStore::new(data_dir);
        Self {
            kept,
            state: Mutex::new(saved),
            mirrored_kept,
            mirrored: Mutex::new(mirrored),
            wake: Wake::default(),
            mail_wake: Arc::new(tokio::sync::Notify::new()),
            mail_state,
            dedupe,
            parked,
            ci_looking: Mutex::default(),
            ci_recently_fired: Mutex::default(),
            scope_keys: Mutex::default(),
            scope_revocation_epochs: Mutex::default(),
        }
    }

    pub(crate) fn dedupe(&self) -> &dedupe::DedupeStore {
        &self.dedupe
    }

    pub(super) fn first_time(
        &self,
        project_identity: &str,
        trigger_id: u64,
        delivery_id: &str,
        now: u64,
    ) -> bool {
        self.dedupe
            .check_and_record(project_identity, trigger_id, delivery_id, now)
    }

    pub(crate) fn shown(&self, agent_id: &str) -> Vec<ChatTrigger> {
        self.shown_where(|trigger| trigger.prompts(agent_id) && !trigger.waits_in_line())
    }

    pub(crate) fn on_board(&self, project: &str) -> Vec<ChatTrigger> {
        self.shown_where(|trigger| trigger.project_folder() == Some(project))
    }

    pub(crate) fn work_summary(&self, project: &str, work_id: u64) -> (u32, Option<u64>) {
        let state = self.state.locked();
        let mut count: u32 = 0;
        let mut next_at: Option<u64> = None;
        for trigger in &state.triggers {
            if !trigger.wait_chaser
                && trigger.work_project.as_deref() == Some(project)
                && trigger.work_id == Some(work_id)
            {
                count = count.saturating_add(1);
                if !trigger.rests() {
                    if let Some(at) = trigger.shown_next_at() {
                        next_at = Some(next_at.map_or(at, |prev| prev.min(at)));
                    }
                }
            }
        }
        (count, next_at)
    }

    pub(crate) fn for_work(&self, project: &str, work_id: u64) -> Vec<ChatTrigger> {
        self.shown_where(|trigger| {
            !trigger.wait_chaser
                && trigger.work_project.as_deref() == Some(project)
                && trigger.work_id == Some(work_id)
        })
    }

    pub(crate) fn pause_for_work(&self, core: &Core, project: &str, work_id: u64, now: u64) -> u32 {
        let paused = self.change(|state| {
            let mut paused = Vec::new();
            for trigger in &mut state.triggers {
                if !trigger.wait_chaser
                    && trigger.work_project.as_deref() == Some(project)
                    && trigger.work_id == Some(work_id)
                    && trigger.stopped.is_none()
                {
                    trigger.stopped = Some(now);
                    paused.push(trigger.clone());
                }
            }
            paused
        });
        for trigger in &paused {
            push_reminders::sync_cancel_async(core, trigger);
        }
        paused.len() as u32
    }

    fn shown_where(&self, keep: impl Fn(&Trigger) -> bool) -> Vec<ChatTrigger> {
        let state = self.state.locked();
        let mut shown: Vec<ChatTrigger> = state
            .triggers
            .iter()
            .filter(|trigger| keep(trigger))
            .map(Trigger::shown)
            .collect();
        sikemux_base::sort::by_key(&mut shown, |trigger| trigger.next_at.unwrap_or(u64::MAX));
        shown
    }

    pub(crate) fn next_at(&self, agent_id: &str) -> Option<u64> {
        let state = self.state.locked();
        state
            .triggers
            .iter()
            .filter(|trigger| {
                trigger.prompts(agent_id)
                    && trigger.ci.is_none()
                    && trigger.park.is_none()
                    && trigger.rundeck.is_none()
            })
            .filter_map(|trigger| trigger.next_at)
            .min()
    }

    /// Whether any active trigger is set to wake this agent's chat, including repeating schedules.
    pub(crate) fn has_wake(&self, agent_id: &str) -> bool {
        let state = self.state.locked();
        let active = state
            .triggers
            .iter()
            .filter(|trigger| trigger.prompts(agent_id) && !trigger.rests())
            .any(|trigger| {
                if let Some(check) = &trigger.check {
                    return !check.fired();
                }
                if trigger.ci.is_some() || trigger.park.is_some() {
                    return true;
                }
                match trigger.when {
                    TriggerWhen::Once { .. }
                    | TriggerWhen::Every { .. }
                    | TriggerWhen::Daily { .. } => trigger.next_at.is_some(),
                    TriggerWhen::Ci { .. }
                    | TriggerWhen::Webhook { .. }
                    | TriggerWhen::Mail { .. } => true,
                }
            });
        active
            || state.firing.iter().any(|in_flight| {
                in_flight.trigger.agent_id == agent_id
                    && in_flight.trigger.board.is_none()
                    && !in_flight.trigger.after_push()
            })
    }

    /// Returns the agent's active self-set wait: CI, park, soonest one-shot timer, or unfired check.
    pub(crate) fn wait_of(
        &self,
        agent_id: &str,
        rested_at: u64,
        expected: impl Fn(&str) -> Option<u64>,
    ) -> Option<TurnWait> {
        let state = self.state.locked();
        let mine = || {
            state
                .triggers
                .iter()
                .filter(|trigger| trigger.prompts(agent_id) && !trigger.rests())
                .chain(
                    state
                        .firing
                        .iter()
                        .map(|in_flight| &in_flight.trigger)
                        .filter(|trigger| {
                            trigger.agent_id == agent_id && !trigger.is_project_scoped()
                        }),
                )
        };
        if let Some(trigger) = mine().find(|trigger| trigger.ci.is_some()) {
            return trigger.ci.as_ref().map(|ci| TurnWait {
                kind: TurnWaitKind::Ci,
                what: trigger.title.clone(),
                started_at: ci.since(),
                expected_ms: expected(&ci.waits_on()),
                until: None,
                place: None,
                by: None,
                agent: None,
                agents: Vec::new(),
            });
        }
        if let Some((trigger, park)) =
            mine().find_map(|trigger| Some((trigger, trigger.park.as_ref()?)))
        {
            return Some(TurnWait {
                kind: park.kind(),
                what: trigger.title.clone(),
                started_at: park.since,
                expected_ms: park.waits_on().and_then(|on| expected(&on)),
                until: None,
                place: None,
                by: None,
                agent: park.agent().map(str::to_owned),
                agents: park.agent().map(str::to_owned).into_iter().collect(),
            });
        }
        let soonest = mine()
            .filter(|trigger| matches!(trigger.when, TriggerWhen::Once { .. }))
            .filter_map(|trigger| Some((trigger, trigger.next_at?)))
            .min_by_key(|(_, at)| *at);
        let Some((trigger, at)) = soonest else {
            if let Some(trigger) = mine()
                .filter(|trigger| trigger.check.as_ref().is_some_and(|check| !check.fired()))
                .min_by_key(|trigger| trigger.set.as_ref().map(|set| set.at))
            {
                return Some(TurnWait {
                    kind: TurnWaitKind::Watch,
                    what: trigger.title.clone(),
                    started_at: trigger.set.as_ref().map_or(rested_at, |set| set.at),
                    expected_ms: None,
                    until: None,
                    place: None,
                    by: None,
                    agent: None,
                    agents: Vec::new(),
                });
            }
            let trigger = state
                .firing
                .iter()
                .map(|in_flight| &in_flight.trigger)
                .find(|trigger| trigger.agent_id == agent_id && !trigger.is_project_scoped())?;
            return Some(TurnWait {
                kind: match trigger.check.is_some() {
                    true => TurnWaitKind::Watch,
                    false => TurnWaitKind::Timer,
                },
                what: trigger.title.clone(),
                started_at: rested_at,
                expected_ms: None,
                until: None,
                place: None,
                by: None,
                agent: None,
                agents: Vec::new(),
            });
        };
        Some(TurnWait {
            kind: TurnWaitKind::Timer,
            what: trigger.title.clone(),
            started_at: rested_at.min(at),
            expected_ms: None,
            until: Some(at),
            place: None,
            by: None,
            agent: None,
            agents: Vec::new(),
        })
    }

    pub(crate) fn turn_ended(&self, agent_id: &str, waits: bool) {
        let prompted = |trigger: &Trigger| {
            trigger.prompts(agent_id) && trigger.check.as_ref().is_some_and(check::Check::prompted)
        };
        if !self.state.locked().triggers.iter().any(prompted) {
            return;
        }
        self.change(|state| {
            let checks = (state.triggers.iter_mut())
                .filter(|trigger| prompted(trigger))
                .filter_map(|trigger| trigger.check.as_mut());
            for check in checks {
                check.turn_ended(waits);
            }
        });
    }

    pub(crate) fn count(&self, agent_id: &str) -> u32 {
        let state = self.state.locked();
        let mine = state
            .triggers
            .iter()
            .filter(|trigger| trigger.prompts(agent_id) && !trigger.waits_in_line())
            .count();
        let firing = state
            .firing
            .iter()
            .filter(|in_flight| {
                in_flight.trigger.agent_id == agent_id
                    && !in_flight.trigger.is_project_scoped()
                    && !in_flight.trigger.waits_in_line()
            })
            .count();
        (mine + firing) as u32
    }

    pub(super) fn begin_firing(&self, core: &Arc<Core>, trigger: &Trigger) -> Option<FiringGuard> {
        self.state.locked().start_firing(core, trigger)
    }

    pub(super) fn finish_firing(&self, token: u64) {
        self.state
            .locked()
            .firing
            .retain(|in_flight| in_flight.token != token);
    }

    pub(crate) fn titles(&self, agent_id: &str) -> Vec<String> {
        (self.state.locked().triggers.iter())
            .filter(|trigger| trigger.prompts(agent_id) && !trigger.waits_in_line())
            .map(|trigger| trigger.title.clone())
            .collect()
    }

    pub(super) fn any_paused(&self) -> bool {
        let state = self.state.locked();
        state
            .triggers
            .iter()
            .any(|trigger| trigger.paused.is_some())
    }

    pub(crate) fn held(&self) -> Held {
        let state = self.state.locked();
        let mut held: Held = Vec::new();
        for trigger in &state.triggers {
            let Some(chat) = &trigger.paused else {
                continue;
            };
            match held.iter_mut().find(|(kept, _)| kept.id() == chat.id()) {
                Some((_, triggers)) => triggers.push(trigger.shown()),
                None => held.push((chat.clone(), vec![trigger.shown()])),
            }
        }
        for (_, triggers) in &mut held {
            sikemux_base::sort::by_key(triggers, |trigger| trigger.next_at.unwrap_or(u64::MAX));
        }
        held
    }

    pub(super) fn change<T>(&self, change: impl FnOnce(&mut Saved) -> T) -> T {
        let mut state = self.state.locked();
        let out = change(&mut state);
        self.kept.save(&*state);
        *self.parked.locked() = park::index(&state);
        drop(state);
        self.wake.now();
        self.mail_wake.notify_waiters();
        out
    }

    pub(super) fn has_mirrored_hook(&self, hook_id: &str) -> bool {
        self.mirrored.locked().values().any(|list| {
            list.iter()
                .any(|trigger| trigger.hook_id.as_deref() == Some(hook_id))
        })
    }

    /// Pops due triggers and advances repeating schedules to their next fire time.
    pub(super) fn take_due(&self, core: Option<&Arc<Core>>, now: u64) -> Due {
        let mut state = self.state.locked();
        let mut firing = Vec::new();
        let mut looking = Vec::new();
        let mut moved = Vec::new();
        let mut acked_reminders = Vec::new();
        let mut changed = false;
        state.triggers.retain_mut(|trigger| {
            let Some(due) = trigger.next_at.filter(|due| *due <= now) else {
                return true;
            };
            if trigger.rests() && !trigger.reopens_chat() {
                return true;
            }
            changed = true;
            if let Some(watch) = &trigger.ci {
                looking.push(trigger.id);
                trigger.next_at = Some(now + watch.look_again_ms());
                return true;
            }
            if let Some(run) = &trigger.rundeck {
                if now < run.gives_up_at {
                    looking.push(trigger.id);
                    trigger.next_at = Some((now + rundeck::LOOK_AGAIN_MS).min(run.gives_up_at));
                    return true;
                }
                let mut timed_out = trigger.clone();
                timed_out.prompt = format!("{}\n\n{}", trigger.prompt, run.timed_out(now));
                firing.push(Firing {
                    trigger: timed_out,
                    late: None,
                    last: true,
                    request: None,
                    in_flight: None,
                });
                return false;
            }
            if let Some(park) = &trigger.park {
                let mut timed_out = trigger.clone();
                timed_out.prompt = format!("{}\n\n{}", trigger.prompt, park.timed_out(now));
                firing.push(Firing {
                    trigger: timed_out,
                    late: None,
                    last: true,
                    request: None,
                    in_flight: None,
                });
                return false;
            }
            let late = now.saturating_sub(due) > LATE_GRACE_MS;
            let budget_exhausted = match trigger.remaining_fires {
                Some(0) => return false,
                Some(1) => {
                    trigger.remaining_fires = Some(0);
                    true
                }
                Some(rem) => {
                    trigger.remaining_fires = Some(rem - 1);
                    false
                }
                None => false,
            };
            let next = if budget_exhausted {
                None
            } else {
                next_after(&trigger.when, due, now)
            };
            let last = next.is_none();
            if push_reminders::is_candidate(trigger) {
                acked_reminders.push((trigger.clone(), due, next));
            }
            if trigger.check.is_some() {
                looking.push(trigger.id);
                moved.push(trigger.clone());
            } else if !late || (last && (trigger.paused.is_none() || trigger.reopens_chat())) {
                let is_fresh = match (&trigger.scope_id, &trigger.cloud_id) {
                    (Some(scope_id), Some(cloud_id)) => {
                        let key = cloud::schedule_idempotency_key(cloud_id, due);
                        self.dedupe.check_and_record(scope_id, 0, &key, now)
                    }
                    _ => true,
                };
                if is_fresh {
                    firing.push(Firing {
                        trigger: trigger.clone(),
                        late: late.then_some(Late::HostOff(due)),
                        last,
                        request: None,
                        in_flight: None,
                    });
                } else {
                    moved.push(trigger.clone());
                }
            } else {
                moved.push(trigger.clone());
            }
            trigger.next_at = next;
            next.is_some()
        });
        if let Some(core) = core {
            for item in &mut firing {
                item.in_flight = state.start_firing(core, &item.trigger);
            }
        }
        if changed {
            self.kept.save(&*state);
            *self.parked.locked() = park::index(&state);
        }
        let next = state
            .triggers
            .iter()
            .filter(|trigger| !trigger.rests() || trigger.reopens_chat())
            .filter_map(|trigger| trigger.next_at)
            .min();
        Due {
            firing,
            looking,
            moved,
            next,
            acked_reminders,
        }
    }

    pub(super) fn close(&self, agent_id: &str, chat: Option<HeldChat>) -> Vec<Trigger> {
        self.change(|state| {
            let mine = |trigger: &Trigger| trigger.prompts(agent_id);
            if let Some(chat) = &chat {
                for trigger in state.triggers.iter_mut().filter(|trigger| mine(trigger)) {
                    trigger.paused = Some(chat.clone());
                }
                return Vec::new();
            }
            let (gone, kept) = std::mem::take(&mut state.triggers)
                .into_iter()
                .partition(|trigger| mine(trigger));
            state.triggers = kept;
            gone
        })
    }

    pub(super) fn end(&self, gone: &[String]) -> Vec<Trigger> {
        let ends = |trigger: &Trigger| {
            (trigger.ends_with_chat() && gone.contains(&trigger.agent_id))
                || (trigger.paused.is_some() && !trigger.outlives_chat())
        };
        if !self.state.locked().triggers.iter().any(ends) {
            return Vec::new();
        }
        self.change(|state| {
            let (ended, kept) = std::mem::take(&mut state.triggers)
                .into_iter()
                .partition(ends);
            state.triggers = kept;
            ended
        })
    }

    pub(super) fn agents(&self) -> Vec<String> {
        let mut agents: Vec<String> = self
            .state
            .locked()
            .triggers
            .iter()
            .filter(|trigger| trigger.ends_with_chat())
            .map(|trigger| trigger.agent_id.clone())
            .collect();
        agents.sort();
        agents.dedup();
        agents
    }
}

fn is_legacy_mod_trigger(entry: &serde_json::Value) -> bool {
    entry
        .get("when")
        .and_then(|when| when.get("kind"))
        .and_then(serde_json::Value::as_str)
        == Some("mod")
}

fn load_saved(kept: &Kept) -> Saved {
    let Some(mut value) = kept.load::<Option<serde_json::Value>>() else {
        return Saved::default();
    };
    let mut pruned = false;
    if let Some(list) = value
        .get_mut("triggers")
        .and_then(serde_json::Value::as_array_mut)
    {
        let before = list.len();
        list.retain(|entry| !is_legacy_mod_trigger(entry));
        pruned = list.len() != before;
    }
    match serde_json::from_value::<Saved>(value) {
        Ok(saved) => {
            if pruned {
                kept.save(&saved);
            }
            saved
        }
        Err(error) => {
            kept.set_aside(&error.to_string());
            Saved::default()
        }
    }
}

fn load_mirrored(kept: &Kept) -> HashMap<String, Vec<ReplicatedTrigger>> {
    let Some(mut value) = kept.load::<Option<serde_json::Value>>() else {
        return HashMap::new();
    };
    let mut pruned = false;
    if let Some(map) = value.as_object_mut() {
        for list in map.values_mut() {
            if let Some(items) = list.as_array_mut() {
                let before = items.len();
                items.retain(|entry| !is_legacy_mod_trigger(entry));
                if items.len() != before {
                    pruned = true;
                }
            }
        }
    }
    match serde_json::from_value::<HashMap<String, Vec<ReplicatedTrigger>>>(value) {
        Ok(mirrored) => {
            if pruned {
                kept.save(&mirrored);
            }
            mirrored
        }
        Err(error) => {
            kept.set_aside(&error.to_string());
            HashMap::new()
        }
    }
}
