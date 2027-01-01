//! Agent MCP tool handlers for memory_add, memory_update, and memory_list.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};
use sikemux_calls::memory::{MemoryUpdateParams, NewMemory};
use sikemux_process::sync::Locked;
use sikemux_view::memory::{Learned, MemoryCheck, Stale, Store};

use super::super::board;
use super::super::board::goal::{self, learned};
use super::super::chat_state::ChatParts;
use super::super::parts::Parts;
use super::super::Core;
use super::mutate::{add, amend, keep};
use super::person::run;
use super::{
    anchor, index, now_check, search_index, DEFAULT_DECISIONS_LIMIT, DEFAULT_KNOWLEDGE_LIMIT,
    DEFAULT_RULES_LIMIT, SPACE_PREFIX,
};
use crate::cli::protocol::HarnessRequest;

pub(super) fn params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|error| error.to_string())
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum ToolScope {
    #[default]
    Project,
    Space,
    Personal,
    /// The org's own store: an agent's note there binds no one, so the person's words go there
    /// as a note too, and only an owner or admin makes one a rule, from the Playbook.
    Org,
}

impl ToolScope {
    fn store(self) -> Store {
        match self {
            ToolScope::Project => Store::Project,
            ToolScope::Space => Store::Space,
            ToolScope::Personal => Store::Personal,
            ToolScope::Org => Store::Org,
        }
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum ToolAdd {
    Rule {
        text: String,
        #[serde(default)]
        goal: bool,
        #[serde(default)]
        sensitive: bool,
        #[serde(default)]
        scope: ToolScope,
        #[serde(default)]
        person: bool,
        #[serde(default)]
        pinned: bool,
        #[serde(default)]
        supersedes: Option<u64>,
    },
    Knowledge {
        text: String,
        #[serde(default)]
        about: Vec<String>,
        #[serde(default)]
        sensitive: bool,
        check: Option<MemoryCheck>,
        #[serde(default)]
        scope: ToolScope,
        #[serde(default)]
        person: bool,
        #[serde(default)]
        pinned: bool,
        #[serde(default)]
        supersedes: Option<u64>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ToolUpdate {
    id: u64,
    #[serde(default)]
    goal: bool,
    text: Option<String>,
    wrong: Option<String>,
    #[serde(default)]
    retire: bool,
    about: Option<Vec<String>>,
    check: Option<MemoryCheck>,
    #[serde(default)]
    drop_check: bool,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    supersedes: Option<u64>,
}

/// The goal card the agent's live card sits under.
fn goal_card(core: &Core, agent: &str) -> Result<u64, String> {
    board::goal_of(core, agent)
        .map(|goal| goal.card)
        .ok_or_else(|| {
            "You work on no card that is not done, so there is no goal for the rule".into()
        })
}

/// `memory_add`: a rule or knowledge for the agent's project, the org's own store or the person's
/// own store, or a rule for the goal its live card sits under. A rule or personal fact the person said in the message
/// that started the turn is kept as theirs, and the chat says so with one line with a scope flip
/// and Undo.
pub(crate) async fn tool_add(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "memory_add")?;
    let adding: ToolAdd = params(request.params.clone())?;
    let project = crate::server::caller::project_of(core, request);
    let core = core.clone();
    run(move || {
        let mut by = learned(&core, Some(&agent));
        let (new, is_rule, said, paths) = match adding {
            ToolAdd::Rule {
                text,
                person: true,
                goal: false,
                sensitive,
                scope,
                pinned,
                supersedes,
            } if !matches!(scope, ToolScope::Org) && said_by_person(&core, &agent, &text) => {
                let store = scope.store();
                super::mutate::check_agent_memory_write(&core, &agent, &project, store)?;
                by.with = (by.agent.take()).map(|agent| sikemux_view::memory::SaidTo {
                    agent,
                    name: by.name.take(),
                });
                let sensitive = sensitive || crate::sessions::asked::may_hold_pii(&text);
                let said = text.clone();
                let id = add(
                    &core,
                    &project,
                    NewMemory::Rule {
                        text,
                        goal: None,
                        sensitive,
                        store,
                        pinned,
                        supersedes,
                    },
                    by,
                )?;
                let note = format!("Kept as #{id}, as the person's rule.");
                let note = json!(with_check_asked(note, &said, &[]));
                let words = crate::text::one_line(&said);
                if say_kept(&core, &agent, &project, id, &words, store, sensitive, false) {
                    return Ok(json!({ "note": note }));
                }
                return Ok(json!({
                    "note": note,
                    KEPT_ELSEWHERE: {
                        "id": id,
                        "words": if sensitive { String::new() } else { words },
                        "store": store,
                        "sensitive": sensitive,
                        "knowledge": false,
                    }
                }));
            }
            ToolAdd::Knowledge {
                text,
                about,
                sensitive,
                check,
                scope,
                person: true,
                pinned,
                supersedes,
            } if !matches!(scope, ToolScope::Org) && said_by_person(&core, &agent, &text) => {
                let store = scope.store();
                super::mutate::check_agent_memory_write(&core, &agent, &project, store)?;
                by.with = (by.agent.take()).map(|agent| sikemux_view::memory::SaidTo {
                    agent,
                    name: by.name.take(),
                });
                let sensitive = sensitive || crate::sessions::asked::may_hold_pii(&text);
                let said = text.clone();
                let id = add(
                    &core,
                    &project,
                    NewMemory::Knowledge {
                        text,
                        about,
                        sensitive,
                        check,
                        store,
                        pinned,
                        supersedes,
                    },
                    by,
                )?;
                let note = format!("Kept as #{id}, as the person's fact.");
                let words = crate::text::one_line(&said);
                if say_kept(&core, &agent, &project, id, &words, store, sensitive, true) {
                    return Ok(json!({ "note": note }));
                }
                return Ok(json!({
                    "note": note,
                    KEPT_ELSEWHERE: {
                        "id": id,
                        "words": if sensitive { String::new() } else { words },
                        "store": store,
                        "sensitive": sensitive,
                        "knowledge": true,
                    }
                }));
            }
            ToolAdd::Rule {
                text,
                goal,
                sensitive,
                scope,
                pinned,
                supersedes,
                ..
            } => {
                let goal = goal.then(|| goal_card(&core, &agent)).transpose()?;
                let said = text.clone();
                let rule = NewMemory::Rule {
                    text,
                    goal,
                    sensitive,
                    store: scope.store(),
                    pinned,
                    supersedes,
                };
                (rule, true, said, Vec::new())
            }
            ToolAdd::Knowledge {
                text,
                about,
                sensitive,
                check,
                scope,
                pinned,
                supersedes,
                ..
            } => {
                let (said, paths) = (text.clone(), about.clone());
                let knowledge = NewMemory::Knowledge {
                    text,
                    about,
                    sensitive,
                    check,
                    store: scope.store(),
                    pinned,
                    supersedes,
                };
                (knowledge, false, said, paths)
            }
        };
        let note = keep(&core, &project, new, by)?;
        let note = if is_rule {
            with_check_asked(note, &said, &paths)
        } else {
            note
        };
        Ok(json!({ "note": note }))
    })
    .await
}

/// `note` with, when the memory is about code, a request for the check that
/// would hold it: a note only an agent reads stops no one from breaking it.
fn with_check_asked(note: String, text: &str, about: &[String]) -> String {
    if !about_code(text, about) {
        return note;
    }
    let asked = "This is about code, so a check should hold it too, not only this note: add a lint (such as a Clippy deny or a disallowed method) or a `landChecks` entry in sikemux.json, which the land queue runs on every land touching its paths, and land it. If no check can catch it, say why in your answer.";
    match note.is_empty() {
        true => asked.to_owned(),
        false => format!("{note} {asked}"),
    }
}

/// Whether a memory names source files or code by its words.
pub(super) fn about_code(text: &str, about: &[String]) -> bool {
    const SOURCES: [&str; 9] = [
        ".rs", ".ts", ".tsx", ".js", ".swift", ".kt", ".py", ".go", ".toml",
    ];
    const SYMBOLS: [&str; 2] = ["::", "()"];
    const WORDS: [&str; 12] = [
        "crate",
        "crates",
        "function",
        "functions",
        "method",
        "methods",
        "clippy",
        "compile",
        "compiler",
        "struct",
        "structs",
        "fn",
    ];
    let names_source = |token: &str| {
        let trimmed = token.trim_matches(|c: char| {
            !c.is_alphanumeric() && !matches!(c, '/' | '.' | '_' | '-' | ':')
        });
        let path = trimmed
            .split(':')
            .next()
            .unwrap_or(trimmed)
            .trim_end_matches('.');
        SOURCES.iter().any(|ext| path.ends_with(ext))
    };
    let lower = text.to_lowercase();
    about.iter().any(|path| names_source(&path.to_lowercase()))
        || lower
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']'))
            .any(names_source)
        || SYMBOLS.iter().any(|sym| lower.contains(sym))
        || lower
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| WORDS.contains(&word))
}

