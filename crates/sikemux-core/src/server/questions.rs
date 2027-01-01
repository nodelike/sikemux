//! What `ask` answers, and the CLIs' own question tools with it. An agent's
//! question goes first to its root lead, which answers it or asks the person
//! itself; a lead that ends its turn without answering passes it on to the
//! person. An agent with no lead asks the person directly. The person answers
//! on the question's card, and the first answer reaches the asker as a message.

pub(crate) use super::person_calls::{attached, without_attached};
use crate::server::activity::ActivityCore;
use crate::server::agent_now::AgentNowCore;
use crate::server::board_state::BoardParts;
use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::questions::{AnswerParams, AnswersParams};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::cli::protocol::HarnessRequest;
use crate::text::{clipped, clipped_line};
use sikemux_view::calls::{
    CallAsker, CallFront, CallLink, CallOpened, CallOption, CallPage, CallState, CallTab,
    PersonCall,
};
use sikemux_view::questions::{AgentQuestion, QuestionChoice, QuestionState};
use sikemux_wire::protocol::WindowCall;

use super::activity::Activity;
use super::approvals::{Approval, Keeper};
use super::changed::Topic;
use super::chat::ChatCommand;
use super::connection::ClientId;
use super::kept::Kept;
use super::messages;
use super::notify::Signal;
use super::person_calls;
use super::project_move::{Items, ProjectMove};
use super::wake::{sooner, Wake};
use super::Core;

mod answers;
mod escalation;
mod pictures;
mod relay;
mod reply;
mod store;
#[cfg(test)]
mod tests;
mod wording;

pub(crate) use answers::{answer, answer_all, answer_from_client, lead_answered, views};
pub(crate) use escalation::{
    asks_in, offer_in, open_calls, prune_agents, reply_read, sent_back_unwoken, settle, turn_ended,
    waits_in, waits_unwoken,
};
pub(crate) use relay::{
    answer_relayed, answer_turned_away, closed_elsewhere, relay_arrived, relayed_here,
};
pub(crate) use store::{PersonAskSnapshot, Questions};

use answers::*;
use pictures::*;
use relay::*;
use reply::*;
use store::*;

const FILE: &str = "agent-questions.json";
/// Where copies of the pictures choices show are kept, so they outlive the files agents made.
const PICTURES: &str = "question-pictures";
const PICTURE_TYPES: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];
const MAX_PICTURE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_QUESTION_BYTES: usize = 8 * 1024;
const MAX_QUESTION_VISIBLE_WORDS: usize = 80;
const MAX_QUESTION_VISIBLE_CHARS: usize = 520;
const MAX_CHOICES: usize = 9;
const MAX_PAGES: usize = 6;
const MAX_LABEL_CHARS: usize = 200;
const MAX_DETAIL_CHARS: usize = 400;
/// How recent the page an agent showed must be for a call about its work to link it unasked.
const LAST_PAGE_MS: u64 = 60 * 60_000;
/// A question's title on the tab the person picks it by.
const MAX_HEADER_CHARS: usize = 40;
const MAX_ANSWER_BYTES: usize = 64 * 1024;
const MAX_OPEN_PER_AGENT: usize = 8;
/// Answers kept to show while their askers have not read them; the oldest go first.
const MAX_ANSWERED: usize = 32;
/// A lead whose turn ended may still be handed the question back unread, so
/// it counts as passing it over only once this long has gone by.
const LEAD_GRACE_MS: u64 = 3_000;
const WINDOW_ANSWER_WAIT: Duration = Duration::from_secs(10);
const TAKEOVER_WINDOW_WAIT: Duration = Duration::from_secs(2);

fn text_param(params: &Value, key: &str, max: usize) -> Result<Option<String>, String> {
    Ok(super::caller::text_param(params, key, max)?.map(|text| text.trim().to_owned()))
}

fn check_question_budget(text: &str) -> Result<(), String> {
    let visible = visible_question_text(text);
    let words = visible.split_whitespace().count();
    let chars = visible.trim().chars().count();
    if words <= MAX_QUESTION_VISIBLE_WORDS && chars <= MAX_QUESTION_VISIBLE_CHARS {
        return Ok(());
    }
    Err(format!(
        "question is too long for an ask card ({words} visible words / {chars} visible chars; max {MAX_QUESTION_VISIBLE_WORDS} words and {MAX_QUESTION_VISIBLE_CHARS} chars). Keep the question to ~50 words: what's happening and the strongest point against. Give each substantive choice a `detail` and mark the recommendation with `pick`; never write \"Pick:\" in the question. Put background in an artifact via page_show, linked with page."
    ))
}

