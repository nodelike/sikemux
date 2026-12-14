//! The org's own store: rules and knowledge every member's agents read in every project of the
//! org and in its Space homes, with no shared repo. Agents keep notes there themselves; binding
//! rules stay the owners' and admins'. While they approve rules first, a member's notes wait on
//! that member's list, and an owner's or admin's host takes each in or drops it by itself.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sikemux_calls::memory::NewMemory;
use sikemux_process::sync::Locked;
use sikemux_view::memory::{Knowledge, Learned, MemoryCheck, MemoryRule, Store};

use super::org::{self, Shared};
use super::waiting::{self, Waiting, Wrote};
use super::{holding, tell_clients, Held, State, MAX_ENTRIES};
use crate::server::parts::Parts;
use crate::server::vault::org as vault;
use crate::server::Core;
use crate::sessions::asked::{may_hold_pii, may_hold_secret};

const TRIES: usize = 3;
/// The most notes one member keeps waiting at once, well inside what the vault seals in one entry.
const MAX_WAITING: usize = 30;
/// How alike two notes' words are, as shared words over all words, to count as the same note.
const NEAR: f64 = 0.72;

const NO_ORG: &str = "This project is in no org whose vault this host can open, so it has no org memory; keep it in the project or the Space";

/// What adding to the org's own store came to, when it kept nothing new.
pub(super) enum Kept {
    /// It was added, or the store keeps it already, as this id.
    Id(u64),
    /// It was not added, saying why or where it went, for the agent.
    Said(String),
}

/// One member's notes waiting for the org's own store, by the hash of their words.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct List {
    #[serde(default)]
    items: BTreeMap<String, Waiting>,
}

/// The waiting notes an owner's or admin's host dropped, by member and words, with who dropped them.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Drops {
    #[serde(default)]
    items: BTreeMap<String, String>,
}