/// Filler words excluded when matching terse person corrections against distilled rules.
const PROVENANCE_STOP_WORDS: [&str; 34] = [
    "the", "and", "for", "not", "but", "with", "that", "this", "from", "have", "been", "were",
    "they", "them", "their", "your", "you", "are", "was", "will", "can", "all", "just", "now",
    "use", "only", "also", "bruv", "please", "yes", "should", "via", "say", "what",
];

fn content_words(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| word.chars().count() >= 3 && !PROVENANCE_STOP_WORDS.contains(&word.as_str()))
        .collect()
}

fn long_words(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 4)
        .map(str::to_lowercase)
        .collect()
}

/// Whether what the person said in this turn supports keeping `rule` as the person's own rule.
/// Accepts both verbatim phrasing (at least half the rule's 4+ char words appeared in the person's
/// turn) and terse corrections (<= 6 content words, e.g. "Bruv neon bruv, not fable" distilled
/// into a clear policy sentence, where at least half of the person's content words appear in the
/// rule). Rejects long turns where the agent appends unasked examples or unrelated words.
pub(super) fn words_match_person_turn(said: &[String], rule: &str) -> bool {
    if said.is_empty() {
        return false;
    }
    let joined = said.join("\n");
    if super::agent_id_tokens(rule)
        .into_iter()
        .any(|token| !super::contains_id_token(&joined, token))
    {
        return false;
    }
    let (said_long, rule_long) = (long_words(&joined), long_words(rule));
    let held_long = rule_long
        .iter()
        .filter(|word| said_long.contains(*word))
        .count();
    if !rule_long.is_empty() && held_long * 2 >= rule_long.len() {
        return true;
    }
    let (said_short, rule_short) = (content_words(&joined), content_words(rule));
    if said_short.is_empty() || rule_short.is_empty() || said_short.len() > 6 {
        return false;
    }
    let held_short = rule_short
        .iter()
        .filter(|word| said_short.contains(*word))
        .count();
    held_short >= 1 && held_short * 2 >= said_short.len()
}

/// Whether what the person said in this turn, as the chat's record has it, grounds `rule`, so an
/// agent's own idea or a message from another agent/trigger stays an agent note while terse
/// corrections from the person remain first-class rules (with chat Undo).
pub(super) fn said_by_person(core: &Core, agent: &str, rule: &str) -> bool {
    let said = person_said(core, agent);
    words_match_person_turn(&said, rule)
}