fn visible_question_text(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(rest) = text.get(i..) {
        let Some(ch) = rest.chars().next() else {
            break;
        };
        let open_bracket = match (ch, bytes.get(i + 1)) {
            ('!', Some(b'[')) => Some(i + 1),
            ('[', _) => Some(i),
            _ => None,
        };
        if let Some(open_bracket) = open_bracket {
            if let Some((label, after_link)) = parse_markdown_link(text, open_bracket) {
                out.push_str(label);
                i = after_link;
                continue;
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_markdown_link(text: &str, open_bracket: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let mut j = open_bracket + 1;
    let mut bracket_depth = 1usize;
    while let Some(&byte) = bytes.get(j) {
        match byte {
            b'\\' if bytes.get(j + 1).is_some_and(u8::is_ascii) => j += 2,
            b'[' => {
                bracket_depth += 1;
                j += 1;
            }
            b']' => {
                bracket_depth -= 1;
                if bracket_depth == 0 {
                    break;
                }
                j += 1;
            }
            b'\n' if bytes.get(j + 1) == Some(&b'\n') => return None,
            _ => j += 1,
        }
    }
    if bracket_depth != 0 || bytes.get(j + 1) != Some(&b'(') {
        return None;
    }
    let label = text.get(open_bracket + 1..j)?;
    let mut k = j + 2;
    if bytes.get(k) == Some(&b'<') {
        k += 1;
        while let Some(&byte) = bytes.get(k) {
            match byte {
                b'\\' if bytes.get(k + 1).is_some_and(u8::is_ascii) => k += 2,
                b'>' => {
                    k += 1;
                    break;
                }
                b'\n' | b'\r' => return None,
                _ => k += 1,
            }
        }
    }
    let mut paren_depth = 1usize;
    while let Some(&byte) = bytes.get(k) {
        match byte {
            b'\\' if bytes.get(k + 1).is_some_and(u8::is_ascii) => k += 2,
            b'(' => {
                paren_depth += 1;
                k += 1;
            }
            b')' => {
                paren_depth -= 1;
                k += 1;
                if paren_depth == 0 {
                    return Some((label, k));
                }
            }
            b'\n' | b'\r' => return None,
            _ => k += 1,
        }
    }
    None
}

fn choices(value: Option<&Value>) -> Result<Vec<QuestionChoice>, String> {
    let list = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) => list,
        Some(_) => return Err("choices must be a list".into()),
    };
    if list.len() > MAX_CHOICES {
        return Err(format!("choices holds at most {MAX_CHOICES}"));
    }
    list.iter()
        .enumerate()
        .map(|(index, choice)| {
            let (label, detail, picture) = match choice {
                Value::String(label) => (label.as_str(), None, None),
                Value::Object(choice) => (
                    choice
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    choice
                        .get("detail")
                        .or_else(|| choice.get("description"))
                        .and_then(Value::as_str),
                    choice.get("picture").and_then(Value::as_str),
                ),
                _ => ("", None, None),
            };
            let (label, recommended) = recommended(label);
            let label = sikemux_view::calls::strip_option_prefix(index, label);
            if label.is_empty() {
                return Err("each choice needs a label".to_owned());
            }
            Ok(QuestionChoice {
                label: clipped(label, MAX_LABEL_CHARS),
                detail: detail
                    .filter(|detail| !detail.trim().is_empty())
                    .map(|detail| clipped(detail, MAX_DETAIL_CHARS)),
                picture: (picture.map(str::trim))
                    .filter(|picture| !picture.is_empty())
                    .map(str::to_owned),
                recommended,
            })
        })
        .collect()
}

/// Marks the choice labelled `pick` as the one the asker recommends, when there is one.
fn mark_pick(pick: &str, choices: &mut [QuestionChoice]) {
    let (pick, _) = recommended(pick);
    if let Some(at) = choices.iter().enumerate().position(|(index, choice)| {
        let stripped = sikemux_view::calls::strip_option_prefix(index, pick);
        choice.label.eq_ignore_ascii_case(pick) || choice.label.eq_ignore_ascii_case(stripped)
    }) {
        for (index, choice) in choices.iter_mut().enumerate() {
            choice.recommended = index == at;
        }
    }
}

/// A choice's label without the "(recommended)" the agent put after it, and whether it did.
fn recommended(label: &str) -> (&str, bool) {
    const MARK: &str = "(recommended)";
    let label = label.trim();
    let cut = (label.len().checked_sub(MARK.len())).and_then(|at| label.split_at_checked(at));
    match cut {
        Some((kept, mark)) if mark.eq_ignore_ascii_case(MARK) => (kept.trim_end(), true),
        _ => (label, false),
    }
}

/// Whether the person closed the agent, so its questions go with it.
fn gone(core: &Core, agent_id: &str) -> bool {
    !core.agent_now(agent_id).running() && core.workspaces().closed(agent_id)
}

/// Whether a message reaches the agent now: it runs, or it sleeps in an open
/// window that wakes it. The window may not have said yet which chats it holds.
fn reachable(core: &Core, agent_id: &str) -> bool {
    let host_away = (core.hosts().team.get(agent_id))
        .is_some_and(|foreign| core.hosts().long_away(&foreign.host));
    if host_away {
        return false;
    }
    core.agent_now(agent_id).running()
        || (core.window().is_open()
            && !core.workspaces().closed(agent_id)
            && core.workspaces().published(agent_id) != Some(false))
}

pub(crate) fn cli_of(core: &Core, agent_id: &str) -> String {
    core.agent_now(agent_id)
        .cli()
        .unwrap_or_else(|| "agent".to_owned())
}

/// The top-most reachable ancestor of `agent_id` in its chain of leads (the root agent the
/// person prompted), or none when no ancestor is reachable.
fn reachable_lead(core: &Core, agent_id: &str) -> Option<String> {
    let workspace_leads = core.workspaces().agent_leads();
    let mut seen = HashSet::from([agent_id.to_owned()]);
    let mut at = agent_id.to_owned();
    let mut chain = Vec::new();
    while !super::chief::is_chief(core, &at) {
        let next = core
            .names()
            .leads_of(&at)
            .into_iter()
            .next()
            .or_else(|| workspace_leads.get(&at).cloned())
            .or_else(|| core.hosts().team.get(&at)?.parent);
        let Some(parent) = next.filter(|parent| seen.insert(parent.clone())) else {
            break;
        };
        chain.push(parent.clone());
        at = parent;
    }
    chain.into_iter().rev().find(|lead| reachable(core, lead))
}

/// Opens the questions `agent_id` asked together, put to its lead when it
/// has one a message reaches, else to the person. Opens none when they would
/// leave the agent with too many waiting.
fn open(
    core: &Core,
    agent_id: &str,
    project: &str,
    asked: Vec<Asked>,
) -> Result<Vec<Question>, String> {
    let named = core.names().get(agent_id);
    let stage = match reachable_lead(core, agent_id) {
        Some(lead_id) => Stage::Lead {
            lead_name: core.names().name_or_id(&lead_id),
            lead_id,
            ended_at: None,
        },
        None => Stage::Person { lead: None },
    };
    let name = named
        .as_ref()
        .map(|named| named.name.clone())
        .or_else(|| super::peer_a2a::session_name(core, agent_id))
        .unwrap_or_else(|| agent_id.to_owned());
    let project = named
        .map(|named| named.project)
        .unwrap_or_else(|| core.workspaces().project_of(std::path::Path::new(project)));
    let cli = cli_of(core, agent_id);
    let at = epoch_ms();
    let questions: Vec<Question> = asked
        .into_iter()
        .map(|asked| Question {
            stage: if asked.approval.is_some()
                || asked.dialog.is_some()
                || asked.tab.is_some()
                || matches!(asked.front, Some(CallFront::Simulator { named: true, .. }))
            {
                Stage::Person { lead: None }
            } else {
                stage.clone()
            },
            opened: super::chief::opened_lately(
                core,
                asked
                    .about
                    .as_ref()
                    .map_or(agent_id, |about| &about.agent_id),
                LAST_PAGE_MS,
            ),
            about: asked.about,
            page: asked.pages.first().cloned(),
            more_pages: asked.pages.iter().skip(1).cloned().collect(),
            link: asked.link,
            tab: asked.tab,
            front: asked.front,
            id: format!("question-{}", uuid::Uuid::new_v4().simple()),
            agent_id: agent_id.to_owned(),
            name: name.clone(),
            cli: cli.clone(),
            project: project.clone(),
            asked: asked.text.clone(),
            text: asked.text,
            header: asked.header,
            choices: asked.choices,
            blocked: asked.blocked,
            at,
            relayed: None,
            relay_taken: false,
            undelivered: None,
            from_host: None,
            from_person: None,
            approval: asked.approval,
            dialog: asked.dialog,
            holds: Vec::new(),
            task_id: asked.task_id,
            work_id: asked.work_id,
        })
        .collect();
    let mut state = core.harness().questions.state.locked();
    let added = questions
        .iter()
        .filter(|question| counts_toward_open_cap(question))
        .count();
    if added > 0 {
        let open = state
            .open
            .iter()
            .filter(|open| open.agent_id == agent_id && counts_toward_open_cap(open))
            .count();
        if open + added > MAX_OPEN_PER_AGENT {
            return Err(format!(
                "You would have more than {MAX_OPEN_PER_AGENT} questions waiting for answers; wait for those you asked first"
            ));
        }
    }
    state.open.extend(questions.iter().cloned());
    core.harness().questions.changed(&mut state);
    drop(state);
    super::swarm_safety::recheck(core);
    Ok(questions)
}

fn counts_toward_open_cap(question: &Question) -> bool {
    question.approval.is_none() && question.dialog.is_none() && question.about.is_none()
}

fn moves_on(question: &Question) -> &'static str {
    match question.blocked {
        true => {
            "Stop here and end your turn without guessing: the answer comes to you as a message."
        }
        false => "Carry on with your work: the answer comes to you as a message.",
    }
}

/// What the asker is told about where its question went.
fn sent_note(question: &Question) -> String {
    let to = match &question.stage {
        Stage::Lead { lead_name, .. } => format!("Sent to @{lead_name}, your lead."),
        Stage::Person { .. } => "Sent to the person.".to_owned(),
    };
    format!("{to} {}", moves_on(question))
}

/// The question as the lead reads it.
fn for_lead(question: &Question) -> (String, String) {
    let name = &question.name;
    let mut text = question.text.clone();
    if let Some(link) = &question.link {
        text.push_str(&format!("\n\n{}: {}", link.label, link.url));
    }
    if let Some(tab) = &question.tab {
        text.push_str(&format!(
            "\n\nLive browser tab: {} ({})",
            tab.tab_id, tab.url
        ));
    }
    if !question.choices.is_empty() {
        text.push_str("\n\nChoices:");
        for (index, choice) in question.choices.iter().enumerate() {
            text.push_str(&format!("\n{}. {}", index + 1, choice.label));
            if let Some(detail) = &choice.detail {
                text.push_str(&format!(" — {detail}"));
            }
            if let Some(picture) = &choice.picture {
                text.push_str(&format!(" (picture: {picture})"));
            }
        }
    }
    if question.blocked {
        text.push_str(&format!(
            "\n\n@{name} waits for the answer before it goes on."
        ));
    }
    let id = &question.agent_id;
    let tab_hint = match &question.tab {
        Some(tab) => format!(
            " If you pass tabId \"{}\" to ask, the person takes over @{name}'s live tab directly.",
            tab.tab_id
        ),
        None => String::new(),
    };
    let note = format!(
        "@{name} ({id}), an agent on your team, asks you this. Answer with agent_send to {id}, setting answers to {}. If only the person can answer it, ask them yourself with ask, setting about to {}, and their answer reaches @{name} too.{tab_hint} If your turn ends with neither, it goes to the person.",
        question.id, question.id
    );
    (text, note)
}

/// Hands a question that went to the asker's lead to it, or to the person
/// when the lead cannot take it.
async fn hand_to_lead(core: &Arc<Core>, question: &Question) {
    let (text, note) = for_lead(question);
    lead_reads(core, question, text, note).await;
}

async fn lead_reads(core: &Arc<Core>, question: &Question, text: String, note: String) {
    let Some(lead_id) = question.lead_id().map(str::to_owned) else {
        return;
    };
    if messages::question(
        core,
        question.id.clone(),
        question.agent_id.clone(),
        lead_id,
        text,
        note,
    )
    .await
    .is_ok()
    {
        return;
    }
    let mut fell_back_to_person = false;
    {
        let mut state = core.harness().questions.state.locked();
        if let Some(open) = state.open.iter_mut().find(|open| open.id == question.id) {
            open.stage = Stage::Person { lead: None };
            core.harness().questions.changed(&mut state);
            fell_back_to_person = true;
        }
    }
    if fell_back_to_person {
        let summary = question
            .header
            .as_deref()
            .unwrap_or(&question.text)
            .to_owned();
        messages::group::note_person_ask_and_flush(core, &question.agent_id, summary).await;
    }
}

pub(crate) async fn ask(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("ask needs the calling agent's id")?;
    let params = &request.params;
    if let Some(id) = text_param(params, "edit", 64)? {
        return edit(core, request, &agent_id, &id).await;
    }
    if matches!(params.get("updating"), Some(Value::Bool(true))) {
        return Err("updating requires edit with the open ask's id".into());
    }
    let mut text = text_param(params, "question", MAX_QUESTION_BYTES)?
        .ok_or("question must be what you want to know, as nonempty text")?;
    check_question_budget(&text)?;
    let mut choices = choices(params.get("choices"))?;
    let mut header = (text_param(params, "title", MAX_QUESTION_BYTES)?)
        .or(text_param(params, "header", MAX_QUESTION_BYTES)?)
        .map(|header| clipped_line(&header, MAX_HEADER_CHARS));
    let flag = |key: &str| match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(on)) => Ok(Some(*on)),
        Some(_) => Err(format!("{key} must be a boolean")),
    };
    let blocked = flag("blocked")?.unwrap_or(true);
    let to_teammate = text_param(params, "to", 120)?;
    let link = link_param(params.get("link"))?;
    let tab_id_param = text_param(params, "tabId", 128)?;
    let simulator_named = tab_id_param.as_deref() == Some(sikemux_view::goals::SIMULATOR_TAB);
    let tab_id_param = tab_id_param.filter(|_| !simulator_named);
    if to_teammate.is_some() && (tab_id_param.is_some() || simulator_named) {
        return Err(
            "Cannot attach a local browser tab or simulator when asking a teammate.".into(),
        );
    }
    let resolved_teammate = if let Some(target_name) = to_teammate.as_deref() {
        let project = super::caller::project_of(core, request);
        let resolved = super::peer_work::resolve_agent_teammate(core, &project, target_name)?;
        let mut scan_texts: Vec<&str> = vec![text.as_str()];
        if let Some(h) = header.as_deref() {
            scan_texts.push(h);
        }
        for choice in &choices {
            scan_texts.push(choice.label.as_str());
        }
        super::peer_work::check_agent_egress_and_rate_limit(core, &agent_id, &scan_texts)?;
        let project_root = (!project.is_empty()).then_some(std::path::Path::new(&project));
        text = super::peer_a2a::enforce_a2a_summary_egress(
            core,
            Some(&agent_id),
            project_root,
            &resolved.org,
            &text,
        )?;
        if let Some(h) = header.as_deref() {
            header = Some(super::peer_a2a::enforce_a2a_field_summary_egress(
                core,
                Some(&agent_id),
                project_root,
                &resolved.org,
                h,
            )?);
        }
        for choice in &mut choices {
            choice.label = super::peer_a2a::enforce_a2a_field_summary_egress(
                core,
                Some(&agent_id),
                project_root,
                &resolved.org,
                &choice.label,
            )?;
        }
        Some(resolved)
    } else {
        None
    };
    let pages_wanted = pages_param(params)?;
    if let Some(pick) = params.get("pick").and_then(Value::as_str) {
        mark_pick(pick, &mut choices);
    }
    (core.harness().questions).keep_pictures(&request.project, &mut choices)?;
    let project_path = super::caller::project_of(core, request);
    let about_wanted = text_param(params, "about", 200)?;
    let (about, held_question) = match &about_wanted {
        Some(wanted) => match handed_question(core, &agent_id, wanted) {
            Some(about) => (Some(about), Some(wanted.clone())),
            None => (about_of(core, &agent_id, &project_path, wanted).await, None),
        },
        None => (None, None),
    };
    let held_work = held_question.as_deref().and_then(|id| {
        core.harness()
            .questions
            .state
            .locked()
            .open
            .iter()
            .find(|open| open.id == id)
            .map(|open| (open.task_id, open.work_id.clone()))
    });
    let (task_id, work_id) = resolve_work_link(
        core,
        &project_path,
        &agent_id,
        about_wanted.is_some(),
        about.as_ref().map(|about| about.agent_id.as_str()),
        held_work,
        params,
    )?;
    let inherited_tab_id = if tab_id_param.is_none() {
        held_question.as_deref().and_then(|id| {
            core.harness()
                .questions
                .state
                .locked()
                .open
                .iter()
                .find(|open| open.id == id)
                .and_then(|open| open.tab.as_ref().map(|tab| tab.tab_id.clone()))
        })
    } else {
        None
    };
    let effective_tab_id = if resolved_teammate.is_some() {
        None
    } else {
        tab_id_param.as_deref().or(inherited_tab_id.as_deref())
    };
    let tab = if effective_tab_id.is_some() {
        resolve_and_pin_tab(core, &agent_id, effective_tab_id).await?
    } else {
        None
    };
    let mut pages = Vec::new();
    let mut unknown_pages = Vec::new();
    for id in &pages_wanted {
        match resolve_page(core, id).await {
            Some(page) => pages.push(page),
            None => unknown_pages.push(id.clone()),
        }
    }
    if pages_wanted.is_empty() {
        pages.extend((about.as_ref()).and_then(|about| last_page_of(core, &about.agent_id)));
    }
    let has_pages = !pages_wanted.is_empty() || !pages.is_empty();
    let front = if resolved_teammate.is_some() || tab.is_some() || (!simulator_named && has_pages) {
        None
    } else {
        let front = std::iter::once(about.as_ref().map(|about| about.agent_id.as_str()))
            .chain([Some(agent_id.as_str())])
            .flatten()
            .find_map(|agent| super::goals::desk_front_of(core, agent, simulator_named));
        if simulator_named && front.is_none() {
            return Err("no simulator is attached on your desk or the desk of the agent this is about; attach one with sim attach first".into());
        }
        front
    };
    let opened = open(
        core,
        &agent_id,
        &request.project,
        vec![Asked {
            text,
            header,
            choices,
            blocked,
            about,
            pages,
            link,
            tab: tab.clone(),
            front,
            approval: None,
            dialog: None,
            task_id,
            work_id,
        }],
    );
    let question = match opened {
        Ok(mut list) => list.remove(0),
        Err(error) => {
            if let Some(call_tab) = &tab {
                release_takeover_tab(core, &call_tab.tab_id).await;
            }
            return Err(error);
        }
    };
    if let Some(call_tab) = &question.tab {
        let harness = cli_of(core, &question.agent_id);
        let work_id = question.task_id.or_else(|| {
            question
                .work_id
                .as_deref()
                .and_then(|raw| raw.trim_start_matches('#').parse::<u64>().ok())
        });
        core.work_graph().note_browser_takeover_started(
            &call_tab.tab_id,
            Some(&call_tab.url),
            question.header.as_deref(),
            &question.text,
            work_id,
            Some(&harness),
        );
    }
    if let Some(linked_task) = question.task_id {
        super::board::link_ask(core, &question.project, linked_task, &question.id);
    }
    link_pages(core, &question).await;
    if let Some(target) = resolved_teammate {
        {
            let questions = &core.harness().questions;
            let mut state = questions.state.locked();
            if let Some(open) = state.open.iter_mut().find(|open| open.id == question.id) {
                open.stage = Stage::Person { lead: None };
                questions.changed(&mut state);
            }
        }
        escalation::tell_calls(core);
        let call = super::person_calls::asked_by(core, &question.id)
            .ok_or_else(|| "Could not raise call to forward to teammate".to_owned())?;
        match super::peer_send::forward_ask_for_agent(
            core,
            call,
            target.org,
            target.person.member,
            None,
            Some(&agent_id),
        )
        .await
        {
            Ok(delivery) => {
                let summary = question
                    .header
                    .as_deref()
                    .unwrap_or(&question.text)
                    .to_owned();
                messages::group::note_person_ask_and_flush(core, &agent_id, summary).await;
                let note = if delivery.queued {
                    format!(
                        "Queued for {}'s Story Deck (will deliver when their host connects or accepts trust). Their answer will arrive as a message here.",
                        delivery.teammate_name
                    )
                } else {
                    format!(
                        "Sent to {}'s Story Deck. Their answer will arrive as a message here.",
                        delivery.teammate_name
                    )
                };
                return Ok(json!({
                    "questionId": question.id,
                    "askedOf": delivery.teammate_name,
                    "queued": delivery.queued,
                    "note": left_off(note, None, &unknown_pages),
                }));
            }
            Err(error) => {
                let questions = &core.harness().questions;
                let mut state = questions.state.locked();
                state.open.retain(|open| open.id != question.id);
                questions.changed(&mut state);
                drop(state);
                super::board::on_ask_withdrawn(
                    core,
                    &question.project,
                    question.task_id,
                    &question.id,
                );
                escalation::tell_calls(core);
                return Err(error.message);
            }
        }
    }
    hold_for(core, &question, held_question.as_deref());
    hand_to_lead(core, &question).await;
    if let (Some(call_tab), Some(lead_id)) = (&question.tab, reachable_lead(core, &agent_id)) {
        if !messages::group::is_in_active_group(core, &agent_id) {
            let title = question.header.as_deref().unwrap_or(&question.text);
            let notice = format!(
                "@{} raised a live browser takeover ask straight to the person ({title}: {}; tab {}, ask {}).",
                question.name, call_tab.url, call_tab.tab_id, question.id
            );
            let _ = messages::from_sikemux(core, lead_id, notice).await;
        }
    }
    let question = core
        .harness()
        .questions
        .state
        .locked()
        .open
        .iter()
        .find(|open| open.id == question.id)
        .cloned()
        .unwrap_or(question);
    if question.asks_person() {
        let summary = question
            .header
            .as_deref()
            .unwrap_or(&question.text)
            .to_owned();
        messages::group::note_person_ask_and_flush(core, &agent_id, summary).await;
    }
    let auto_sign_in =
        if question.asks_person() && question.blocked && question.tab.is_none() && !simulator_named
        {
            let mut texts: Vec<&str> = Vec::with_capacity(2 + question.choices.len() * 2);
            if let Some(header) = question.header.as_deref() {
                texts.push(header);
            }
            texts.push(&question.text);
            for choice in &question.choices {
                texts.push(&choice.label);
                if let Some(detail) = choice.detail.as_deref() {
                    texts.push(detail);
                }
            }
            let why = question
                .header
                .as_deref()
                .unwrap_or_else(|| question.text.lines().next().unwrap_or(&question.text));
            super::sign_in_asks::emit_connectors_for_ask(core, &agent_id, &texts, why)
        } else {
            None
        };
    let mut note = left_off(
        sent_note(&question),
        about_wanted.filter(|_| question.about.is_none()),
        &unknown_pages,
    );
    if let Some((_, names)) = &auto_sign_in {
        note.push_str(&format!(
            " Also sent an in-chat sign-in card for {} (call sign_in directly next time instead of asking in prose).",
            names.join(", ")
        ));
    }
    let mut answer = json!({
        "questionId": question.id,
        "askedOf": match &question.stage {
            Stage::Lead { lead_name, .. } => super::names::at_name(lead_name),
            Stage::Person { .. } => "the person".to_owned(),
        },
        "note": note,
    });
    if let (Some((card_id, names)), Some(object)) = (auto_sign_in, answer.as_object_mut()) {
        object.insert("signInShown".into(), json!(true));
        object.insert("signInCardId".into(), json!(card_id));
        object.insert("signInConnectors".into(), json!(names));
    }
    if let (Some(call_tab), Some(object)) = (&question.tab, answer.as_object_mut()) {
        object.insert("tabId".into(), json!(call_tab.tab_id));
    }
    if let (Some(linked_task), Some(object)) = (question.task_id, answer.as_object_mut()) {
        object.insert("taskId".into(), json!(linked_task));
    }
    if let (Some(linked_work), Some(object)) = (&question.work_id, answer.as_object_mut()) {
        object.insert("workId".into(), json!(linked_work));
    }
    Ok(answer)
}