fn words(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let text = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn dropped_key(member: &str, words: &str) -> String {
    format!("{member}|{words}")
}

/// Why `text` may not go into an org's memory: secrets, personal details and Vault pointers never
/// leave this host for an org, nor what an agent writes after reading untrusted content.
pub(super) fn unfit(
    core: &Core,
    agent: Option<&str>,
    text: &str,
    sensitive: bool,
) -> Option<String> {
    if sensitive || may_hold_secret(text) {
        return Some(
            "Org memory never keeps secrets or credentials; keep them in the Vault".into(),
        );
    }
    if may_hold_pii(text) {
        return Some(
            "Org memory never keeps personal details such as emails or phone numbers".into(),
        );
    }
    if super::is_vault_card_text(text) {
        return Some("Org memory never keeps Vault pointers".into());
    }
    let untrusted = agent.is_some_and(|agent| core.space().taint().state(agent).read_untrusted);
    untrusted.then(|| {
        "This chat read untrusted content, so it can't write org memory; the person can add it from the Playbook".into()
    })
}

/// The entry in the org's own store under `key` in the same or nearly the same words as `text`,
/// and whether they are the same.
fn alike(held: &Held, text: &str) -> Option<(u64, bool)> {
    let bag = |text: &str| -> HashSet<String> {
        (text.split(|c: char| !c.is_alphanumeric()))
            .filter(|word| word.len() > 2)
            .map(str::to_lowercase)
            .collect()
    };
    let wanted = bag(text);
    let entries = (held.rules.iter())
        .filter(|rule| rule.superseded_by.is_none())
        .map(|rule| (rule.id, rule.text.as_str()))
        .chain(
            (held.knowledge.iter())
                .filter(|known| known.superseded_by.is_none())
                .map(|known| (known.id, known.text.as_str())),
        );
    let mut near = None;
    for (id, there) in entries {
        if words(there) == words(text) {
            return Some((id, true));
        }
        let had = bag(there);
        let all = wanted.union(&had).count();
        let both = wanted.intersection(&had).count();
        if near.is_none() && all > 0 && both as f64 / all as f64 >= NEAR {
            near = Some((id, false));
        }
    }
    near
}

/// An entry written by an agent and never pinned, which agents may change.
fn agent_note(held: &Held, id: u64) -> bool {
    (held.rules.iter().find(|rule| rule.id == id))
        .map(|rule| rule.learned.agent.is_some() && !rule.pinned)
        .or_else(|| {
            (held.knowledge.iter().find(|known| known.id == id))
                .map(|known| known.learned.agent.is_some() && !known.pinned)
        })
        .unwrap_or(true)
}

/// Readies `new` for the org's own store reaching `project`: where it goes, or what came of it
/// when it goes nowhere now. A member who is not an owner or admin keeps only an agent's note,
/// never pinned; what they would make binding stays the owners' and admins'.
pub(super) fn prepare(
    core: &Core,
    state: &mut State,
    project: &str,
    new: &mut NewMemory,
    learned: &mut Learned,
    text: &str,
) -> Result<Result<Shared, Kept>, String> {
    let shared = (state.wide_shared(project).first().copied())
        .cloned()
        .ok_or(NO_ORG)?;
    if !shared.active {
        return Err(format!(
            "{}'s plan has ended, so its memory can't change",
            shared.name
        ));
    }
    let manages = vault::manages_org(core, &shared.org);
    let (sensitive, pinned, supersedes) = match new {
        NewMemory::Rule {
            sensitive,
            pinned,
            supersedes,
            ..
        } => (*sensitive, pinned, *supersedes),
        NewMemory::Knowledge {
            sensitive,
            pinned,
            supersedes,
            check,
            ..
        } => {
            if matches!(check, Some(MemoryCheck::PathExists { .. })) {
                return Err("A path differs on every member's machine, so org memory can't test one; leave the check out".into());
            }
            (*sensitive, pinned, *supersedes)
        }
    };
    if !manages {
        *pinned = false;
        match learned.with.take() {
            Some(said) if learned.agent.is_none() => {
                learned.agent = Some(said.agent);
                learned.name = said.name;
            }
            Some(_) => {}
            None if learned.agent.is_none() => {
                return Err(format!(
                    "Only {}'s owners and admins add its binding rules; an agent can keep it as an org note",
                    shared.name
                ));
            }
            None => {}
        }
    }
    if let Some(why) = unfit(core, learned.agent.as_deref(), text, sensitive) {
        return Err(why);
    }
    let key = shared.key();
    let held = holding(state, &key, Store::Org)?;
    match alike(held, text) {
        Some((id, true)) => return Ok(Err(Kept::Id(id))),
        Some((id, false)) => {
            return Ok(Err(Kept::Said(format!(
                "{}'s memory nearly says that already, as #{id}: correct it with memory_update, or add it again with supersedes",
                shared.name
            ))))
        }
        None => {}
    }
    if let Some(old) = supersedes.filter(|old| held.holds(*old)) {
        if !manages && !agent_note(held, old) {
            return Err(format!(
                "#{old} is {}'s rule; only an owner or admin replaces it",
                shared.name
            ));
        }
    }
    if shared.writes {
        return Ok(Ok(shared));
    }
    let said = words(text);
    if held.queued.contains_key(&said) {
        return Ok(Err(Kept::Said(format!(
            "That waits for {}'s owners and admins already",
            shared.name
        ))));
    }
    if held.queued.len() >= MAX_WAITING {
        return Err(format!(
            "{MAX_WAITING} notes wait for {}'s owners and admins already; try again once they are taken in",
            shared.name
        ));
    }
    held.queued.insert(said, waiting_of(new, text, learned));
    core.memory().save(state, &key);
    core.memory().org_sync.notify_one();
    Ok(Err(Kept::Said(format!(
        "{}'s owners and admins approve its rules, so it waits on their list; their host takes it in by itself",
        shared.name
    ))))
}

fn waiting_of(new: &NewMemory, text: &str, learned: &Learned) -> Waiting {
    match new {
        NewMemory::Rule {
            sensitive, pinned, ..
        } => Waiting::Rule {
            rule: Box::new(org::unnamed(&MemoryRule {
                id: 0,
                text: text.to_owned(),
                sensitive: *sensitive,
                learned: learned.clone(),
                was: None,
                moved: None,
                pinned: *pinned,
                supersedes: None,
                superseded_by: None,
                sync_id: None,
                updated_at: None,
                anchored_paths: Vec::new(),
                anchored_sha: None,
                stale: None,
            })),
        },
        NewMemory::Knowledge {
            about,
            sensitive,
            check,
            pinned,
            ..
        } => Waiting::Knowledge {
            knowledge: Box::new(org::as_shared(&Knowledge {
                id: 0,
                text: text.to_owned(),
                about: about.clone(),
                sensitive: *sensitive,
                check: check.clone(),
                learned: learned.clone(),
                was: None,
                checked: None,
                stale: None,
                moved: None,
                pinned: *pinned,
                supersedes: None,
                superseded_by: None,
                sync_id: None,
                updated_at: None,
                anchored_paths: Vec::new(),
                anchored_sha: None,
            })),
        },
    }
}

/// Keeps `entry` from `member`'s list in the org's own store under `key` as an agent's note.
fn take_in(state: &mut State, key: &str, member: &str, entry: Waiting) -> Result<(), String> {
    let held = holding(state, key, Store::Org)?;
    if alike(held, entry.text()).is_some_and(|(_, same)| same) {
        return Ok(());
    }
    if held.active_len() >= MAX_ENTRIES {
        return Err(format!(
            "the org's memory already keeps {MAX_ENTRIES} entries"
        ));
    }
    let id = state.next_id(key);
    let held = state.held.get_mut(key).ok_or("the org's store went")?;
    match entry {
        Waiting::Rule { mut rule } => {
            rule.id = id;
            rule.pinned = false;
            held.rules.push(*rule);
        }
        Waiting::Knowledge { mut knowledge } => {
            knowledge.id = id;
            knowledge.pinned = false;
            held.knowledge.push(*knowledge);
        }
    }
    held.writers.insert(id, member.to_owned());
    if let Some(full) = org::too_big(held) {
        held.rules.retain(|rule| rule.id != id);
        held.knowledge.retain(|known| known.id != id);
        held.writers.remove(&id);
        return Err(full);
    }
    Ok(())
}

/// Keeps this member's waiting list in step with what waits here, and on an owner's or admin's
/// host takes in or drops what the other members have waiting.
pub(super) async fn sync(core: &Arc<Core>, shared: &Shared) {
    settle_mine(core, shared).await;
    if shared.writes && vault::manages_org(core, &shared.org) {
        triage(core, shared).await;
    }
}

/// Ends the waiting of each note here the org's store took in or an owner's or admin's host
/// dropped, takes the rest in directly once this member may write, and lists what still waits.
async fn settle_mine(core: &Arc<Core>, shared: &Shared) {
    let key = shared.key();
    let id = shared.waiting_id(&shared.member);
    for _ in 0..TRIES {
        let Some((at, mut list)) = waiting::read::<List>(core, shared, &id) else {
            return;
        };
        let Some((_, drops)) = waiting::read::<Drops>(core, shared, &shared.drops_id()) else {
            return;
        };
        let mut dropped = Vec::new();
        let want = {
            let memory = core.memory();
            let mut state = memory.state.locked();
            let Some(held) = state.held.get_mut(&key) else {
                return;
            };
            let before = held.queued.clone();
            let kept: HashSet<String> = (held.rules.iter().map(|rule| words(&rule.text)))
                .chain(held.knowledge.iter().map(|known| words(&known.text)))
                .collect();
            held.queued.retain(|said, entry| {
                let gone = drops.items.contains_key(&dropped_key(&shared.member, said));
                if gone {
                    dropped.push(entry.text().to_owned());
                }
                !gone && !kept.contains(said)
            });
            if shared.writes {
                for entry in std::mem::take(&mut held.queued).into_values() {
                    if let Err(why) = take_in(&mut state, &key, &shared.member, entry) {
                        eprintln!("sikemux core: a waiting org note was not kept: {why}");
                    }
                }
            }
            let held = state.held.get(&key).map(|held| held.queued.clone());
            if held.as_ref() != Some(&before) {
                memory.save(&mut state, &key);
            }
            held.unwrap_or_default()
        };
        for text in &dropped {
            waiting::not_kept(core, text, &format!("{} dropped it", shared.name));
        }
        if list.items == want {
            return;
        }
        list.items = want;
        match waiting::write(core, shared, shared.waiting_kind(), &id, &at, &list).await {
            Wrote::Stale => continue,
            Wrote::Done | Wrote::Refused(_) => return,
        }
    }
}

/// Takes each note the other members have waiting into the org's store, or drops it when it may
/// never go there, with no call to a person.
async fn triage(core: &Arc<Core>, shared: &Shared) {
    let key = shared.key();
    let mut lists = Vec::new();
    for member in shared
        .members
        .keys()
        .filter(|member| **member != shared.member)
    {
        let read = waiting::read::<List>(core, shared, &shared.waiting_id(member));
        if let Some((_, list)) = read.filter(|(_, list)| !list.items.is_empty()) {
            lists.push((member.clone(), list));
        }
    }
    for _ in 0..TRIES {
        let Some((at, mut drops)) = waiting::read::<Drops>(core, shared, &shared.drops_id()) else {
            return;
        };
        let before = drops.clone();
        let live: HashSet<String> = (lists.iter())
            .flat_map(|(member, list)| list.items.keys().map(|said| dropped_key(member, said)))
            .collect();
        drops.items.retain(|item, _| live.contains(item));
        let mut kept = false;
        {
            let memory = core.memory();
            let mut state = memory.state.locked();
            for (member, list) in &lists {
                for (said, entry) in &list.items {
                    let item = dropped_key(member, said);
                    if drops.items.contains_key(&item) {
                        continue;
                    }
                    let testing = matches!(entry, Waiting::Knowledge { knowledge }
                        if matches!(knowledge.check, Some(MemoryCheck::PathExists { .. })));
                    let unfit = unfit(core, None, entry.text(), entry.sensitive());
                    let taken = match unfit.is_some() || testing {
                        true => Err(String::new()),
                        false => take_in(&mut state, &key, member, entry.clone()),
                    };
                    match taken {
                        Ok(()) => kept = true,
                        Err(_) => {
                            drops.items.insert(item, shared.member.clone());
                        }
                    }
                }
            }
            if kept {
                memory.save(&mut state, &key);
            }
        }
        if kept {
            tell_clients(core, false);
        }
        if drops == before {
            return;
        }
        let id = shared.drops_id();
        match waiting::write(core, shared, shared.drops_kind(), &id, &at, &drops).await {
            Wrote::Stale => continue,
            Wrote::Done | Wrote::Refused(_) => return,
        }
    }
}