/// What the person said in `agent`'s turn now, read from its chat, or from the linked host it
/// runs on while this host does its write.
pub(crate) fn person_said(core: &Core, agent: &str) -> Vec<String> {
    match core.chats().get(agent) {
        Some(chat) => chat.feed.person_said(),
        None => (core.memory().said_elsewhere.locked().get(agent).cloned()).unwrap_or_default(),
    }
}

/// Holds what the person said in `agent`'s turn on a linked host while this host does its write.
pub(crate) struct SaidElsewhere<'a> {
    core: &'a Core,
    agent: String,
}

pub(crate) fn said_elsewhere<'a>(
    core: &'a Core,
    agent: &str,
    said: Vec<String>,
) -> SaidElsewhere<'a> {
    (core.memory().said_elsewhere.locked()).insert(agent.to_owned(), said);
    SaidElsewhere {
        core,
        agent: agent.to_owned(),
    }
}

impl Drop for SaidElsewhere<'_> {
    fn drop(&mut self) {
        (self.core.memory().said_elsewhere.locked()).remove(&self.agent);
    }
}

/// Says in `agent`'s chat on this host that the rule or fact its home kept from the person's words
/// is kept, when the home's `answer` names one.
pub(crate) fn kept_at_home(core: &Core, agent: &str, project: &str, answer: &mut Value) {
    let Some(kept) = (answer.as_object_mut()).and_then(|answer| answer.remove(KEPT_ELSEWHERE))
    else {
        return;
    };
    if let (Some(id), Some(words)) = (
        kept.get("id").and_then(Value::as_u64),
        kept.get("words").and_then(Value::as_str),
    ) {
        let store = kept
            .get("store")
            .cloned()
            .and_then(|v| serde_json::from_value::<Store>(v).ok())
            .unwrap_or(Store::Project);
        let sensitive = kept
            .get("sensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let knowledge = kept
            .get("knowledge")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        say_kept(core, agent, project, id, words, store, sensitive, knowledge);
    }
}

const KEPT_ELSEWHERE: &str = "keptForChat";

/// The line in the agent's chat that says entry `id` was kept from the person's words; answers
/// whether the chat is on this host. Sensitive entries omit raw words from the notice payload so
/// PII never appears in chat history or UI chips.
#[allow(clippy::too_many_arguments)]
pub(crate) fn say_kept(
    core: &Core,
    agent: &str,
    project: &str,
    id: u64,
    words: &str,
    store: Store,
    sensitive: bool,
    knowledge: bool,
) -> bool {
    let Some(chat) = core.chats().get(agent) else {
        return false;
    };
    let Some(start) = chat.feed.start() else {
        return true;
    };
    let (org, waiting) = if matches!(store, Store::Personal | Store::Space) {
        (None, false)
    } else {
        kept_for_org(core, project, id)
    };
    let rule = sikemux_view::chat::KeptRule {
        id,
        project: project.to_owned(),
        words: if sensitive {
            String::new()
        } else {
            crate::text::one_line(words)
        },
        undone: false,
        org,
        waiting,
        store,
        sensitive,
        knowledge,
    };
    chat.emit(
        sikemux_fold::ChatEventKind::SessionUpdate,
        json!({
            "sessionId": start.session_id,
            "update": sikemux_fold::update::rule_notice(rule),
        }),
    );
    true
}

/// The org whose store rule `id` of `project` went to, and whether it waits there for an
/// owner or admin; none when it stayed on this host.
pub(crate) fn kept_for_org(core: &Core, project: &str, id: u64) -> (Option<String>, bool) {
    let state = core.memory().state.locked();
    let entries = state.org_shared(project);
    let waiting = (state.own(project)).is_some_and(|held| held.waiting.contains(&id));
    let org = entries
        .iter()
        .find(|shared| {
            waiting || (state.held.get(&shared.key())).is_some_and(|held| held.holds(id))
        })
        .map(|shared| shared.name.clone());
    (org, waiting)
}

/// `memory_update`: corrects, disputes or retires an entry, or changes what
/// knowledge is about and how it is tested.
pub(crate) async fn tool_update(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "memory_update")?;
    let given: ToolUpdate = params(request.params.clone())?;
    let project = crate::server::caller::project_of(core, request);
    let id = given.id;
    let said_again = (given.wrong.as_deref().map(str::trim_start))
        .and_then(|said| said.get(..10))
        .is_some_and(|label| label.eq_ignore_ascii_case("said again"));
    let core = core.clone();
    run(move || {
        renumbered_once(&core, &agent, &project, id)?;
        let is_rule = given.goal || {
            let state = core.memory().state.locked();
            let found = state
                .applying(&project)
                .any(|held| held.rules.iter().any(|rule| rule.id == id));
            found
        };
        let corrected = is_rule
            .then_some(given.text.as_deref())
            .flatten()
            .map(|text| {
                with_check_asked(
                    String::new(),
                    text,
                    given.about.as_deref().unwrap_or_default(),
                )
            })
            .filter(|asked| !asked.is_empty());
        let update = MemoryUpdateParams {
            goal: given.goal.then(|| goal_card(&core, &agent)).transpose()?,
            store: None,
            not_now: false,
            kept: false,
            words: None,
            project: project.clone(),
            id: given.id,
            text: given.text,
            wrong: given.wrong,
            retire: given.retire,
            about: given.about,
            check: given.check,
            drop_check: given.drop_check,
            pinned: given.pinned,
            sensitive: None,
            supersedes: given.supersedes,
            target_child: None,
        };
        amend(&core, &project, update, learned(&core, Some(&agent)))?;
        Ok(match (said_again, corrected) {
            (true, _) => json!({ "id": id, "note": format!("Counted #{id} as said again; the rule is unchanged") }),
            (false, Some(asked)) => json!({ "id": id, "note": asked }),
            (false, None) => json!({ "id": id }),
        })
    })
    .await
}