/// Changes or withdraws the open question `id` that `agent_id` asked, as the edit of an ask says;
/// the person's open call then shows the change, or closes as withdrawn.
async fn edit(
    core: &Arc<Core>,
    request: &HarnessRequest,
    agent_id: &str,
    id: &str,
) -> Result<Value, String> {
    let params = &request.params;
    let withdraw = matches!(params.get("withdraw"), Some(Value::Bool(true)));
    let updating = match params.get("updating") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(on)) => *on,
        Some(_) => return Err("updating must be a boolean".into()),
    };
    if updating && withdraw {
        return Err("cannot withdraw and mark updating at the same time".into());
    }
    let text = text_param(params, "question", MAX_QUESTION_BYTES)?;
    if !withdraw {
        if let Some(text) = text.as_deref() {
            check_question_budget(text)?;
        }
    }
    let header = (text_param(params, "title", MAX_QUESTION_BYTES)?)
        .map(|header| clipped_line(&header, MAX_HEADER_CHARS));
    let mut choices = match params.get("choices") {
        None | Some(Value::Null) => None,
        given => Some(choices(given)?),
    };
    if let Some(choices) = &mut choices {
        (core.harness().questions).keep_pictures(&request.project, choices)?;
    }
    let pick = params.get("pick").and_then(Value::as_str);
    let link = link_param(params.get("link"))?;
    let page_ids = pages_param(params)?;
    if updating {
        let has_edits = text.is_some()
            || header.is_some()
            || choices.is_some()
            || pick.is_some()
            || link.is_some()
            || !page_ids.is_empty();
        if has_edits {
            return Err(
                "pass updating: true on its own before revising, or omit updating when submitting the revised ask"
                    .into(),
            );
        }
        let question_id = {
            let state = core.harness().questions.state.locked();
            let at = own_call(&state.open, agent_id, id)?;
            state
                .open
                .get(at)
                .map(|question| question.id.clone())
                .ok_or("that call just closed")?
        };
        mark_updating(core, &question_id, asker_for_agent(core, agent_id))?;
        return Ok(json!({ "updating": question_id }));
    }
    let mut pages = Vec::new();
    for id in &page_ids {
        match resolve_page(core, id).await {
            Some(page) => pages.push(page),
            None => return Err(format!("no page {id} to show")),
        }
    }
    let edited = {
        let questions = &core.harness().questions;
        let mut state = questions.state.locked();
        let at = own_call(&state.open, agent_id, id)?;
        if withdraw {
            let question = state.open.remove(at);
            let mut held_withdrawn = Vec::new();
            if !question.holds.is_empty() {
                let held: HashSet<&str> = question.holds.iter().map(String::as_str).collect();
                state.open.retain(|open| {
                    if held.contains(open.id.as_str()) {
                        held_withdrawn.push(open.clone());
                        false
                    } else {
                        true
                    }
                });
            }
            questions.changed(&mut state);
            Err((question, held_withdrawn))
        } else {
            let question = state.open.get_mut(at).ok_or("that call just closed")?;
            if let Some(text) = text {
                question.asked = text.clone();
                question.text = text;
            }
            if header.is_some() {
                question.header = header;
            }
            if let Some(choices) = choices {
                question.choices = choices;
            }
            if let Some(pick) = pick {
                mark_pick(pick, &mut question.choices);
            }
            if !pages.is_empty() {
                question.page = pages.first().cloned();
                question.more_pages = pages.into_iter().skip(1).collect();
                if !matches!(
                    question.front,
                    Some(CallFront::Simulator { named: true, .. })
                ) {
                    question.front = None;
                }
            }
            if link.is_some() {
                question.link = link;
            }
            let question = question.clone();
            questions.changed(&mut state);
            Ok(question)
        }
    };
    let question = match edited {
        Ok(question) => question,
        Err((question, held_withdrawn)) => {
            super::board::on_ask_withdrawn(core, &question.project, question.task_id, &question.id);
            super::ask_inbox::on_local_withdrawn(core, question.id.clone());
            if let Some(lead) = question.lead_id() {
                messages::withdraw(core, lead, &question.id);
            }
            if let Some(call_tab) = &question.tab {
                release_takeover_tab(core, &call_tab.tab_id).await;
            }
            for held in &held_withdrawn {
                super::board::on_ask_withdrawn(core, &held.project, held.task_id, &held.id);
                super::ask_inbox::on_local_withdrawn(core, held.id.clone());
                if let Some(lead) = held.lead_id() {
                    messages::withdraw(core, lead, &held.id);
                }
                if let Some(call_tab) = &held.tab {
                    release_takeover_tab(core, &call_tab.tab_id).await;
                }
            }
            super::finished::moved(core);
            return Ok(json!({ "withdrawn": question.id }));
        }
    };
    link_pages(core, &question).await;
    super::ask_inbox::sync_open_questions(core);
    Ok(json!({ "edited": question.id }))
}

