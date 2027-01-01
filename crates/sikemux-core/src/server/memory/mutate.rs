//! Mutations on stored memory rules and knowledge (add, keep, amend, change).

use sikemux_calls::memory::{MemoryUpdateParams, NewMemory};
use sikemux_process::sync::Locked;
use sikemux_view::memory::{Knowledge, Learned, MemoryCheck, MemoryRule, Stale, Store};

use super::super::board::goal;
use super::super::parts::Parts;
use super::super::workspace_state::WorkspaceParts;
use super::super::Core;
use super::tools::{said_by_person, BRING_BACK};
use super::{
    anchor, moving, now_check, org, removed, spec, tell_clients, waiting, wide, Held, State,
    MAX_ABOUT, MAX_ABOUT_CHARS, MAX_CHECK_CHARS, MAX_ENTRIES, MAX_STORES, MAX_TEXT_CHARS,
    NOT_IN_SPACE, NOT_SHARED, PERSONAL,
};
use crate::text::to_keep;

pub(super) fn abouts(about: Vec<String>) -> Result<Vec<String>, String> {
    if about.len() > MAX_ABOUT {
        return Err(format!("about names at most {MAX_ABOUT} paths or services"));
    }
    let mut kept: Vec<String> = Vec::new();
    for item in about {
        let item = item.trim();
        if item.is_empty() || item.chars().count() > MAX_ABOUT_CHARS {
            return Err(format!(
                "each of about must be a path or a service's name, at most {MAX_ABOUT_CHARS} characters"
            ));
        }
        if !kept.iter().any(|known| known.eq_ignore_ascii_case(item)) {
            kept.push(item.to_owned());
        }
    }
    Ok(kept)
}

pub(super) fn checked_check(check: MemoryCheck) -> Result<MemoryCheck, String> {
    let fits = |text: &str| !text.trim().is_empty() && text.chars().count() <= MAX_CHECK_CHARS;
    let fine = match &check {
        MemoryCheck::PathExists { path } => fits(path),
        MemoryCheck::HostAnswers { host, port } => fits(host) && *port > 0,
    };
    if fine {
        Ok(check)
    } else {
        Err(format!(
            "check needs a path, or a host and a port, of at most {MAX_CHECK_CHARS} characters"
        ))
    }
}

/// What the store under `key` keeps, kept from now on when it kept nothing yet.
pub(super) fn holding<'a>(
    state: &'a mut State,
    key: &str,
    store: Store,
) -> Result<&'a mut Held, String> {
    let in_use = state
        .held
        .values()
        .filter(|held| state.in_use(held))
        .count();
    if !state.held.contains_key(key) && in_use >= MAX_STORES {
        return Err(format!(
            "Sikemux already keeps rules and knowledge for {MAX_STORES} projects, as many as it can"
        ));
    }
    let shared_with = (store == Store::Project)
        .then(|| {
            state
                .shared
                .get(key)
                .and_then(|entries| entries.first())
                .map(|shared| shared.org.clone())
        })
        .flatten();
    Ok((state.held.entry(key.to_owned())).or_insert_with(|| Held {
        shared_with,
        ..Held::new(key, store)
    }))
}