/// Refuses, the first time this agent names it, a number that once named an entry since renumbered
/// and now names another one, since the agent may mean either.
fn renumbered_once(core: &Core, agent: &str, project: &str, id: u64) -> Result<(), String> {
    let state = core.memory().state.locked();
    let moved = (state.applying(project)).find_map(|held| held.renumbered.get(&id).copied());
    let holder = state.applying(project).find(|held| held.holds(id));
    let (Some(now), Some(holder)) = (moved, holder) else {
        return Ok(());
    };
    if !(core.memory().told_renumbered.locked()).insert((agent.to_owned(), id)) {
        return Ok(());
    }
    let words = holder.words(id).unwrap_or_default();
    let from = match holder.store {
        Store::Org => state.org_shared_for_key(project, &holder.key).map_or_else(
            || "the org's rules".to_owned(),
            |shared| shared.name.clone(),
        ),
        Store::Space => state
            .space_name_of(project)
            .map_or_else(|| "this space".to_owned(), |name| format!("{name} space")),
        Store::Project => "this project".to_owned(),
        Store::Personal => "your own rules".to_owned(),
    };
    let was = match state.applying(project).find_map(|held| held.words(now)) {
        Some(was) => format!("#{id} was \"{was}\", which is now #{now}."),
        None => format!("#{id} was renumbered to #{now}, which is no longer kept."),
    };
    Err(format!(
        "{was} #{id} is now \"{words}\" from {from}. Send it again with the number you mean."
    ))
}

fn said_by(learned: &Learned) -> String {
    learned
        .name
        .as_deref()
        .map(crate::server::names::at_name)
        .unwrap_or_else(|| "the person".to_owned())
}

pub(super) fn matches_query(query: Option<&str>, fields: &[&str]) -> bool {
    let Some(query) = query else {
        return true;
    };
    fields
        .iter()
        .any(|field| field.to_ascii_lowercase().contains(query))
}

pub(super) fn trim_with_limit<T>(
    items: &mut Vec<T>,
    limit: Option<usize>,
    keep_newest: bool,
) -> Option<usize> {
    let limit = limit?;
    let total = items.len();
    if total <= limit {
        return None;
    }
    if keep_newest {
        let drop = total - limit;
        items.drain(..drop);
    } else {
        items.truncate(limit);
    }
    Some(total)
}

const MAX_LIST_PREVIEW_CHARS: usize = 500;

fn preview_field(text: &str, full: bool) -> (String, bool) {
    if full || text.chars().count() <= MAX_LIST_PREVIEW_CHARS {
        (text.to_owned(), false)
    } else {
        (crate::text::clipped(text, MAX_LIST_PREVIEW_CHARS), true)
    }
}