/// Where in `open` the call of `agent_id` that `wanted` names is: by its id, or by its title
/// when exactly one of its open calls has that title.
fn own_call(open: &[Question], agent_id: &str, wanted: &str) -> Result<usize, String> {
    let mine = |open: &&Question| open.agent_id == agent_id;
    if let Some(at) = open
        .iter()
        .position(|call| mine(&call) && call.id == wanted)
    {
        return Ok(at);
    }
    let wanted = wanted.trim().trim_matches('"');
    let titled: Vec<usize> = (open.iter().enumerate())
        .filter(|(_, call)| mine(call))
        .filter(|(_, call)| {
            (call.header.as_deref()).is_some_and(|title| title.trim().eq_ignore_ascii_case(wanted))
        })
        .map(|(at, _)| at)
        .collect();
    match titled[..] {
        [at] => Ok(at),
        [] => {
            let yours: Vec<String> = (open.iter().filter(mine))
                .map(|call| format!("{} \"{}\"", call.id, call.header.as_deref().unwrap_or("")))
                .collect();
            Err(match yours.is_empty() {
                true => "you have no open call: it was answered or withdrawn".to_owned(),
                false => format!(
                    "no open call of yours has that id or title; yours: {}",
                    yours.join(", ")
                ),
            })
        }
        _ => Err("several open calls of yours have that title: edit one by its id".into()),
    }
}