/// What the store under `key` keeps, or the person's own store once no other can be kept.
pub(super) fn check_add_org_boundaries(
    taint: &crate::server::space::taint::TaintRegistry,
    agent_id: &str,
    caller_space: Option<&str>,
    space_org: Option<&str>,
    project_orgs: &[String],
    store: Store,
) -> Result<(), String> {
    let check_for = |caller_org: Option<&str>| -> Result<(), String> {
        let target = match store {
            Store::Personal => crate::server::space::taint::WriteTarget::Personal,
            Store::Space => crate::server::space::taint::WriteTarget::Space {
                space_id: caller_space.unwrap_or(""),
                org_id: space_org,
            },
            Store::Project => {
                crate::server::space::taint::WriteTarget::Project { org_id: caller_org }
            }
            Store::Org => crate::server::space::taint::WriteTarget::Org {
                org_id: caller_org.unwrap_or(""),
            },
        };
        taint.check_space_boundary_write(Some(agent_id), caller_space, caller_org, target)
    };
    if project_orgs.is_empty() {
        check_for(None)
    } else {
        for org in project_orgs {
            check_for(Some(org.as_str()))?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct CallerWorkspaceBoundary {
    space_id: Option<String>,
    space_org: Option<String>,
    boundary_org: Option<String>,
}

fn check_agent_write_boundaries_with_state(
    core: &Core,
    state: &State,
    agent_id: &str,
    project: &str,
    store: Store,
    workspace: &CallerWorkspaceBoundary,
) -> Result<(), String> {
    let caller_space = state
        .space_id_of(project)
        .map(str::to_owned)
        .or_else(|| workspace.space_id.clone());
    let space_org = caller_space
        .as_deref()
        .and_then(|sid| state.space_orgs.get(sid).cloned().flatten())
        .or_else(|| workspace.space_org.clone());
    let mut project_orgs: Vec<String> = Vec::new();
    if let Some(org) = space_org.as_deref().filter(|o| !o.is_empty()) {
        project_orgs.push(org.to_owned());
    }
    if let Some(org) = workspace
        .boundary_org
        .as_deref()
        .filter(|org| !org.is_empty())
        .map(str::to_owned)
    {
        if !project_orgs.contains(&org) {
            project_orgs.push(org);
        }
    }
    for shared in state.org_shared(project) {
        if !shared.org.is_empty() && !project_orgs.contains(&shared.org) {
            project_orgs.push(shared.org.clone());
        }
    }
    check_add_org_boundaries(
        core.space().taint(),
        agent_id,
        caller_space.as_deref(),
        space_org.as_deref(),
        &project_orgs,
        store,
    )?;
    if store == Store::Personal {
        let taint = core.space().taint().state(agent_id);
        if taint.read_untrusted {
            return Err(
                "Home/Work boundary guard refused write to personal scope: session read untrusted external content."
                    .into(),
            );
        }
        if !taint.read_summary_only_scopes.is_empty() {
            return Err(
                "Home/Work boundary guard refused write to personal scope: session holds summary-only confidential data."
                    .into(),
            );
        }
    }
    Ok(())
}

fn caller_workspace_boundary(
    core: &Core,
    agent_id: &str,
    project: &str,
) -> CallerWorkspaceBoundary {
    let space = (!project.is_empty())
        .then(|| {
            core.workspaces()
                .space_of_path(std::path::Path::new(project))
        })
        .flatten()
        .or_else(|| core.workspaces().space_of_chief(agent_id));
    CallerWorkspaceBoundary {
        space_id: space.as_ref().map(|s| s.id.clone()),
        space_org: space.and_then(|s| s.org_id),
        boundary_org: crate::server::shares::caller_boundary_org(core, Some(agent_id), project),
    }
}

pub(super) fn check_agent_memory_write(
    core: &Core,
    agent_id: &str,
    project: &str,
    store: Store,
) -> Result<(), String> {
    let workspace = caller_workspace_boundary(core, agent_id, project);
    let state = core.memory().state.locked();
    check_agent_write_boundaries_with_state(core, &state, agent_id, project, store, &workspace)
}

pub(super) fn holding_or_personal<'a>(
    state: &'a mut State,
    key: &str,
    store: Store,
) -> &'a mut Held {
    let (key, store) = match key != PERSONAL && holding(state, key, store).is_ok() {
        true => (key, store),
        false => (PERSONAL, Store::Personal),
    };
    (state.held.entry(key.to_owned())).or_insert_with(|| Held::new(key, store))
}

/// Keeps a new entry in the store it names. An agent keeps notes in the org's own store; a
/// project's org rules come only by the person's move.
pub(super) fn add(
    core: &Core,
    project: &str,
    new: NewMemory,
    learned: Learned,
) -> Result<u64, String> {
    match adding(core, project, new, learned)? {
        Ok(id) => Ok(id),
        Err(wide::Kept::Id(id)) => Err(format!("Sikemux already keeps that, as #{id}")),
        Err(wide::Kept::Said(said)) => Err(said),
    }
}

fn adding(
    core: &Core,
    project: &str,
    mut new: NewMemory,
    learned: Learned,
) -> Result<Result<u64, wide::Kept>, String> {
    let mut learned = moving::named(core, learned);
    let (text, raw_store) = match &new {
        NewMemory::Rule { text, store, .. } | NewMemory::Knowledge { text, store, .. } => {
            (to_keep(text, "text", MAX_TEXT_CHARS)?, *store)
        }
    };
    let acting_agent = learned
        .agent
        .clone()
        .or_else(|| learned.with.as_ref().map(|said| said.agent.clone()));
    let caller_ws = acting_agent
        .as_deref()
        .map(|agent_id| caller_workspace_boundary(core, agent_id, project))
        .unwrap_or_default();
    let mut state = core.memory().state.locked();
    let store = if raw_store == Store::Project && state.is_space_home(project) {
        Store::Space
    } else {
        raw_store
    };
    if let Some(agent_id) = acting_agent.as_deref() {
        check_agent_write_boundaries_with_state(
            core, &state, agent_id, project, store, &caller_ws,
        )?;
    }
    let mut writer = None;
    let key = match store {
        Store::Org => {
            match wide::prepare(core, &mut state, project, &mut new, &mut learned, &text)? {
                Ok(shared) => {
                    writer = Some(shared.member.clone());
                    shared.key()
                }
                Err(kept) => return Ok(Err(kept)),
            }
        }
        _ => state.key_for(project, store),
    };
    if key.is_empty() {
        return Err(match store {
            Store::Space => NOT_IN_SPACE.into(),
            _ => NOT_SHARED.into(),
        });
    }
    let held = holding(&mut state, &key, store)?;
    if store == Store::Project && !project.is_empty() && key != project {
        held.was.insert(project.to_owned());
    }
    if held.active_len() >= MAX_ENTRIES {
        let now = sikemux_process::clock::epoch_ms();
        let _ = super::hygiene::compact_held(held, now);
    }
    if held.active_len() >= MAX_ENTRIES {
        return Err(format!(
            "That store already keeps {MAX_ENTRIES} active rules and knowledge; retire some first"
        ));
    }
    let normalized = super::hygiene::normalized_key(&text);
    let known = match &new {
        NewMemory::Rule { .. } => (held.rules.iter())
            .find(|rule| {
                rule.superseded_by.is_none()
                    && super::hygiene::normalized_key(&rule.text) == normalized
            })
            .map(|rule| rule.id),
        NewMemory::Knowledge { .. } => (held.knowledge.iter())
            .find(|known| {
                known.superseded_by.is_none()
                    && super::hygiene::normalized_key(&known.text) == normalized
            })
            .map(|known| known.id),
    };
    if let Some(id) = known {
        return Err(format!("Sikemux already keeps that, as #{id}"));
    }
    let is_rule = matches!(&new, NewMemory::Rule { .. });
    let supersedes_target = match &new {
        NewMemory::Rule { supersedes, .. } | NewMemory::Knowledge { supersedes, .. } => *supersedes,
    };
    let superseded_target = if let Some(old_id) = supersedes_target {
        let found = state.applying(project).find_map(|candidate| {
            let matched = if is_rule {
                candidate.rules.iter().any(|rule| rule.id == old_id)
            } else {
                candidate.knowledge.iter().any(|known| known.id == old_id)
            };
            matched.then(|| (candidate.key.clone(), candidate.store))
        });
        let Some((target_key, target_store)) = found else {
            return Err(format!(
                "Cannot supersede #{old_id}: no matching entry exists in this project's memory"
            ));
        };
        if let Some(agent_id) = acting_agent.as_deref() {
            check_agent_write_boundaries_with_state(
                core,
                &state,
                agent_id,
                project,
                target_store,
                &caller_ws,
            )?;
        }
        Some((old_id, target_key))
    } else {
        None
    };
    let id = state.next_id(&key);
    let held = state
        .held
        .get_mut(&key)
        .ok_or("the store went while it was being written to")?;
    let sync_id = (store == Store::Personal).then(|| uuid::Uuid::new_v4().to_string());
    let updated_at = (store == Store::Personal).then_some(learned.at);
    let is_agent = learned.agent.is_some();
    let (delta_kind, delta_text, delta_pin) = match new {
        NewMemory::Rule {
            sensitive,
            pinned,
            supersedes,
            ..
        } => {
            let sensitive = sensitive || crate::sessions::asked::may_hold_pii(&text);
            let line_text = crate::text::one_line(&text);
            let (anchored_paths, anchored_sha) = if is_agent && store == Store::Project {
                anchor::anchor_for(project, &text, &[])
            } else {
                (Vec::new(), None)
            };
            let signer = spec::SpecSigner::from_learned(&learned, store);
            held.rules.push(MemoryRule {
                id,
                text,
                sensitive,
                learned,
                was: None,
                moved: None,
                pinned,
                supersedes,
                superseded_by: None,
                sync_id,
                updated_at,
                anchored_paths,
                anchored_sha,
                stale: None,
            });
            spec::sign_rule(held, id, spec::SpecAction::Added, signer, &line_text);
            ("Rule", line_text, pinned)
        }
        NewMemory::Knowledge {
            about,
            sensitive,
            check,
            pinned,
            supersedes,
            ..
        } => {
            let sensitive = sensitive || crate::sessions::asked::may_hold_pii(&text);
            let line_text = crate::text::one_line(&text);
            let about = abouts(about)?;
            let (anchored_paths, anchored_sha) = if is_agent && store == Store::Project {
                anchor::anchor_for(project, &text, &about)
            } else {
                (Vec::new(), None)
            };
            held.knowledge.push(Knowledge {
                id,
                text,
                about,
                sensitive,
                check: check.map(checked_check).transpose()?,
                learned,
                was: None,
                checked: None,
                stale: None,
                moved: None,
                pinned,
                supersedes,
                superseded_by: None,
                sync_id,
                updated_at,
                anchored_paths,
                anchored_sha,
            });
            ("Knowledge", line_text, pinned)
        }
    };
    if let Some(member) = writer {
        held.writers.insert(id, member);
    }
    if let Some(full) = org::too_big(held) {
        held.rules.retain(|rule| rule.id != id);
        held.knowledge.retain(|known| known.id != id);
        held.writers.remove(&id);
        return Err(full);
    }
    let mut superseded_keys: Vec<String> = Vec::new();
    if let Some((old_id, target_key)) = superseded_target {
        if let Some(candidate) = state.held.get_mut(&target_key) {
            if is_rule {
                if let Some(old_rule) = candidate.rules.iter_mut().find(|rule| rule.id == old_id) {
                    old_rule.superseded_by = Some(id);
                }
            } else if let Some(old_known) = candidate
                .knowledge
                .iter_mut()
                .find(|known| known.id == old_id)
            {
                old_known.superseded_by = Some(id);
            }
        }
        if target_key != key {
            superseded_keys.push(target_key);
        }
    }
    for other_key in &superseded_keys {
        core.memory().save(&mut state, other_key);
    }
    core.memory().save(&mut state, &key);
    let change_scope = (store != Store::Personal).then(|| key.clone());
    drop(state);
    let pin_tag = if delta_pin { " [pinned]" } else { "" };
    let sup_tag = supersedes_target
        .map(|old| format!(" (supersedes #{old})"))
        .unwrap_or_default();
    core.memory().record_change(
        change_scope,
        format!("{delta_kind} #{id}{pin_tag}: {delta_text}{sup_tag}"),
    );
    tell_clients(core, false);
    Ok(Ok(id))
}

/// Keeps a rule or knowledge, or a goal's rule on its card; answers what
/// happened, in words.
pub(super) fn keep(
    core: &Core,
    project: &str,
    new: NewMemory,
    learned: Learned,
) -> Result<String, String> {
    match new {
        NewMemory::Rule {
            text,
            goal: Some(card),
            sensitive,
            store,
            ..
        } => {
            if sensitive || store == Store::Personal {
                return Err("A goal's rule shows on its card and belongs to its project; keep sensitive or personal rules without goal".into());
            }
            let rule = goal::Change::of(goal::List::Rules, None, Some(&text), None, false)?;
            goal::change(core, project, Some(card), goal::List::Rules, rule, learned)
        }
        new => match adding(core, project, new, learned)? {
            Ok(id) => Ok(format!("Kept as #{id}.")),
            Err(wide::Kept::Id(id)) => Err(format!("Sikemux already keeps that, as #{id}")),
            Err(wide::Kept::Said(said)) => Ok(said),
        },
    }
}

pub(super) fn amend(
    core: &Core,
    project: &str,
    update: MemoryUpdateParams,
    by: Learned,
) -> Result<(), String> {
    if let Some(store) = update.store {
        return moving::move_to(
            core,
            project,
            update.id,
            store,
            by,
            update.kept,
            update.target_child.as_deref(),
        );
    }
    if update.not_now {
        return moving::not_now(core, project, update.id);
    }
    let Some(card) = update.goal else {
        return change(core, project, update, by);
    };
    if update.wrong.is_some()
        || update.about.is_some()
        || update.check.is_some()
        || update.drop_check
    {
        return Err(format!(
            "#{} is a goal's rule: correct it with text, or retire it",
            update.id
        ));
    }
    let rule = goal::Change::of(
        goal::List::Rules,
        Some(update.id),
        update.text.as_deref(),
        None,
        update.retire,
    )?;
    goal::change(core, project, Some(card), goal::List::Rules, rule, by).map(drop)
}

pub(super) fn change(
    core: &Core,
    project: &str,
    update: MemoryUpdateParams,
    by: Learned,
) -> Result<(), String> {
    let by_is_agent = by.agent.is_some();
    let saying = usize::from(update.text.is_some())
        + usize::from(update.wrong.is_some())
        + usize::from(update.retire);
    if saying > 1 {
        return Err("Say one of text, to correct it, wrong, when it no longer holds and you do not know what does, or retire".into());
    }
    if update.check.is_some() && update.drop_check {
        return Err("Say check or dropCheck, not both".into());
    }
    let text = update
        .text
        .as_deref()
        .map(|text| to_keep(text, "text", MAX_TEXT_CHARS))
        .transpose()?;
    let wrong = update
        .wrong
        .as_deref()
        .map(|why| to_keep(why, "wrong", MAX_TEXT_CHARS))
        .transpose()?;
    let about = update.about.map(abouts).transpose()?;
    let check = update.check.map(checked_check).transpose()?;
    let id = update.id;
    {
        let state = core.memory().state.locked();
        let key = state.key_holding(project, id).ok();
        let refused = (key.as_ref())
            .and_then(|key| org::refused(core, &state, project, key, id, by.agent.is_some()));
        if let Some(refused) = refused {
            return Err(refused);
        }
        let to_org = key.as_deref().is_some_and(org::is_wide_key);
        if let (true, Some(text)) = (to_org, &text) {
            super::wide::unfit(
                core,
                by.agent.as_deref(),
                text,
                update.sensitive == Some(true),
            )
            .map_or(Ok(()), Err)?;
        }
    }
    let caller_ws = by
        .agent
        .as_deref()
        .map(|agent_id| caller_workspace_boundary(core, agent_id, project))
        .unwrap_or_default();
    let only_id = saying == 0
        && about.is_none()
        && check.is_none()
        && !update.drop_check
        && update.pinned.is_none()
        && update.sensitive.is_none()
        && update.supersedes.is_none();
    if now_check::is_set_aside(core, project, id) {
        if let Some(agent_id) = by.agent.as_deref() {
            let state = core.memory().state.locked();
            let store = state
                .applying(project)
                .find(|held| held.set_aside.iter().any(|apart| apart.rule.id == id))
                .map(|held| held.store)
                .ok_or_else(|| format!("#{id} is not a rule set aside for this project"))?;
            check_agent_write_boundaries_with_state(
                core, &state, agent_id, project, store, &caller_ws,
            )?;
        }
        return match only_id {
            true => now_check::bring_back_asked(core, project, id, &by),
            false => Err(format!("#{id} is set aside: {BRING_BACK}")),
        };
    }
    let only_wrong = saying == 1 && about.is_none() && check.is_none() && !update.drop_check;
    if let Some(said) = wrong
        .as_deref()
        .filter(|_| only_wrong && by.agent.is_some())
    {
        let is_rule = {
            let state = core.memory().state.locked();
            let store = (state.applying(project))
                .find(|held| held.rules.iter().any(|rule| rule.id == id))
                .map(|held| held.store);
            if let (Some(store), Some(agent_id)) = (store, by.agent.as_deref()) {
                check_agent_write_boundaries_with_state(
                    core, &state, agent_id, project, store, &caller_ws,
                )?;
            }
            store.is_some()
        };
        if let Some(done) = is_rule
            .then(|| now_check::labelled(core, project, id, said, &by))
            .flatten()
        {
            return done;
        }
    }
    let acting = (by.agent.clone()).filter(|_| update.retire || text.is_some());
    let persons_turn =
        (acting.as_deref()).is_some_and(|agent| now_check::persons_turn(core, agent));
    let overruled = acting.is_some() && crate::server::chief::kept_by_overrule(core, project, id);
    let new_words_persons = match (acting.as_deref(), text.as_deref()) {
        (Some(agent), Some(text)) => said_by_person(core, agent, text),
        _ => false,
    };
    let mut state = core.memory().state.locked();
    if state.promoting == Some(id) {
        return Err(format!("#{id} is being promoted to the workspace playbook"));
    }
    let key = state.key_holding(project, id)?;
    if let Some(agent_id) = by.agent.as_deref() {
        if let Some(store) = state.held.get(&key).map(|held| held.store) {
            check_agent_write_boundaries_with_state(
                core, &state, agent_id, project, store, &caller_ws,
            )?;
        }
        if let Some(old_id) = update.supersedes {
            if let Some(target_store) = state
                .applying(project)
                .find(|held| {
                    held.holds(old_id) || held.set_aside.iter().any(|apart| apart.rule.id == old_id)
                })
                .map(|held| held.store)
            {
                check_agent_write_boundaries_with_state(
                    core,
                    &state,
                    agent_id,
                    project,
                    target_store,
                    &caller_ws,
                )?;
            }
        }
    }
    let persons_rule = (state.held.get(&key))
        .and_then(|held| held.rules.iter().find(|rule| rule.id == id))
        .filter(|rule| rule.learned.agent.is_none());
    if let Some(rule) = persons_rule.filter(|_| acting.is_some()) {
        now_check::agent_may_change(rule, overruled, persons_turn)?;
    }
    let note_id =
        (acting.is_some() && persons_rule.is_some() && text.is_some() && !new_words_persons)
            .then(|| state.next_id(&key));
    let held = state
        .held
        .get_mut(&key)
        .ok_or("the store went while it was being changed")?;
    let store = held.store;
    let now = sikemux_process::clock::epoch_ms();
    let mut stale_moved = false;
    let mut delta_line: Option<String> = None;
    let (mut line, mut back, mut undone_already, mut removed_from) = (None, None, None, None);
    let mut superseded_old: Option<(bool, u64)> = None;
    if let Some(rule) = held.rules.iter_mut().find(|rule| rule.id == id) {
        let rule_change =
            wrong.is_none() && about.is_none() && check.is_none() && !update.drop_check;
        if !rule_change
            || (saying == 0
                && update.pinned.is_none()
                && update.sensitive.is_none()
                && update.supersedes.is_none())
        {
            return Err(format!(
                "#{id} is a rule: correct it with text, pin/unpin it, supersede another, or retire it"
            ));
        }
        if let Some(pin) = update.pinned {
            rule.pinned = pin;
        }
        if let Some(sensitive) = update.sensitive {
            rule.sensitive = sensitive;
        }
        if let Some(old_id) = update.supersedes {
            if old_id == id {
                return Err(format!("Rule #{id} cannot supersede itself"));
            }
            rule.supersedes = Some(old_id);
            superseded_old = Some((true, old_id));
        }
        if store == Store::Personal {
            rule.updated_at = Some(now);
            rule.sync_id
                .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
        }
        if saying == 0 {
            let pin_tag = if rule.pinned { " [pinned]" } else { "" };
            delta_line = Some(format!(
                "Rule #{id} updated{pin_tag}: {}",
                crate::text::one_line(&rule.text)
            ));
        } else {
            let agent = (by.agent.clone()).filter(|_| rule.learned.agent.is_none());
            match (text, agent) {
                (Some(text), Some(agent)) if note_id.is_none() => {
                    let was = std::mem::replace(&mut rule.text, text);
                    let mut learned = by;
                    learned.with =
                        (learned.agent.take()).map(|agent| sikemux_view::memory::SaidTo {
                            agent,
                            name: learned.name.take(),
                        });
                    rule.learned = moving::reworded(&rule.learned, learned);
                    line = Some((
                        now_check::line(
                            core,
                            project,
                            store,
                            rule,
                            &agent,
                            None,
                            Some(was.clone()),
                        ),
                        agent,
                    ));
                    delta_line = Some(format!(
                        "Rule #{id} updated: {}",
                        crate::text::one_line(&rule.text)
                    ));
                    rule.was = Some(was);
                }
                (Some(text), Some(agent)) => {
                    let at = (held.rules.iter().position(|rule| rule.id == id))
                        .ok_or("the rule went while it was being changed")?;
                    let rule = held.rules.remove(at);
                    if store == Store::Personal {
                        if let Some(sid) = rule.sync_id.clone() {
                            held.tombstones.insert(sid, now);
                        }
                    }
                    line = Some((
                        now_check::line(core, project, store, &rule, &agent, None, None),
                        agent.clone(),
                    ));
                    held.set_aside.push(now_check::SetAside {
                        rule,
                        commit: None,
                        at: now,
                        by: agent,
                    });
                    let kept_id = note_id.unwrap_or(id);
                    delta_line = Some(format!("Rule #{kept_id}: {}", crate::text::one_line(&text)));
                    let sensitive = crate::sessions::asked::may_hold_pii(&text);
                    let (anchored_paths, anchored_sha) =
                        if by.agent.is_some() && store == Store::Project {
                            anchor::anchor_for(project, &text, &[])
                        } else {
                            (Vec::new(), None)
                        };
                    held.rules.push(MemoryRule {
                        id: kept_id,
                        text,
                        sensitive,
                        learned: by,
                        was: None,
                        moved: None,
                        pinned: update.pinned.unwrap_or(false),
                        supersedes: update.supersedes,
                        superseded_by: None,
                        sync_id: (store == Store::Personal)
                            .then(|| uuid::Uuid::new_v4().to_string()),
                        updated_at: (store == Store::Personal).then_some(now),
                        anchored_paths,
                        anchored_sha,
                        stale: None,
                    });
                }
                (Some(text), None) => {
                    let flat = crate::text::one_line(&text);
                    let put_back =
                        (rule.was.clone()).filter(|was| crate::text::one_line(was) == flat);
                    let was = std::mem::replace(&mut rule.text, put_back.clone().unwrap_or(text));
                    if crate::sessions::asked::may_hold_pii(&rule.text) {
                        rule.sensitive = true;
                    }
                    let changed_by = (rule.learned.with.as_ref()).map(|with| with.agent.clone());
                    if put_back.is_none() && flat == crate::text::one_line(&was) {
                        undone_already = Some(flat);
                    }
                    back = put_back.and(changed_by);
                    rule.learned = moving::reworded(&rule.learned, by);
                    delta_line = Some(format!(
                        "Rule #{id} updated: {}",
                        crate::text::one_line(&rule.text)
                    ));
                    rule.was = Some(was);
                }
                (None, agent) => {
                    let at = (held.rules.iter().position(|rule| rule.id == id))
                        .ok_or("the rule went while it was being changed")?;
                    let rule = held.rules.remove(at);
                    if store == Store::Personal {
                        if let Some(sid) = rule.sync_id.clone() {
                            held.tombstones.insert(sid, now);
                        }
                    }
                    let kept_in_chat = (rule.learned.with.as_ref())
                        .filter(|_| by.agent.is_none() && rule.was.is_none())
                        .map(|with| with.agent.clone());
                    delta_line = Some(format!("Rule #{id} retired."));
                    if let Some(agent) = agent {
                        line = Some((
                            now_check::line(core, project, store, &rule, &agent, None, None),
                            agent.clone(),
                        ));
                        held.set_aside.push(now_check::SetAside {
                            rule,
                            commit: None,
                            at: now,
                            by: agent,
                        });
                    } else if let Some(agent) = kept_in_chat {
                        held.removed.push(removed::Removed::of(
                            &agent,
                            project,
                            rule.id,
                            rule.text,
                            store,
                            rule.sensitive,
                            false,
                        ));
                        removed_from = Some(agent);
                    }
                }
            }
        }
    } else if let Some(known) = held.knowledge.iter_mut().find(|known| known.id == id) {
        if saying == 0
            && about.is_none()
            && check.is_none()
            && !update.drop_check
            && update.pinned.is_none()
            && update.sensitive.is_none()
            && update.supersedes.is_none()
        {
            return Err(
                "Say what changes: text, wrong, retire, about, check, dropCheck, pinned or supersedes"
                    .into(),
            );
        }
        let was_stale = known.stale.is_some();
        let mut reanchor = false;
        if let Some(text) = text {
            if crate::sessions::asked::may_hold_pii(&text) {
                known.sensitive = true;
            }
            known.was = Some(std::mem::replace(&mut known.text, text));
            known.learned = moving::reworded(&known.learned, by.clone());
            known.stale = None;
            known.checked = None;
            reanchor = true;
        }
        if let Some(why) = wrong {
            known.stale = Some(Stale::Disputed {
                why,
                by: by.clone(),
            });
        }
        if let Some(about) = about {
            known.about = about;
            reanchor = true;
        }
        if reanchor && known.learned.agent.is_some() && store == Store::Project {
            let (paths, sha) = anchor::anchor_for(project, &known.text, &known.about);
            known.anchored_paths = paths;
            known.anchored_sha = sha;
            if matches!(known.stale, Some(Stale::CodeChanged { .. })) {
                known.stale = None;
            }
        }
        if let Some(pin) = update.pinned {
            known.pinned = pin;
        }
        if let Some(sensitive) = update.sensitive {
            known.sensitive = sensitive;
        }
        if let Some(old_id) = update.supersedes {
            if old_id == id {
                return Err(format!("Knowledge #{id} cannot supersede itself"));
            }
            known.supersedes = Some(old_id);
            superseded_old = Some((false, old_id));
        }
        if check.is_some() || update.drop_check {
            if matches!(known.stale, Some(Stale::Failed { .. })) {
                known.stale = None;
            }
            known.check = check;
            known.checked = None;
        }
        if store == Store::Personal {
            known.updated_at = Some(now);
            known
                .sync_id
                .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
        }
        let is_stale = known.stale.is_some() && !update.retire;
        stale_moved = was_stale != is_stale;
        let known_text = crate::text::one_line(&known.text);
        if update.retire {
            let removed_sync = known.sync_id.clone();
            let kept_in_chat = (known.learned.with.as_ref())
                .filter(|_| by.agent.is_none() && known.was.is_none())
                .map(|with| (with.agent.clone(), known.text.clone(), known.sensitive));
            held.knowledge.retain(|known| known.id != id);
            if store == Store::Personal {
                if let Some(sid) = removed_sync {
                    held.tombstones.insert(sid, now);
                }
            }
            if let Some((agent, text, sensitive)) = kept_in_chat {
                held.removed.push(removed::Removed::of(
                    &agent, project, id, text, store, sensitive, true,
                ));
                removed_from = Some(agent);
            }
            delta_line = Some(format!("Knowledge #{id} retired."));
        } else {
            let pin_tag = if known.pinned { " [pinned]" } else { "" };
            delta_line = Some(format!("Knowledge #{id} updated{pin_tag}: {known_text}"));
        }
    }
    if let Some((is_rule, old_id)) = superseded_old {
        let applying_keys: Vec<String> = state
            .applying(project)
            .map(|held| held.key.clone())
            .collect();
        for candidate_key in applying_keys {
            if let Some(candidate) = state.held.get_mut(&candidate_key) {
                let marked = if is_rule {
                    candidate
                        .rules
                        .iter_mut()
                        .find(|rule| rule.id == old_id)
                        .map(|rule| rule.superseded_by = Some(id))
                        .is_some()
                } else {
                    candidate
                        .knowledge
                        .iter_mut()
                        .find(|known| known.id == old_id)
                        .map(|known| known.superseded_by = Some(id))
                        .is_some()
                };
                if marked && candidate_key != key {
                    core.memory().save(&mut state, &candidate_key);
                    break;
                }
            }
        }
    }
    if update.retire {
        state.wanted.remove(&id);
    }
    if let Some(held) = state.held.get_mut(&key) {
        if let Some(delta) = &delta_line {
            if delta.starts_with("Rule #") {
                let action = if update.retire {
                    spec::SpecAction::Retired
                } else {
                    spec::SpecAction::Updated
                };
                let signer = if by_is_agent {
                    spec::SpecSigner::Agent
                } else if store == Store::Org {
                    spec::SpecSigner::OrgAdmin
                } else {
                    spec::SpecSigner::LocalPerson
                };
                spec::sign_rule(held, id, action, signer, delta);
            }
        }
        waiting::recheck(held);
    }
    core.memory().save(&mut state, &key);
    let change_scope = (store != Store::Personal).then(|| key.clone());
    drop(state);
    if let Some(delta) = delta_line {
        core.memory().record_change(change_scope, delta);
    }
    tell_clients(core, stale_moved);
    if let Some((line, agent)) = line {
        crate::server::chief::rule_changed(core, line, &agent);
    }
    if let Some(agent) = removed_from {
        removed::show(core, &agent);
    }
    if let Some(agent) = back {
        let rule = (core.memory().state.locked().held.get(&key))
            .and_then(|held| held.rules.iter().find(|rule| rule.id == id).cloned());
        if let Some(rule) = rule {
            let mut line = now_check::line(core, project, store, &rule, &agent, None, None);
            line.restored = true;
            crate::server::chief::rule_back(core, line, &agent);
        }
    }
    if let Some(words) = undone_already {
        crate::server::chief::rule_lines_back(core, project, |line| {
            line.rule == id && line.was.as_deref() == Some(words.as_str())
        });
    }
    Ok(())
}