/// `memory_list`: rules, knowledge, decisions and goal rules kept for the agent's project,
/// ranked with SQLite FTS5/BM25 when `query` is given, and bounded by default so large projects
/// never truncate the output. Multi-item responses clip long fields to ~500 chars; pass `id` to
/// fetch the full unclipped entry.
pub(crate) async fn tool_list(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "memory_list")?;
    let project = crate::server::caller::project_of(core, request);
    let target_id = request.params.get("id").and_then(Value::as_u64);
    let full_body = target_id.is_some();
    let kind = request
        .params
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("all");
    if !matches!(kind, "all" | "rules" | "knowledge" | "decisions" | "goal") {
        return Err(format!(
            "kind must be one of rules, knowledge, decisions, goal, all (got {kind})"
        ));
    }
    let scope = request
        .params
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("all");
    if !matches!(scope, "all" | "project" | "space" | "personal" | "org") {
        return Err(format!(
            "scope must be one of all, project, space, personal, org (got {scope})"
        ));
    }
    let external_chat = core.space().taint().external_chat(&agent);
    let a2a_project_only = if let Some(ext_taint) = external_chat.as_ref() {
        if !crate::server::peer_a2a::is_verified_same_org_a2a_consult(core, ext_taint)
            || !crate::server::space::taint::is_folder_within(&project, &ext_taint.bound_folder)
        {
            return Err(
                "Blocked by external A2A ChatTaint sandbox: `memory.list` is hard-blocked outside verified same-org bound-project consults."
                    .into(),
            );
        }
        if !matches!(scope, "all" | "project") {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: `memory.list` scope `{scope}` is hard-blocked during external peer turns; only bound-project memory is permitted."
            ));
        }
        true
    } else {
        false
    };
    let effective_scope = if a2a_project_only { "project" } else { scope };
    let pinned_only = request
        .params
        .get("pinned")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let include_superseded = request
        .params
        .get("includeSuperseded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let about_filter = request
        .params
        .get("about")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_ascii_lowercase);
    let query = request
        .params
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_owned);
    let query_lower = query.as_deref().map(str::to_ascii_lowercase);
    let query_ref = query_lower.as_deref();
    let explicit_limit = request
        .params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 200));

    let fts_ranks: HashMap<(index::EntryKind, u64), usize> = match query.as_deref() {
        Some(raw) => search_index(core, &project, None, raw, 250)
            .into_iter()
            .enumerate()
            .map(|(rank, hit)| ((hit.kind, hit.id), rank))
            .collect(),
        None => HashMap::new(),
    };
    let matches_scope = |store: Store| match effective_scope {
        "project" => store == Store::Project,
        "space" => store == Store::Space,
        "personal" => store == Store::Personal,
        "org" => store == Store::Org,
        _ => true,
    };

    let want_rules = matches!(kind, "all" | "rules");
    let want_knowledge = matches!(kind, "all" | "knowledge");
    let want_decisions = matches!(kind, "all" | "decisions");
    let want_goal = matches!(kind, "all" | "goal") && matches!(effective_scope, "all" | "project");

    let mut listed = serde_json::Map::new();
    let mut totals = serde_json::Map::new();
    let mut any_clipped = false;

    if want_rules || want_knowledge {
        enum ListTaint {
            None,
            PersonalSensitive,
            Org(String),
            Space {
                space_id: String,
                org_id: Option<String>,
            },
        }
        let apply_taint = |taint: ListTaint| match taint {
            ListTaint::None => {}
            ListTaint::PersonalSensitive => {
                core.space()
                    .taint()
                    .mark_private(&agent, "memory:personal/sensitive");
            }
            ListTaint::Org(org) => {
                core.space().taint().mark_org(&agent, &org);
            }
            ListTaint::Space { space_id, org_id } => {
                core.space()
                    .taint()
                    .mark_space(&agent, &space_id, org_id.as_deref());
            }
        };
        type RankedEntry = (usize, bool, u64, Value, ListTaint);
        let workspace_in_org = crate::server::shares::boundary_org_id(core, &project).is_some();
        let state = core.memory().state.locked();
        let in_org_context = workspace_in_org
            || state
                .space_id_of(&project)
                .and_then(|sid| state.space_orgs.get(sid))
                .is_some_and(Option::is_some)
            || !state.org_shared(&project).is_empty();
        let hide_personal_sensitive = scope != "personal" && in_org_context;
        let (mut rules, mut knowledge): (Vec<RankedEntry>, Vec<RankedEntry>) =
            (Vec::new(), Vec::new());
        let mut set_aside_raw: Vec<(now_check::SetAside, ListTaint)> = Vec::new();
        for held in state.applying(&project) {
            if !matches_scope(held.store) {
                continue;
            }
            let summary_egress_policy = if core.space().summary_egress().has_any_summary_only()
                || core.space().summary_egress().fail_closed_reason().is_some()
            {
                let mut check_scopes = vec![held.key.clone()];
                if held.store == Store::Org {
                    if let Some(shared) = state.org_shared_for_key(&project, &held.key) {
                        let canonical = crate::server::space::taint::canonical_org_key(&shared.org);
                        check_scopes.push(format!("org:{canonical}"));
                    }
                }
                if core.space().summary_egress().fail_closed_reason().is_some() {
                    Some(
                        crate::server::space::summary_egress::ScopeEgressPolicy::summary_only_default(
                            held.key.clone(),
                        ),
                    )
                } else {
                    core.space()
                        .summary_egress()
                        .effective_for_scopes(&check_scopes)
                }
            } else {
                None
            };
            if summary_egress_policy.is_some() {
                core.space().taint().mark_summary_only(&agent, &held.key);
            }
            let scope_name = match held.store {
                Store::Project => "project",
                Store::Space => "space",
                Store::Personal => "personal",
                Store::Org => "org",
            };
            let org_id_for_store = (held.store == Store::Org)
                .then(|| {
                    state
                        .org_shared_for_key(&project, &held.key)
                        .map(|shared| shared.org.clone())
                })
                .flatten();
            let space_for_store = (held.store == Store::Space)
                .then(|| {
                    held.key.strip_prefix(SPACE_PREFIX).map(|space_id| {
                        let org_id = state.space_orgs.get(space_id).and_then(|o| o.clone());
                        (space_id.to_owned(), org_id)
                    })
                })
                .flatten();
            let entry_taint = |sensitive: bool| match held.store {
                Store::Personal if sensitive => ListTaint::PersonalSensitive,
                Store::Org => org_id_for_store
                    .clone()
                    .map_or(ListTaint::None, ListTaint::Org),
                Store::Space => {
                    space_for_store
                        .clone()
                        .map_or(ListTaint::None, |(space_id, org_id)| ListTaint::Space {
                            space_id,
                            org_id,
                        })
                }
                _ => ListTaint::None,
            };
            if want_rules {
                for rule in &held.rules {
                    if let Some(wanted_id) = target_id {
                        if rule.id != wanted_id {
                            continue;
                        }
                    }
                    if a2a_project_only && rule.sensitive {
                        continue;
                    }
                    if held.store == Store::Personal && hide_personal_sensitive && rule.sensitive {
                        continue;
                    }
                    if !include_superseded && target_id.is_none() && rule.superseded_by.is_some() {
                        continue;
                    }
                    if pinned_only && !rule.pinned {
                        continue;
                    }
                    let fts_rank = fts_ranks.get(&(index::EntryKind::Rule, rule.id)).copied();
                    if query_ref.is_some()
                        && fts_rank.is_none()
                        && !matches_query(query_ref, &[&rule.text])
                    {
                        continue;
                    }
                    let gated_text = gate_memory_list_text(
                        core,
                        &agent,
                        &held.key,
                        summary_egress_policy.as_ref(),
                        &rule.text,
                    );
                    let (shown_text, text_clipped) = preview_field(&gated_text, full_body);
                    any_clipped |= text_clipped;
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), json!(rule.id));
                    entry.insert("text".into(), json!(shown_text));
                    if text_clipped {
                        entry.insert("clipped".into(), json!(true));
                    }
                    entry.insert("scope".into(), json!(scope_name));
                    entry.insert("from".into(), json!(said_by(&rule.learned)));
                    if let Some(from_id) = &rule.learned.agent {
                        entry.insert("fromId".into(), json!(from_id));
                    }
                    entry.insert("at".into(), json!(rule.learned.at));
                    if rule.sensitive {
                        entry.insert("sensitive".into(), json!(true));
                    }
                    if rule.pinned {
                        entry.insert("pinned".into(), json!(true));
                    }
                    if let Some(old) = rule.supersedes {
                        entry.insert("supersedes".into(), json!(old));
                    }
                    if let Some(by) = rule.superseded_by {
                        entry.insert("supersededBy".into(), json!(by));
                    }
                    rules.push((
                        fts_rank.unwrap_or(usize::MAX),
                        rule.pinned,
                        rule.learned.at,
                        Value::Object(entry),
                        entry_taint(rule.sensitive),
                    ));
                }
                for apart in &held.set_aside {
                    if let Some(wanted_id) = target_id {
                        if apart.rule.id != wanted_id {
                            continue;
                        }
                    }
                    if a2a_project_only && apart.rule.sensitive {
                        continue;
                    }
                    if held.store == Store::Personal
                        && hide_personal_sensitive
                        && apart.rule.sensitive
                    {
                        continue;
                    }
                    if !matches_query(query_ref, &[&apart.rule.text]) {
                        continue;
                    }
                    let mut gated_apart = apart.clone();
                    gated_apart.rule.text = gate_memory_list_text(
                        core,
                        &agent,
                        &held.key,
                        summary_egress_policy.as_ref(),
                        &apart.rule.text,
                    );
                    set_aside_raw.push((gated_apart, entry_taint(apart.rule.sensitive)));
                }
            }
            if want_knowledge {
                for known in &held.knowledge {
                    if let Some(wanted_id) = target_id {
                        if known.id != wanted_id {
                            continue;
                        }
                    }
                    if a2a_project_only && known.sensitive {
                        continue;
                    }
                    if held.store == Store::Personal && hide_personal_sensitive && known.sensitive {
                        continue;
                    }
                    if !include_superseded && target_id.is_none() && known.superseded_by.is_some() {
                        continue;
                    }
                    if pinned_only && !known.pinned {
                        continue;
                    }
                    if let Some(about_q) = about_filter.as_deref() {
                        let matched = known.about.iter().any(|tag| {
                            let tag = tag.to_ascii_lowercase();
                            tag.contains(about_q) || about_q.contains(&tag)
                        });
                        if !matched {
                            continue;
                        }
                    }
                    let fts_rank = fts_ranks
                        .get(&(index::EntryKind::Knowledge, known.id))
                        .copied();
                    let about_matched = query_ref.is_some_and(|q| {
                        known
                            .about
                            .iter()
                            .any(|tag| tag.to_ascii_lowercase().contains(q))
                    });
                    if query_ref.is_some()
                        && fts_rank.is_none()
                        && !about_matched
                        && !matches_query(query_ref, &[&known.text])
                    {
                        continue;
                    }
                    let stale = known.stale.as_ref().map(|stale| match stale {
                        Stale::Failed { why, .. } => why.clone(),
                        Stale::Disputed { why, by } => format!("{} said: {why}", said_by(by)),
                        Stale::CodeChanged { .. } => anchor::stale_reason(stale),
                    });
                    let gated_text = gate_memory_list_text(
                        core,
                        &agent,
                        &held.key,
                        summary_egress_policy.as_ref(),
                        &known.text,
                    );
                    let (shown_text, text_clipped) = preview_field(&gated_text, full_body);
                    any_clipped |= text_clipped;
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), json!(known.id));
                    entry.insert("text".into(), json!(shown_text));
                    if text_clipped {
                        entry.insert("clipped".into(), json!(true));
                    }
                    entry.insert("scope".into(), json!(scope_name));
                    if !known.about.is_empty() {
                        entry.insert("about".into(), json!(known.about));
                    }
                    entry.insert("from".into(), json!(said_by(&known.learned)));
                    if let Some(from_id) = &known.learned.agent {
                        entry.insert("fromId".into(), json!(from_id));
                    }
                    entry.insert("at".into(), json!(known.learned.at));
                    if let Some(check) = &known.check {
                        entry.insert("check".into(), json!(check));
                    }
                    if known.sensitive {
                        entry.insert("sensitive".into(), json!(true));
                    }
                    if let Some(stale) = stale {
                        entry.insert("stale".into(), json!(stale));
                    }
                    if known.pinned {
                        entry.insert("pinned".into(), json!(true));
                    }
                    if let Some(old) = known.supersedes {
                        entry.insert("supersedes".into(), json!(old));
                    }
                    if let Some(by) = known.superseded_by {
                        entry.insert("supersededBy".into(), json!(by));
                    }
                    knowledge.push((
                        fts_rank.unwrap_or(usize::MAX),
                        known.pinned,
                        known.learned.at,
                        Value::Object(entry),
                        entry_taint(known.sensitive),
                    ));
                }
            }
        }
        drop(state);

        if want_rules {
            if query_ref.is_some() {
                sikemux_base::sort::by(&mut rules, |a, b| {
                    a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2))
                });
            } else {
                sikemux_base::sort::by_key(&mut rules, |a| std::cmp::Reverse(a.1));
            }
            let rules_limit = explicit_limit.unwrap_or(DEFAULT_RULES_LIMIT);
            if let Some(total) = trim_with_limit(&mut rules, Some(rules_limit), false) {
                totals.insert("rules".into(), json!(total));
            }
            let mut returned_rules = Vec::with_capacity(rules.len());
            for (_, _, _, v, taint) in rules {
                apply_taint(taint);
                returned_rules.push(v);
            }
            listed.insert("rules".into(), Value::Array(returned_rules));
            let set_aside: Vec<Value> = set_aside_raw
                .into_iter()
                .map(|(apart, taint)| {
                    apply_taint(taint);
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), json!(apart.rule.id));
                    entry.insert("text".into(), json!(apart.rule.text));
                    if apart.rule.sensitive {
                        entry.insert("sensitive".into(), json!(true));
                    }
                    entry.insert(
                        "setAsideBy".into(),
                        json!(crate::server::names::at_name_now(core, &apart.by)),
                    );
                    entry.insert("at".into(), json!(apart.at));
                    entry.insert("why".into(), json!(now_check::why(&apart)));
                    Value::Object(entry)
                })
                .collect();
            if !set_aside.is_empty() {
                listed.insert("setAside".into(), Value::Array(set_aside));
                listed.insert("setAsideNote".into(), json!(BRING_BACK));
            }
        }
        if want_knowledge {
            if query_ref.is_some() {
                sikemux_base::sort::by(&mut knowledge, |a, b| {
                    a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2))
                });
            } else {
                sikemux_base::sort::by(&mut knowledge, |a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));
            }
            let knowledge_limit = explicit_limit.unwrap_or(DEFAULT_KNOWLEDGE_LIMIT);
            if let Some(total) = trim_with_limit(&mut knowledge, Some(knowledge_limit), false) {
                totals.insert("knowledge".into(), json!(total));
            }
            let mut returned_knowledge = Vec::with_capacity(knowledge.len());
            for (_, _, _, v, taint) in knowledge {
                apply_taint(taint);
                returned_knowledge.push(v);
            }
            listed.insert("knowledge".into(), Value::Array(returned_knowledge));
        }
    }

    if want_decisions {
        let mut seen_ids = std::collections::HashSet::new();
        let mut scoped_decisions: Vec<(Store, sikemux_view::slice::Decision)> = if a2a_project_only
        {
            super::spec::own_standing_decisions(core, &project)
                .into_iter()
                .filter(|d| {
                    crate::server::space::taint::detect_secret_category(&d.text).is_none()
                        && d.why.as_deref().is_none_or(|why| {
                            crate::server::space::taint::detect_secret_category(why).is_none()
                        })
                })
                .inspect(|d| {
                    seen_ids.insert(d.id);
                })
                .map(|d| (Store::Project, d))
                .collect()
        } else {
            super::spec::standing_decisions_with_scope(core, &project)
                .into_iter()
                .filter(|(store, _)| matches_scope(*store))
                .inspect(|(_, d)| {
                    seen_ids.insert(d.id);
                })
                .collect()
        };
        if matches_scope(Store::Project) {
            for decision in goal::standing(core, &project) {
                if a2a_project_only
                    && (crate::server::space::taint::detect_secret_category(&decision.text)
                        .is_some()
                        || decision.why.as_deref().is_some_and(|why| {
                            crate::server::space::taint::detect_secret_category(why).is_some()
                        }))
                {
                    continue;
                }
                if seen_ids.insert(decision.id) {
                    scoped_decisions.push((Store::Project, decision));
                }
            }
        }
        let mut decisions: Vec<(usize, bool, u64, Value)> = scoped_decisions
            .into_iter()
            .filter(|(_, decision)| target_id.is_none_or(|wanted_id| decision.id == wanted_id))
            .filter(|(_, decision)| !pinned_only || decision.pinned)
            .filter_map(|(store, decision)| {
                let fts_rank = fts_ranks
                    .get(&(index::EntryKind::Decision, decision.id))
                    .copied();
                let mut fields: Vec<&str> = vec![&decision.text];
                if let Some(why) = &decision.why {
                    fields.push(why);
                }
                if let Some(asked) = &decision.asked {
                    fields.push(asked);
                }
                if query_ref.is_some() && fts_rank.is_none() && !matches_query(query_ref, &fields) {
                    return None;
                }
                let scope_name = match store {
                    Store::Project => "project",
                    Store::Space => "space",
                    Store::Personal => "personal",
                    Store::Org => "org",
                };
                let decision_policy = summary_egress_policy_for_store(core, &project, store);
                let gated_text = gate_memory_list_text(
                    core,
                    &agent,
                    &project,
                    decision_policy.as_ref(),
                    &decision.text,
                );
                let (shown_text, text_clipped) = preview_field(&gated_text, full_body);
                let mut entry_clipped = text_clipped;
                let mut entry = serde_json::Map::new();
                entry.insert("id".into(), json!(decision.id));
                entry.insert("scope".into(), json!(scope_name));
                if let Some(goal) = decision.goal {
                    entry.insert("goal".into(), json!(goal));
                }
                entry.insert("text".into(), json!(shown_text));
                if let Some(why) = decision.why {
                    let gated_why = gate_memory_list_text(
                        core,
                        &agent,
                        &project,
                        decision_policy.as_ref(),
                        &why,
                    );
                    let (shown_why, why_clipped) = preview_field(&gated_why, full_body);
                    entry_clipped |= why_clipped;
                    entry.insert("why".into(), json!(shown_why));
                }
                if entry_clipped {
                    any_clipped = true;
                    entry.insert("clipped".into(), json!(true));
                }
                if let Some(asked) = decision.asked {
                    entry.insert("asked".into(), json!(asked));
                }
                entry.insert("from".into(), json!(said_by(&decision.learned)));
                if let Some(from_id) = decision.learned.agent {
                    entry.insert("fromId".into(), json!(from_id));
                }
                entry.insert("at".into(), json!(decision.learned.at));
                if let Some(was) = decision.was {
                    entry.insert("was".into(), json!(was));
                }
                if let Some(holder) = decision.holder {
                    entry.insert("holder".into(), json!(holder));
                }
                if decision.pinned {
                    entry.insert("pinned".into(), json!(true));
                }
                if let Some(old) = decision.supersedes {
                    entry.insert("supersedes".into(), json!(old));
                }
                Some((
                    fts_rank.unwrap_or(usize::MAX),
                    decision.pinned,
                    decision.learned.at,
                    Value::Object(entry),
                ))
            })
            .collect();
        if query_ref.is_some() {
            sikemux_base::sort::by(&mut decisions, |a, b| {
                a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2))
            });
        } else {
            sikemux_base::sort::by(&mut decisions, |a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));
        }
        let mut decisions: Vec<Value> = decisions.into_iter().map(|(_, _, _, v)| v).collect();
        let decisions_limit = explicit_limit.unwrap_or(DEFAULT_DECISIONS_LIMIT);
        if let Some(total) = trim_with_limit(&mut decisions, Some(decisions_limit), false) {
            totals.insert("decisions".into(), json!(total));
        }
        listed.insert("decisions".into(), Value::Array(decisions));
    }

    if want_goal {
        if let Some(goal) = board::goal_of(core, &agent).filter(|goal| {
            external_chat.as_ref().is_none_or(|ext_taint| {
                crate::server::space::taint::is_folder_within(
                    &goal.project,
                    &ext_taint.bound_folder,
                )
            })
        }) {
            let goal_policy = summary_egress_policy_for_store(core, &project, Store::Project);
            let mut rules: Vec<Value> = goal::rules(core, &goal)
                .into_iter()
                .filter(|rule| {
                    !a2a_project_only
                        || crate::server::space::taint::detect_secret_category(&rule.text).is_none()
                })
                .filter(|rule| target_id.is_none_or(|wanted_id| rule.id == wanted_id))
                .filter(|rule| matches_query(query_ref, &[&rule.text]))
                .map(|rule| {
                    let gated_text = gate_memory_list_text(
                        core,
                        &agent,
                        &project,
                        goal_policy.as_ref(),
                        &rule.text,
                    );
                    let (shown_text, text_clipped) = preview_field(&gated_text, full_body);
                    any_clipped |= text_clipped;
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), json!(rule.id));
                    entry.insert("text".into(), json!(shown_text));
                    if text_clipped {
                        entry.insert("clipped".into(), json!(true));
                    }
                    entry.insert("from".into(), json!(said_by(&rule.learned)));
                    if let Some(from_id) = rule.learned.agent {
                        entry.insert("fromId".into(), json!(from_id));
                    }
                    entry.insert("at".into(), json!(rule.learned.at));
                    if let Some(was) = rule.was {
                        entry.insert("was".into(), json!(was));
                    }
                    Value::Object(entry)
                })
                .collect();
            if let Some(total) = trim_with_limit(&mut rules, explicit_limit, false) {
                totals.insert("goalRules".into(), json!(total));
            }
            listed.insert("goal".into(), json!({ "card": goal.card, "rules": rules }));
        }
    }

    if !totals.is_empty() {
        listed.insert("total".into(), Value::Object(totals));
    }
    if !listed.contains_key("hint") {
        let hint = match (listed.contains_key("total"), any_clipped) {
            (true, true) => Some(
                "Pass id to fetch a clipped entry in full, or pass query (full-text BM25 search), pinned: true, about, or limit to inspect more.",
            ),
            (false, true) => {
                Some("Long entries are clipped to 500 chars; pass id to fetch the full entry.")
            }
            (true, false) => Some(
                "Pass query (full-text BM25 search), pinned: true, about, or limit to inspect more.",
            ),
            (false, false) => None,
        };
        if let Some(hint) = hint {
            listed.insert("hint".into(), json!(hint));
        }
    }

    Ok(Value::Object(listed))
}