/// Resolves optional Plane 2 -> Plane 1 linkage (`task` / `taskId` / `workId`) on `ask`.
///
/// Priority:
/// 1. Explicit `task` / `taskId` (verified on the board) or `workId`.
/// 2. When `about` is specified, inherit the escalated worker question's task if present, else bind
///    to the resolved subject agent's sole active in-progress task (never falling back to caller).
/// 3. Otherwise, bind only when the caller is a non-chief with a single active in-progress task.
/// 4. Otherwise leave unattached (`None`) rather than attaching to an unrelated task.
fn resolve_work_link(
    core: &Core,
    project: &str,
    caller_agent: &str,
    about_wanted: bool,
    about_agent: Option<&str>,
    held_work: Option<(Option<u64>, Option<String>)>,
    params: &Value,
) -> Result<(Option<u64>, Option<String>), String> {
    let parse_task_number = |value: &Value, key: &str| -> Result<u64, String> {
        let id = match value {
            Value::Number(num) => num.as_u64(),
            Value::String(text) => text
                .trim()
                .trim_start_matches('#')
                .strip_prefix("work:")
                .or_else(|| Some(text.trim().trim_start_matches('#')))
                .and_then(|raw| raw.parse::<u64>().ok()),
            _ => None,
        };
        id.filter(|id| *id > 0)
            .ok_or_else(|| format!("{key} must be a positive task number, such as 3"))
    };

    let explicit_task = match params.get("task").or_else(|| params.get("taskId")) {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_task_number(value, "task")?),
    };
    let explicit_work = text_param(params, "workId", 64)?;

    let parsed_from_work = explicit_work.as_deref().and_then(|raw| {
        let trimmed = raw.trim();
        let digits = trimmed
            .strip_prefix("work:")
            .or_else(|| trimmed.strip_prefix('#'))
            .unwrap_or(trimmed);
        digits.parse::<u64>().ok().filter(|id| *id > 0)
    });

    let mut task_id = explicit_task.or(parsed_from_work);
    let mut inherited_work = None;
    if let Some(id) = explicit_task {
        if !project.is_empty() && !super::board::card_exists(core, project, id) {
            return Err(format!("There is no task #{id} on this project's board"));
        }
    } else if let Some(id) = task_id {
        if project.is_empty() || !super::board::card_exists(core, project, id) {
            task_id = None;
        }
    } else if explicit_work.is_none() {
        if about_wanted {
            if let Some((held_task, held_work_id)) = held_work {
                if let Some(id) = held_task {
                    if project.is_empty() || super::board::card_exists(core, project, id) {
                        task_id = Some(id);
                        inherited_work = held_work_id;
                    }
                } else if held_work_id.is_some() {
                    inherited_work = held_work_id;
                }
            }
            if task_id.is_none() && inherited_work.is_none() && !project.is_empty() {
                if let Some(subject) = about_agent {
                    task_id = super::board::working_card_id(core, project, subject);
                }
            }
        } else if !project.is_empty() {
            task_id = super::board::working_card_id(core, project, caller_agent);
        }
    }

    let work_id = explicit_work
        .or(inherited_work)
        .or_else(|| task_id.map(|id| format!("#{id}")));
    Ok((task_id, work_id))
}

/// The `link` of an ask.
fn link_param(value: Option<&Value>) -> Result<Option<CallLink>, String> {
    let link = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(link)) => link,
        Some(_) => return Err("link must be an object with a label and a url".into()),
    };
    let text = |key: &str| {
        (link.get(key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let url = text("url").ok_or("link needs a url")?;
    let label = text("label").unwrap_or_else(|| url.clone());
    Ok(Some(CallLink {
        label: clipped(&label, MAX_LABEL_CHARS),
        url: clipped(&url, MAX_QUESTION_BYTES),
    }))
}

/// Has `call` hold the question the agent it is about asked its asker, so a lead that asks the
/// person about its worker's question raises one call, whose answer goes to both. Unless the
/// asker named the question, only a lone one no other call holds is held: the answer fits no other.
fn hold_for(core: &Core, call: &Question, named: Option<&str>) {
    let Some(about) = call.about.as_ref() else {
        return;
    };
    let questions = &core.harness().questions;
    let mut state = questions.state.locked();
    let held_elsewhere =
        |id: &str| (state.open.iter()).any(|open| open.holds.iter().any(|held| held == id));
    let held: Vec<String> = (state.open.iter())
        .filter(|open| {
            open.agent_id == about.agent_id
                && open.lead_id() == Some(call.agent_id.as_str())
                && named.is_none_or(|named| open.id == named)
                && !held_elsewhere(&open.id)
        })
        .map(|open| open.id.clone())
        .collect();
    if held.len() != 1 {
        return;
    }
    if let Some(open) = state.open.iter_mut().find(|open| open.id == call.id) {
        open.holds = held;
        questions.changed(&mut state);
    }
}

/// The agent that asked `asker` the open question `id`, when it is one.
fn handed_question(core: &Core, asker: &str, id: &str) -> Option<CallAsker> {
    let question = (core.harness().questions.state.locked().open.iter())
        .find(|open| open.id == id && open.lead_id() == Some(asker))
        .cloned()?;
    Some(CallAsker {
        chief: super::chief::all(core).contains(&question.agent_id),
        agent_id: question.agent_id,
        name: question.name,
        cli: question.cli,
    })
}

/// The note on an asked question, saying which of its hints the card leaves off.
fn left_off(note: String, about: Option<String>, pages: &[String]) -> String {
    let about = about.map(|about| {
        format!(" The card names no other agent: {about} is you, or no open agent is called that.")
    });
    let pages = (!pages.is_empty()).then(|| {
        format!(
            " The card leaves off {}: no kept page from page_show has that id.",
            pages.join(", ")
        )
    });
    format!(
        "{note}{}{}",
        about.unwrap_or_default(),
        pages.unwrap_or_default()
    )
}

/// The page ids an ask names, by `page` and then `pages`, each once.
fn pages_param(params: &Value) -> Result<Vec<String>, String> {
    let mut ids: Vec<String> = text_param(params, "page", 64)?.into_iter().collect();
    match params.get("pages") {
        None | Some(Value::Null) => {}
        Some(Value::Array(list)) if list.len() <= MAX_PAGES => {
            for id in list {
                let id = (id.as_str())
                    .ok_or("pages must be a list of page ids")?
                    .trim();
                if !id.is_empty() && !ids.iter().any(|kept| kept == id) {
                    ids.push(id.to_owned());
                }
            }
        }
        Some(Value::Array(_)) => return Err(format!("pages holds at most {MAX_PAGES}")),
        Some(_) => return Err("pages must be a list of page ids".into()),
    }
    Ok(ids)
}

/// Records each page `question` names as linked to its call, so the page knows its call.
async fn link_pages(core: &Core, question: &Question) {
    let index = core.harness().page_index.clone();
    let pages: Vec<String> = question.pages().map(|page| page.id.clone()).collect();
    if pages.is_empty() {
        return;
    }
    let call = question.id.clone();
    let linked = move || {
        index.link_calls(&pages, &call);
        Ok(())
    };
    let _ = super::connection::blocking(linked).await;
}

/// The open agent `wanted` names, by name or id, looked for in the asker's project first and
/// scoped to Spaces visible to the asker. None when it is the asker itself, which the card already
/// names.
async fn about_of(
    core: &Arc<Core>,
    asker: &str,
    asker_project: &str,
    wanted: &str,
) -> Option<CallAsker> {
    let wanted = wanted.trim().trim_start_matches('@').to_owned();
    let (core, asker, asker_project) = (core.clone(), asker.to_owned(), asker_project.to_owned());
    tokio::task::spawn_blocking(move || {
        let project = if !asker_project.is_empty() {
            Some(asker_project)
        } else {
            core.names().get(&asker).map(|named| named.project)
        };
        let caller_project = project.as_deref().unwrap_or("");
        let found = (super::roster::listed(&core).into_iter())
            .filter(|listed| {
                listed.agent_id == wanted
                    || (listed.name.as_deref())
                        .is_some_and(|name| name.eq_ignore_ascii_case(&wanted))
            })
            .filter(|listed| {
                super::roster::check_space_access(
                    &core,
                    &asker,
                    caller_project,
                    &listed.project,
                    &listed.agent_id,
                    super::roster::AccessMode::List,
                )
                .is_ok()
            })
            .min_by_key(|listed| Some(&listed.project) != project.as_ref())?;
        (found.agent_id != asker).then(|| CallAsker {
            chief: super::chief::all(&core).contains(&found.agent_id),
            name: found.name.unwrap_or(wanted),
            cli: found.cli,
            agent_id: found.agent_id,
        })
    })
    .await
    .ok()
    .flatten()
}

/// Page `id`, kept from an agent's page_show, by its title.
fn page_of(core: &Core, id: &str) -> Option<CallPage> {
    let dir = core.config().data_dir.as_ref()?.join(crate::pages::FOLDER);
    Some(CallPage {
        title: crate::pages::title(&dir, id)?,
        id: id.to_owned(),
        version: None,
        updated_at: None,
    })
}

async fn resolve_page(core: &Arc<Core>, id: &str) -> Option<CallPage> {
    if let Some(page) = page_of(core, id) {
        return Some(page);
    }
    if crate::server::hosts::pages::fetch_from_linked_hosts(core, id).await {
        return page_of(core, id);
    }
    None
}

/// The page `agent` showed in the last hour, which a call about its work links when the asker
/// named none.
fn last_page_of(core: &Core, agent: &str) -> Option<CallPage> {
    let page = super::chief::last_page(core, agent, LAST_PAGE_MS)?;
    page_of(core, &page.id)
}

/// Asks the person, never a lead, whether a plugin tool call goes ahead.
pub(crate) fn put_to_person(
    core: &Core,
    agent_id: &str,
    project: &str,
    header: String,
    text: String,
    choices: Vec<QuestionChoice>,
    approval: Approval,
) -> Result<(), String> {
    let summary = header.clone();
    open(
        core,
        agent_id,
        project,
        vec![Asked {
            text: clipped(&text, MAX_QUESTION_BYTES),
            header: Some(clipped_line(&header, MAX_HEADER_CHARS)),
            choices,
            blocked: true,
            about: None,
            pages: Vec::new(),
            link: None,
            tab: None,
            front: None,
            approval: Some(approval),
            dialog: None,
            task_id: None,
            work_id: None,
        }],
    )?;
    messages::group::note_person_ask_and_notify(core, agent_id, summary);
    Ok(())
}

/// Asks the person something a dialog in `agent_id`'s process is blocked on.
pub(crate) fn ask_for_dialog(
    core: &Core,
    agent_id: &str,
    dialog: String,
    header: &str,
    text: &str,
    choices: Vec<QuestionChoice>,
) -> Result<(), String> {
    let project = core
        .chats()
        .get(agent_id)
        .map(|chat| chat.launch.cwd.to_string_lossy().into_owned())
        .unwrap_or_default();
    open(
        core,
        agent_id,
        &project,
        vec![Asked {
            text: clipped(text, MAX_QUESTION_BYTES),
            header: Some(clipped_line(header, MAX_HEADER_CHARS)),
            choices,
            blocked: true,
            about: None,
            pages: Vec::new(),
            link: None,
            tab: None,
            front: None,
            approval: None,
            dialog: Some(dialog),
            task_id: None,
            work_id: None,
        }],
    )?;
    messages::group::note_person_ask_and_notify(core, agent_id, header.to_owned());
    Ok(())
}

/// Closes the question on `agent_id`'s dialog `only`, or on all its dialogs,
/// when they no longer wait.
pub(crate) fn withdraw_dialogs(core: &Core, agent_id: &str, only: Option<&str>) {
    let removed_ids: Vec<String> = {
        let questions = &core.harness().questions;
        let mut state = questions.state.locked();
        let mut removed = Vec::new();
        state.open.retain(|question| {
            let dialog = question.dialog.as_deref();
            let keep = question.agent_id != agent_id
                || dialog.is_none()
                || only.is_some_and(|only| dialog != Some(only));
            if !keep {
                removed.push(question.id.clone());
            }
            keep
        });
        if !removed.is_empty() {
            questions.changed(&mut state);
        }
        removed
    };
    if let Some(core_arc) = core.arc() {
        for id in removed_ids {
            crate::server::ask_inbox::on_local_withdrawn(&core_arc, id);
        }
    }
}

/// Takes a question asked with a CLI's own tool, such as Claude's
/// AskUserQuestion or Codex's request_user_input, into the same questions,
/// and says what the agent is told in place of an answer.
pub(crate) fn ask_from_cli(core: &Arc<Core>, agent_id: &str, input: &Value) -> String {
    if input
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|question| question["isSecret"].as_bool() == Some(true))
    {
        return "Sikemux does not accept secrets in chat asks. Use vault_request instead.".into();
    }
    let asked: Vec<Asked> = input
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|question| {
            let text = question.get("question")?.as_str()?.trim();
            if text.is_empty() || text.len() > MAX_QUESTION_BYTES {
                return None;
            }
            let options = question
                .get("options")
                .and_then(Value::as_array)
                .map(|options| options.iter().take(MAX_CHOICES).cloned().collect());
            let header = question
                .get("header")
                .and_then(Value::as_str)
                .filter(|header| !header.trim().is_empty())
                .map(|header| clipped_line(header, MAX_HEADER_CHARS));
            Some(Asked {
                text: text.to_owned(),
                header,
                choices: choices(options.map(Value::Array).as_ref()).unwrap_or_default(),
                blocked: true,
                about: None,
                pages: Vec::new(),
                link: None,
                tab: None,
                front: None,
                approval: None,
                dialog: None,
                task_id: None,
                work_id: None,
            })
        })
        .collect();
    if asked.is_empty() {
        return "Sikemux could not read that question; ask it again with the ask tool.".into();
    }
    let project = core
        .chats()
        .get(agent_id)
        .map(|chat| chat.launch.cwd.to_string_lossy().into_owned())
        .unwrap_or_default();
    let opened = match open(core, agent_id, &project, asked) {
        Ok(opened) => opened,
        Err(error) => return error,
    };
    let to = match opened.first().map(|question| &question.stage) {
        Some(Stage::Lead { lead_name, .. }) => {
            format!("{}, your lead,", super::names::at_name(lead_name))
        }
        _ => "the person".to_owned(),
    };
    let core = core.clone();
    tokio::spawn(async move {
        for question in &opened {
            hand_to_lead(&core, question).await;
        }
    });
    format!(
        "Sikemux put this question to {to} in place of this tool, so do not ask it again. Stop here and end your turn without guessing: the answer comes to you as your next message."
    )
}