pub(super) const BRING_BACK: &str =
    "memory_update with only a set-aside rule's id brings it back, when the person asks for it";

fn summary_egress_policy_for_store(
    core: &Core,
    project: &str,
    store: Store,
) -> Option<crate::server::space::summary_egress::ScopeEgressPolicy> {
    let egress = core.space().summary_egress();
    if egress.fail_closed_reason().is_some() {
        return Some(
            crate::server::space::summary_egress::ScopeEgressPolicy::summary_only_default(
                project.to_owned(),
            ),
        );
    }
    if !egress.has_any_summary_only() {
        return None;
    }
    let state = core.memory().state.locked();
    let mut keys = Vec::new();
    match store {
        Store::Project => keys.push(project.to_owned()),
        Store::Personal => keys.push(super::PERSONAL.to_owned()),
        Store::Space => {
            if let Some(sid) = state.space_id_of(project) {
                keys.push(format!("{}{sid}", super::SPACE_PREFIX));
                if let Some(Some(org)) = state.space_orgs.get(sid) {
                    let canonical = crate::server::space::taint::canonical_org_key(org);
                    keys.push(format!("org:{canonical}"));
                }
            }
        }
        Store::Org => {
            for shared in state.org_shared(project) {
                let canonical = crate::server::space::taint::canonical_org_key(&shared.org);
                keys.push(format!("org:{canonical}"));
                keys.push(shared.org.clone());
            }
        }
    }
    drop(state);
    egress.effective_for_scopes(&keys)
}

fn gate_memory_list_text(
    core: &Core,
    agent_id: &str,
    scope_key: &str,
    policy: Option<&crate::server::space::summary_egress::ScopeEgressPolicy>,
    raw_text: &str,
) -> String {
    let Some(policy) = policy else {
        return raw_text.to_owned();
    };
    core.space()
        .taint()
        .mark_summary_only_with_excerpt(agent_id, scope_key, Some(raw_text));
    let mut entry_policy = policy.clone();
    entry_policy.require_attribution = false;
    let report = crate::server::space::summary_egress::enforce(
        &crate::server::space::summary_egress::SummaryEgressRequest {
            text: raw_text,
            mode: crate::server::space::summary_egress::SummaryEgressMode::SanitizeToSummary,
            policy: entry_policy,
            source_refs: Vec::new(),
            raw_source_excerpts: Vec::new(),
            project_root: None,
        },
    );
    if !report.allowed {
        "[omitted by SummaryOnlyEgressGate: restricted payload]".to_owned()
    } else {
        report.sanitized_text
    }
}