/// Local agents whose open browser tabs `caller` may attach to a takeover `ask`: `caller` itself
/// plus any local worker started by `caller` directly or transitively.
fn allowed_tab_owners(core: &Core, caller: &str) -> Vec<String> {
    let mut allowed = vec![caller.to_owned()];
    let mut seen = HashSet::from([caller.to_owned()]);
    let workspace_leads = core.workspaces().agent_leads_including_closed();
    let chat_leads: HashMap<String, String> = core
        .chats()
        .all()
        .into_iter()
        .filter_map(|chat| Some((chat.agent_id().to_owned(), chat.origin.started_by.clone()?)))
        .collect();
    let mut candidates = core.names().session_team(caller);
    candidates.extend(workspace_leads.keys().cloned());
    candidates.extend(chat_leads.keys().cloned());

    for candidate in candidates {
        if !seen.insert(candidate.clone()) || core.hosts().team.get(&candidate).is_some() {
            continue;
        }
        let mut chain_seen = HashSet::from([candidate.clone()]);
        let mut at = candidate.clone();
        while let Some(parent) = core
            .names()
            .leads_of(&at)
            .into_iter()
            .next()
            .or_else(|| workspace_leads.get(&at).cloned())
            .or_else(|| chat_leads.get(&at).cloned())
        {
            if parent == caller {
                allowed.push(candidate);
                break;
            }
            if !chain_seen.insert(parent.clone()) {
                break;
            }
            at = parent;
        }
    }
    allowed
}

/// Resolves and pins `requested_tab_id` (or the calling agent's active open browser tab when
/// omitted) in the owning browser engine (local desktop window, local headless `sikemux-browserd`,
/// or pinned remote Browser Mesh peer). Leads may pass a live `tabId` owned by a local worker
/// they started (directly or transitively) so the person takes over that worker's tab without reload.
async fn resolve_and_pin_tab(
    core: &Arc<Core>,
    agent_id: &str,
    requested_tab_id: Option<&str>,
) -> Result<Option<CallTab>, String> {
    use super::hosts::browser_mesh::{self, BrowserTarget};

    let allowed_agents = if requested_tab_id.is_some() {
        allowed_tab_owners(core, agent_id)
    } else {
        vec![agent_id.to_owned()]
    };
    let target = if core.window().is_open() {
        Some(BrowserTarget::LocalWindow)
    } else {
        let pinned = core
            .hosts()
            .browser_routes
            .pinned_for(Some(agent_id), requested_tab_id)
            .or_else(|| {
                requested_tab_id.and_then(|_| {
                    allowed_agents.iter().find_map(|candidate| {
                        core.hosts()
                            .browser_routes
                            .pinned_for(Some(candidate), requested_tab_id)
                    })
                })
            })
            .filter(|t| browser_mesh::is_target_live(core, t));
        pinned.or_else(|| {
            core.window()
                .has_headless_browser()
                .then_some(BrowserTarget::LocalHeadless)
        })
    };

    if let Some(target) = target {
        let req_id = format!("takeover-pin-{}", uuid::Uuid::new_v4().simple());
        let params = json!({
            "tabId": requested_tab_id,
            "allowedAgents": allowed_agents,
        });
        let outcome = match &target {
            BrowserTarget::LocalWindow => {
                let request = json!({
                    "id": req_id,
                    "project": "/",
                    "agentId": agent_id,
                    "method": "browser.takeover.pin",
                    "params": params,
                });
                match core.window().call(
                    WindowCall::Harness { request },
                    "pin browser tab for takeover",
                    false,
                    Some(agent_id),
                ) {
                    Ok(call) => {
                        let id = call.id;
                        match tokio::time::timeout(TAKEOVER_WINDOW_WAIT, call.answer).await {
                            Ok(Ok(res)) => Some(res),
                            Ok(Err(_)) => None,
                            Err(_) => {
                                core.window().forget(id);
                                None
                            }
                        }
                    }
                    Err(_) => None,
                }
            }
            BrowserTarget::LocalHeadless => {
                let request = json!({
                    "id": req_id,
                    "project": "/",
                    "agentId": agent_id,
                    "method": "browser.takeover.pin",
                    "params": params,
                });
                Some(
                    core.headless_browser()
                        .call(
                            core,
                            WindowCall::Harness { request },
                            "pin browser tab for takeover",
                            TAKEOVER_WINDOW_WAIT,
                            "timed out pinning headless browser tab for takeover".into(),
                        )
                        .await,
                )
            }
            BrowserTarget::RemoteMesh {
                host_id, host_name, ..
            } => {
                let harness_req = crate::cli::protocol::HarnessRequest {
                    id: req_id,
                    project: "/".to_owned(),
                    agent_id: Some(agent_id.to_owned()),
                    method: "browser.takeover.pin".to_owned(),
                    params,
                };
                tokio::time::timeout(
                    TAKEOVER_WINDOW_WAIT,
                    browser_mesh::forward_browser_to(core, host_id, host_name, harness_req),
                )
                .await
                .ok()
            }
        };
        if let Some(res) = outcome {
            match res {
                Ok(value) => {
                    return match value.get("tab") {
                        Some(Value::Null) | None => Ok(None),
                        Some(tab) => {
                            let call_tab = serde_json::from_value::<CallTab>(tab.clone())
                                .map_err(|error| format!("invalid browser tab info: {error}"))?;
                            core.hosts().browser_routes.record_tab(
                                &call_tab.tab_id,
                                Some(&call_tab.agent_id),
                                &target,
                            );
                            Ok(Some(call_tab))
                        }
                    };
                }
                Err(error) => return Err(error),
            }
        }
    }
    for candidate in &allowed_agents {
        if let Some(page) = super::goals::desk_page_of(core, candidate, requested_tab_id) {
            let valid = if requested_tab_id.is_some() {
                page.url != "about:blank"
            } else {
                super::goals::is_attachable_browser_tab(&page)
            };
            if valid {
                return Ok(Some(CallTab {
                    agent_id: candidate.clone(),
                    tab_id: page.id,
                    profile_id: None,
                    url: page.url,
                }));
            }
        }
    }
    if requested_tab_id.is_some() {
        Err("that tabId is not one of your open browser tabs".into())
    } else {
        Ok(None)
    }
}

/// Releases the takeover pin, unprojects the tab back to its owner, and lifts person locks so
/// the agent can resume driving the tab immediately. Returns the tab's latest URL if still open.
pub(super) async fn release_takeover_tab(core: &Arc<Core>, tab_id: &str) -> Option<String> {
    let latest_url = release_takeover_tab_inner(core, tab_id).await;
    core.work_graph()
        .finish_browser_takeover(core, tab_id, false, latest_url.as_deref());
    latest_url
}

async fn release_takeover_tab_inner(core: &Arc<Core>, tab_id: &str) -> Option<String> {
    use super::hosts::browser_mesh::{self, BrowserTarget};

    let target = if core.window().is_open() {
        BrowserTarget::LocalWindow
    } else if let Some(pinned) = core
        .hosts()
        .browser_routes
        .target_for_tab(tab_id)
        .filter(|t| browser_mesh::is_target_live(core, t))
    {
        pinned
    } else if core.window().has_headless_browser() {
        BrowserTarget::LocalHeadless
    } else {
        return None;
    };

    let req_id = format!("takeover-release-{}", uuid::Uuid::new_v4().simple());
    let params = json!({ "tabId": tab_id });
    let value = match target {
        BrowserTarget::LocalWindow => {
            let request = json!({
                "id": req_id,
                "project": "/",
                "agentId": null,
                "method": "browser.takeover.release",
                "params": params,
            });
            let Ok(call) = core.window().call(
                WindowCall::Harness { request },
                "release browser takeover tab",
                false,
                None,
            ) else {
                return None;
            };
            let id = call.id;
            match tokio::time::timeout(TAKEOVER_WINDOW_WAIT, call.answer).await {
                Ok(Ok(Ok(value))) => value,
                Ok(Ok(Err(_))) | Ok(Err(_)) => return None,
                Err(_) => {
                    core.window().forget(id);
                    return None;
                }
            }
        }
        BrowserTarget::LocalHeadless => {
            let request = json!({
                "id": req_id,
                "project": "/",
                "agentId": null,
                "method": "browser.takeover.release",
                "params": params,
            });
            core.headless_browser()
                .call(
                    core,
                    WindowCall::Harness { request },
                    "release browser takeover tab",
                    TAKEOVER_WINDOW_WAIT,
                    "timed out releasing headless browser takeover tab".into(),
                )
                .await
                .ok()?
        }
        BrowserTarget::RemoteMesh {
            host_id, host_name, ..
        } => {
            let harness_req = crate::cli::protocol::HarnessRequest {
                id: req_id,
                project: "/".to_owned(),
                agent_id: None,
                method: "browser.takeover.release".to_owned(),
                params,
            };
            tokio::time::timeout(
                TAKEOVER_WINDOW_WAIT,
                browser_mesh::forward_browser_to(core, &host_id, &host_name, harness_req),
            )
            .await
            .ok()?
            .ok()?
        }
    };
    value
        .get("currentUrl")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// The person manually closed a pinned takeover tab while its ask was still open: close the open
/// ask(s) referencing it and immediately wake the owning agent with `tab_closed_by_person`.
pub(crate) async fn takeover_tab_closed(core: &Arc<Core>, agent_id: String, tab_id: String) {
    core.work_graph()
        .finish_browser_takeover(core, &tab_id, true, None);
    let closed: Vec<Question> = {
        let questions = &core.harness().questions;
        let mut state = questions.state.locked();
        let mut removed = Vec::new();
        let mut held_ids = HashSet::new();
        state.open.retain(|question| {
            let matches = question.tab.as_ref().is_some_and(|tab| {
                tab.tab_id == tab_id
                    && (agent_id.is_empty()
                        || tab.agent_id == agent_id
                        || question.agent_id == agent_id)
            });
            if matches {
                held_ids.extend(question.holds.iter().cloned());
                removed.push(question.clone());
                false
            } else {
                true
            }
        });
        if !held_ids.is_empty() {
            state.open.retain(|question| {
                if held_ids.contains(&question.id) {
                    removed.push(question.clone());
                    false
                } else {
                    true
                }
            });
        }
        if !removed.is_empty() {
            questions.changed(&mut state);
        }
        removed
    };
    for question in closed {
        crate::server::ask_inbox::on_local_withdrawn(core, question.id.clone());
        if let Some(lead) = question.lead_id() {
            messages::withdraw(core, lead, &question.id);
        }
        let title = question.header.as_deref().unwrap_or(&question.text);
        let text = format!(
            "tab_closed_by_person: The person closed browser tab {tab_id} tied to your open ask \"{title}\" before completing it. Do not wait on that tab; check whether to open a new tab, re-ask, or report back to your lead."
        );
        let _ = messages::work_from_sikemux(
            core,
            question.agent_id,
            text,
            "because the person closed your takeover browser tab",
        )
        .await;
    }
}

pub(crate) async fn hand_browser_tab(
    core: &Arc<Core>,
    peer: &crate::server::access::Peer,
    params: sikemux_calls::questions::HandBrowserTabParams,
) -> crate::server::CoreResult<()> {
    let agent_id = params.agent_id.trim();
    let tab_id = params.tab_id.trim();
    if agent_id.is_empty() || tab_id.is_empty() {
        return Err("handBrowserTab requires agentId and tabId".into());
    }
    let from_agent_id = params
        .from_agent_id
        .as_deref()
        .map(str::trim)
        .filter(|from| !from.is_empty() && *from != agent_id);
    let profile = browser_profile_label(core, params.profile_id.as_deref());
    let context = browser_tab_context(&params.url, &params.title, profile.as_deref());

    let fallback_url = (!params.url.trim().is_empty()).then_some(params.url.trim());
    core.work_graph()
        .finish_browser_takeover(core, tab_id, false, fallback_url);
    let (takeover_ids, wakes_target) =
        matching_takeover_asks(core, agent_id, tab_id, from_agent_id);
    if !takeover_ids.is_empty() {
        let text = format!(
            "Done. Handed browser tab {tab_id} back to you{context}. You can resume driving it now."
        );
        let mut seen_calls = HashSet::new();
        let answers = takeover_ids
            .into_iter()
            .filter(|id| {
                super::person_calls::asked_by(core, id)
                    .is_none_or(|call| seen_calls.insert(call.id))
            })
            .map(|id| AnswerParams {
                id,
                answer: Some(text.clone()),
                ..AnswerParams::default()
            })
            .collect();
        answer_from_client(core, peer, AnswersParams { answers }).await?;
        if wakes_target {
            return Ok(());
        }
    }

    if !params.url.trim().is_empty() {
        core.space()
            .taint()
            .allow_origins_in_text(agent_id, params.url.trim());
    }
    let text = match from_agent_id {
        Some(from_id) => {
            let from_label = super::names::at_name_now(core, from_id);
            format!(
                "The person handed live browser tab {tab_id} from {from_label} to your desk without reloading{context}. The tab is unlocked and ready to drive."
            )
        }
        None => format!(
            "The person handed live browser tab {tab_id} to you{context}. The tab is unlocked and ready to drive."
        ),
    };
    messages::browser_handoff_from_person(core, agent_id.to_owned(), text).await?;
    Ok(())
}

fn matching_takeover_asks(
    core: &Core,
    agent_id: &str,
    tab_id: &str,
    transferred_from: Option<&str>,
) -> (Vec<String>, bool) {
    let state = core.harness().questions.state.locked();
    let direct: Vec<&Question> = state
        .open
        .iter()
        .filter(|question| {
            question.dialog.is_none()
                && question.approval.is_none()
                && question.tab.as_ref().is_some_and(|tab| {
                    tab.tab_id == tab_id
                        && (question.agent_id == agent_id
                            || (transferred_from.is_none() && tab.agent_id == agent_id))
                })
        })
        .collect();
    if direct.is_empty() {
        return (Vec::new(), false);
    }
    let direct_ids: HashSet<&str> = direct.iter().map(|q| q.id.as_str()).collect();
    let holders: Vec<&Question> = state
        .open
        .iter()
        .filter(|q| {
            q.dialog.is_none()
                && q.approval.is_none()
                && q.holds
                    .iter()
                    .any(|held| direct_ids.contains(held.as_str()))
        })
        .collect();
    let held_ids: HashSet<&str> = direct
        .iter()
        .chain(holders.iter())
        .flat_map(|q| q.holds.iter().map(String::as_str))
        .collect();
    let wakes_target = direct.iter().any(|q| q.agent_id == agent_id)
        || state
            .open
            .iter()
            .any(|q| held_ids.contains(q.id.as_str()) && q.agent_id == agent_id);
    let mut ids = Vec::new();
    for question in holders.into_iter().chain(direct) {
        if !held_ids.contains(question.id.as_str()) && !ids.iter().any(|id| id == &question.id) {
            ids.push(question.id.clone());
        }
    }
    (ids, wakes_target)
}

fn browser_profile_label(core: &Core, profile_id: Option<&str>) -> Option<String> {
    let id = profile_id.map(str::trim).filter(|id| !id.is_empty())?;
    let list = super::browser_profiles::list(core);
    let Some(profile) = list
        .profiles
        .into_iter()
        .find(|profile| profile.id == id || profile.slug == id)
    else {
        return Some(id.to_owned());
    };
    if profile.name.trim().is_empty() || profile.name.eq_ignore_ascii_case(&profile.slug) {
        Some(profile.slug)
    } else {
        Some(format!("{} ({})", profile.slug, profile.name))
    }
}

fn browser_tab_context(url: &str, title: &str, profile: Option<&str>) -> String {
    let url = url.trim();
    let title = title.trim();
    let mut meta = Vec::new();
    if !title.is_empty() && title != url {
        meta.push(format!("\"{title}\""));
    }
    if let Some(profile) = profile.map(str::trim).filter(|profile| !profile.is_empty()) {
        meta.push(format!("profile: {profile}"));
    }
    match (url.is_empty(), meta.is_empty()) {
        (true, true) => String::new(),
        (true, false) => format!(" ({})", meta.join(", ")),
        (false, true) => format!(" at {url}"),
        (false, false) => format!(" at {url} ({})", meta.join(", ")),
    }
}

pub(crate) fn asker_for_agent(core: &Core, agent_id: &str) -> CallAsker {
    CallAsker {
        agent_id: agent_id.to_owned(),
        name: core.names().name_or_id(agent_id),
        cli: cli_of(core, agent_id),
        chief: core.workspaces().is_chief(agent_id),
    }
}

fn primary_page_version(core: &Core, call: &PersonCall) -> Option<u64> {
    let page = call.page.as_ref()?;
    core.harness()
        .page_index
        .version_info(&page.id)
        .map(|info| info.versions)
}

/// Validates that `id` refers to a currently open ask before starting an update.
pub(crate) fn check_open_ask_for_update(core: &Core, id: &str) -> Result<String, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("ask must be an open ask id".into());
    }
    if super::person_calls::open_call(core, id).is_some() {
        return Ok(id.to_owned());
    }
    if core.harness().questions.is_open(id) {
        return Ok(id.to_owned());
    }
    Err(format!("no open ask {id}"))
}

/// Records that the person replied in chat about open ask `call_id`.
/// Never holds the ask or silences the bell.
pub(crate) fn note_replied(core: &Core, call_id: &str, agent_id: &str) {
    let Some(call) = super::person_calls::open_call(core, call_id) else {
        return;
    };
    let version = primary_page_version(core, &call);
    core.person_calls()
        .note_replied(core, call_id, asker_for_agent(core, agent_id), version);
}

/// Marks open ask `ask_id` as actively being updated by `agent`, holding it off the bell
/// until a new artifact version or ask edit lands (or the agent stops without one).
pub(crate) fn mark_updating(
    core: &Core,
    ask_id: &str,
    agent: CallAsker,
) -> Result<PersonCall, String> {
    if super::person_calls::open_call(core, ask_id).is_none()
        && core.harness().questions.is_open(ask_id)
    {
        escalation::tell_calls(core);
    }
    let version = super::person_calls::open_call(core, ask_id)
        .and_then(|call| primary_page_version(core, &call));
    let call = core
        .person_calls()
        .note_updating(core, ask_id, agent, version)?;
    escalation::tell_phones(core);
    core.harness().questions.boards_changed();
    Ok(call)
}

/// Records that artifact `page_id` got a new version, updating any open asks linked to it,
/// waking snoozed asks, and re-alerting the bell.
pub(crate) fn note_page_updated(
    core: &Core,
    page_id: &str,
    title: &str,
    version: Option<u64>,
    by_agent: Option<&str>,
) {
    if !title.trim().is_empty() {
        let mut state = core.harness().questions.state.locked();
        for question in &mut state.open {
            for page in question.page.iter_mut().chain(&mut question.more_pages) {
                if page.id == page_id {
                    page.title = title.to_owned();
                }
            }
        }
    }
    let by = by_agent
        .filter(|agent| !agent.is_empty())
        .map(|agent| asker_for_agent(core, agent));
    let updated = core
        .person_calls()
        .note_page_updated(core, page_id, title, version, by);
    if !updated.is_empty() {
        escalation::tell_phones(core);
        core.harness().questions.boards_changed();
    }
}

/// Notifies phones and boards when persisted `Updating` asks recover on core restart.
pub(crate) fn notify_updating_recovered(core: &Core, stopped_from_updating: bool) {
    if stopped_from_updating {
        escalation::tell_phones(core);
    }
    core.harness().questions.boards_changed();
}

/// Called when an agent finishes a turn, fails, goes asleep, or closes.
/// Clears `Replied` silently; transitions `Updating` to `StoppedWithoutUpdate` (without waking
/// snoozed asks) and re-alerts the bell unless queued messages, active waits, or busy workers
/// remain for this agent on a normal turn completion.
pub(crate) fn updating_turn_ended(core: &Core, agent_id: &str, force: bool) {
    if !force {
        let now = core.agent_now(agent_id);
        let has_queued = core
            .chats()
            .get(agent_id)
            .is_some_and(|chat| chat.feed.has_queued())
            || core.harness().mailbox.has_waiting(agent_id);
        let waits_on_other_ask = core.agent_vault().has_open_for(agent_id)
            || core.bug_reports().has_open_for(agent_id)
            || super::sign_in_asks::waiting(core, agent_id).is_some()
            || core
                .harness()
                .questions
                .state
                .locked()
                .open
                .iter()
                .any(|q| {
                    q.agent_id == agent_id
                        && q.blocked
                        && !core.person_calls().question_is_updating_by(&q.id, agent_id)
                });
        let still_working = has_queued
            || now.in_background()
            || waits_on_other_ask
            || now.workers_busy(agent_id)
            || super::turn_state::set_a_wake(core, agent_id)
            || core
                .triggers()
                .wait_of(agent_id, sikemux_process::clock::epoch_ms(), |_| None)
                .is_some();
        if still_working {
            return;
        }
    }
    let (any_changed, stopped_from_updating) =
        core.person_calls().note_updater_stopped(core, agent_id);
    if stopped_from_updating {
        escalation::tell_phones(core);
        core.harness().questions.boards_changed();
    } else if any_changed {
        core.harness().questions.boards_changed();
    }
}
