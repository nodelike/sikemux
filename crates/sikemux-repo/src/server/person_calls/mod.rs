//! Calls: every decision put to the person, whatever raised it. Each is asked once and waits
//! until the person answers it; nothing times it out. Every client draws the same card from the
//! device view and answers it with `answerCall`, and the answer reaches whatever raised the call.

mod delivery;
mod log;
mod writer;

pub use delivery::{answer, answer_and_await, HOLD_ALLOW, HOLD_REFUSE};

pub fn is_client_peer(peer: &Peer) -> bool {
    client_of(peer).is_some()
}

use delivery::{after_restart, call_of};
use writer::LogWriter;

use crate::server::changed::ChangedCore;
use crate::server::repo_state::RepoParts;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::attention::AttentionLane;
use sikemux_view::calls::{
    CallAnswer, CallAsker, CallBrief, CallClient, CallEvidence, CallForwarded, CallOption,
    CallOutcome, CallPage, CallPlace, CallResult, CallState, CallUpdateState, CallUpdating,
    CallWhy, CallWork, PersonCall, SnoozeCallParams,
};
use sikemux_view::playbook::GraduationCandidate;
use sikemux_view::teammates::Teammate;
use sikemux_wire::protocol::ErrorKind;

use self::log::{CallLog, Entry};
use super::access::Peer;
use super::activity_log::{ActivityLog, AskOutcome, AttentionMetric};
use super::changed::What;
use super::project_move::{Items, ProjectMove};
use super::{Core, CoreError, CoreResult};

/// How long an answered or closed call stays in the device view.
const SHOWN_AFTER_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_SHOWN_CLOSED: usize = 16;

/// What raised a call, which its answer goes back to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "from", content = "id")]
pub enum Source {
    /// A question an agent put to the person, by the question's id.
    Question(String),
    /// Raised by [`raise`], which hears the answer through its `key`.
    Raised,
    /// Forwarded over the peer link from a teammate's host.
    Forwarded {
        org: String,
        member: String,
        host: String,
        forward_id: String,
    },
}

/// Another question that raised the same decision since, and the agent that asked it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Also {
    pub(super) source: Source,
    agent: String,
}

pub(super) struct Kept {
    pub(super) call: PersonCall,
    pub(super) source: Source,
    /// What else raised the same decision since, each waiting on its answer.
    also: Vec<Also>,
    /// Calls raised with the same key are joined into one.
    key: Option<String>,
    /// The option that lets what it holds run, on a call where one does.
    yes: Option<String>,
    /// When what its yes lets run started, so a restart can't say nothing ran.
    started: Option<u64>,
}

impl Kept {
    /// What raised it, first and since.
    fn sources(&self) -> impl Iterator<Item = &Source> {
        std::iter::once(&self.source).chain(self.also.iter().map(|also| &also.source))
    }

    fn whole(&self) -> Entry {
        Entry::Raised {
            call: Box::new(self.call.clone()),
            source: self.source.clone(),
            also: self.also.clone(),
            key: self.key.clone(),
            yes: self.yes.clone(),
        }
    }
}

/// Calls a restart caught between the person's answer and what came of it.
#[derive(Default)]
pub(super) struct AfterStart {
    /// Calls whose yes was never used, where Sikemux runs what it lets run or counts its one
    /// use: their askers hear it lapsed.
    pub(super) lapsed: Vec<String>,
    /// Calls whose yes had started what it lets run, unseen to its end: their askers hear it may
    /// have run.
    pub(super) interrupted: Vec<String>,
    /// Other calls whose answer may not have reached their askers.
    pub(super) undelivered: Vec<String>,
    /// Open calls saved in `Updating` or `Replied` state before restart.
    pub(super) updating: Vec<String>,
}

/// Every call open, and those settled lately, as their entries left them.
#[derive(Default)]
pub(super) struct Book {
    entries: HashMap<String, Kept>,
}

impl Book {
    fn new() -> Self {
        Self::default()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Kept> {
        self.entries.values()
    }

    fn get(&self, id: &str) -> Option<&Kept> {
        self.entries.get(id)
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Kept> {
        self.entries.get_mut(id)
    }

    fn into_values(self) -> impl Iterator<Item = Kept> {
        self.entries.into_values()
    }
}

pub struct PersonCalls {
    pub(super) book: Mutex<Book>,
    /// What a restart left to do once the core runs, as `PersonCalls::new` found it.
    after_start: Mutex<AfterStart>,
    log: CallLog,
    writer: LogWriter,
    history_cache: Mutex<HashMap<String, Vec<PersonCall>>>,
    /// Counts how long each call waited and who answered it.
    activity: Arc<ActivityLog>,
}

/// A call to put to the person, as [`raise`] takes it.
#[derive(Clone)]
pub struct Raise {
    pub project: String,
    pub asker: CallAsker,
    pub question: String,
    pub context: Option<String>,
    pub options: Vec<CallOption>,
    pub pick: Option<String>,
    pub against: Option<String>,
    pub evidence: Vec<CallEvidence>,
    pub action: Option<String>,
    pub brief: Option<CallBrief>,
    pub place: Option<CallPlace>,
    /// What the call is about, such as one piece of work at one place. Agents that raise a call
    /// with the key of one still open join it.
    pub key: Option<String>,
    /// The option that lets what the call holds run, such as a deploy's yes.
    pub yes: Option<String>,
}

impl Raise {
    fn into_entry(self, id: String, from_person: Option<Teammate>) -> Entry {
        let call = PersonCall {
            id,
            project: self.project,
            can_hand_back: false,
            title: None,
            asker: self.asker,
            joined: Vec::new(),
            about: None,
            from_person,
            from_note: None,
            forwarded: None,
            returned_by: None,
            page: None,
            more_pages: Vec::new(),
            shown_in: Vec::new(),
            link: None,
            tab: None,
            front: None,
            question: self.question,
            headline: String::new(),
            context: self.context,
            assumption: None,
            options: self.options,
            pick: self.pick,
            against: self.against,
            evidence: self.evidence,
            opened: Vec::new(),
            action: self.action,
            brief: self.brief,
            place: self.place,
            multi: false,
            raised_at: epoch_ms(),
            state: CallState::Open,
            snoozed_until: None,
            answer: None,
            outcome: None,
            proof: None,
            lane: AttentionLane::Immediate,
            deck_release_at: None,
            outbound_hold: false,
            work: None,
            task_id: None,
            work_id: None,
            org_project_request: None,
            approval_preview: None,
            updating: None,
            replied_version: None,
            updated_at: None,
        };
        Entry::Raised {
            call: Box::new(call),
            source: Source::Raised,
            also: Vec::new(),
            key: self.key,
            yes: self.yes,
        }
    }
}

/// The open call an agent waits on longest, with how many it waits on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCall {
    pub id: String,
    pub question: String,
    pub waiting_since: u64,
    pub count: usize,
}

pub(super) fn client_of(peer: &Peer) -> Option<CallClient> {
    match peer {
        Peer::App => Some(CallClient::App),
        Peer::Device { id, .. } => Some(CallClient::Device { id: id.clone() }),
        Peer::Local | Peer::Share { .. } => None,
    }
}

pub(super) const NOT_A_CLIENT: &str =
    "only the person answers a call, from Sikemux, its notch or a paired phone";
pub(super) const GONE: &str = "that call no longer waits on you";

fn waits_on(call: &PersonCall, agent_id: &str) -> bool {
    call.asker.agent_id == agent_id || call.joined.iter().any(|asker| asker.agent_id == agent_id)
}

pub(super) fn outcome(result: CallResult) -> CallOutcome {
    CallOutcome {
        result,
        healthy: None,
        roll_back: false,
        why: None,
        at: epoch_ms(),
    }
}

/// What comes of a yes that a restart ended with nothing seen to run on it.
pub(super) fn ended_unused() -> CallOutcome {
    CallOutcome {
        why: Some(CallWhy::Restarted),
        ..outcome(CallResult::NotShipped)
    }
}

/// The start of the key of a call Sikemux raises for chats an account's provider refused.
pub const ACCOUNT_REFUSED: &str = "account-refused:";
/// The start of the key of a call Sikemux raises for an entry waiting on an org's list.
pub const ORG_WAITING: &str = "org-waiting:";
/// The start of the key of a call Sikemux raises for a teammate's first ask request.
pub const TEAMMATE_TRUST: &str = "teammate-trust:";
/// The start of the key of a call Sikemux raises for an artifact, chat, or screenshot shared by a teammate.
pub const TEAMMATE_SHARE: &str = "teammate-share:";
/// The start of the key of a call Sikemux raises for a work request from a teammate.
pub const TEAMMATE_WORK_REQUEST: &str = "teammate-work-request:";
/// The start of the key of a call Sikemux raises for an incoming org project request.
pub const ORG_PROJECT_REQUEST: &str = "org-project-request:";

/// The open calls of `project` raised with a key starting `prefix`, by id, with their keys.
pub fn open_keyed(core: &Core, project: &str, prefix: &str) -> Vec<(String, String)> {
    (core.person_calls().book.locked().iter())
        .filter(|kept| kept.call.project == project && kept.call.state == CallState::Open)
        .filter_map(|kept| Some((kept.call.id.clone(), kept.key.clone()?)))
        .filter(|(_, key)| key.starts_with(prefix))
        .collect()
}

/// All open calls across every project raised with a key starting `prefix`, by id, with their keys.
pub fn open_keyed_all(core: &Core, prefix: &str) -> Vec<(String, String)> {
    (core.person_calls().book.locked().iter())
        .filter(|kept| kept.call.state == CallState::Open)
        .filter_map(|kept| Some((kept.call.id.clone(), kept.key.clone()?)))
        .filter(|(_, key)| key.starts_with(prefix))
        .collect()
}

/// The key the call `id` was raised with.
pub fn key_of(core: &Core, id: &str) -> Option<String> {
    kept(&core.person_calls().book.locked(), id).and_then(|kept| kept.key.clone())
}

pub(super) fn kept<'a>(book: &'a Book, id: &str) -> Option<&'a Kept> {
    book.get(id)
}

pub(super) fn open<'a>(book: &'a Book, id: &str) -> CoreResult<&'a Kept> {
    (kept(book, id))
        .filter(|kept| kept.call.state == CallState::Open)
        .ok_or_else(gone)
}

/// The call was answered or closed already, which a client tells apart from other refusals.
pub(super) fn gone() -> CoreError {
    CoreError::of(ErrorKind::NotPending, GONE)
}

/// What `entry` changes of the calls kept.
fn apply(book: &mut Book, entry: Entry) {
    apply_with(book, entry, true);
}

/// [`apply`], keeping every settled call when not `prune`, as reading a project's whole history
/// does.
fn apply_with(book: &mut Book, entry: Entry, prune: bool) {
    let id = entry.id().to_owned();
    if let Entry::Moved { .. } = entry {
        book.entries.remove(&id);
        return;
    }
    if let Entry::Raised {
        call,
        source,
        also,
        key,
        yes,
    } = entry
    {
        if prune {
            let now = epoch_ms();
            book.entries.retain(|_, kept| {
                kept.call.state == CallState::Open
                    || now.saturating_sub(settled_at(&kept.call)) < SHOWN_AFTER_MS
            });
        }
        book.entries.insert(
            id,
            Kept {
                call: *call,
                source,
                also,
                key,
                yes,
                started: None,
            },
        );
        return;
    }
    let Some(kept) = book.get_mut(&id) else {
        return;
    };
    let call = &mut kept.call;
    match entry {
        Entry::Raised { .. } | Entry::Moved { .. } => {}
        Entry::Joined { asker, source, .. } => {
            let agent = asker.agent_id.clone();
            if !waits_on(call, &agent) {
                call.joined.push(asker);
            }
            kept.also
                .extend(source.map(|source| Also { source, agent }));
        }
        Entry::Left { source, .. } => {
            let agent = match kept.also.iter().position(|also| also.source == source) {
                Some(at) => kept.also.remove(at).agent,
                None if kept.source == source && !kept.also.is_empty() => {
                    let next = kept.also.remove(0);
                    let agent = std::mem::replace(&mut call.asker.agent_id, next.agent.clone());
                    kept.source = next.source;
                    if let Some(at) = call
                        .joined
                        .iter()
                        .position(|asker| asker.agent_id == next.agent)
                    {
                        call.asker = call.joined.remove(at);
                    }
                    agent
                }
                None => return,
            };
            let still =
                kept.also.iter().any(|also| also.agent == agent) || call.asker.agent_id == agent;
            if !still {
                call.joined.retain(|asker| asker.agent_id != agent);
            }
        }
        Entry::Started { at, .. } => kept.started = Some(at),
        Entry::Edited {
            call: mut edited,
            at,
            ..
        } => {
            let kept_pages: HashMap<String, (Option<u64>, Option<u64>)> = call
                .pages()
                .map(|page| (page.id.clone(), (page.version, page.updated_at)))
                .collect();
            for page in edited.page.iter_mut().chain(&mut edited.more_pages) {
                if let Some((version, updated_at)) = kept_pages.get(&page.id) {
                    if page.version.is_none() {
                        page.version = *version;
                    }
                    if page.updated_at.is_none() {
                        page.updated_at = *updated_at;
                    }
                }
            }
            call.title = edited.title;
            call.question = edited.question;
            call.context = edited.context;
            call.against = edited.against;
            call.options = edited.options;
            call.pick = edited.pick;
            call.page = edited.page;
            call.more_pages = edited.more_pages;
            call.link = edited.link;
            call.front = edited.front;
            if edited.task_id.is_some() {
                call.task_id = edited.task_id;
            }
            if edited.work_id.is_some() {
                call.work_id = edited.work_id;
            }
            call.snoozed_until = None;
            if call.state == CallState::Open && (at.is_some() || call.updating.is_some()) {
                let updated_at = at.unwrap_or_else(epoch_ms);
                let agent = call
                    .updating
                    .as_ref()
                    .map(|updating| updating.agent.clone())
                    .unwrap_or_else(|| call.asker.clone());
                call.updated_at = Some(updated_at);
                call.updating = Some(CallUpdating {
                    state: CallUpdateState::Updated,
                    agent,
                    at: updated_at,
                    page_id: call.page.as_ref().map(|page| page.id.clone()),
                    page_title: call.page.as_ref().map(|page| page.title.clone()),
                });
            }
        }
        Entry::Updating {
            updating,
            replied_version,
            updated_at,
            wake_snooze,
            ..
        } => {
            if call.state == CallState::Open {
                if updating.is_none() && replied_version.is_none() && call.updated_at.is_none() {
                    call.replied_version = None;
                }
                call.updating = updating;
                if replied_version.is_some() {
                    call.replied_version = replied_version;
                }
                if updated_at.is_some() {
                    call.updated_at = updated_at;
                }
                if wake_snooze {
                    call.snoozed_until = None;
                }
            }
        }
        Entry::PageUpdated {
            page_id,
            title,
            version,
            by,
            at,
            ..
        } => {
            if call.state == CallState::Open {
                for page in call.page.iter_mut().chain(&mut call.more_pages) {
                    if page.id == page_id {
                        if !title.trim().is_empty() {
                            page.title = title.clone();
                        }
                        if version.is_some() {
                            page.version = version;
                        }
                        page.updated_at = Some(at);
                    }
                }
                let agent = by
                    .or_else(|| {
                        call.updating
                            .as_ref()
                            .map(|updating| updating.agent.clone())
                    })
                    .unwrap_or_else(|| call.asker.clone());
                let page_title = (!title.trim().is_empty()).then_some(title).or_else(|| {
                    call.pages()
                        .find(|page| page.id == page_id)
                        .map(|page| page.title.clone())
                });
                call.updated_at = Some(at);
                call.snoozed_until = None;
                call.updating = Some(CallUpdating {
                    state: CallUpdateState::Updated,
                    agent,
                    at,
                    page_id: Some(page_id),
                    page_title,
                });
            }
        }
        Entry::Snoozed { until, .. } => {
            if call.state == CallState::Open {
                call.snoozed_until = until;
            }
        }
        Entry::Forwarded { forwarded, .. } => {
            if call.state == CallState::Open {
                call.forwarded = Some(forwarded);
                call.returned_by = None;
                call.snoozed_until = None;
            }
        }
        Entry::Reclaimed { .. } => {
            if call.state == CallState::Open {
                call.forwarded = None;
            }
        }
        Entry::Returned { by, .. } => {
            if call.state == CallState::Open {
                call.forwarded = None;
                call.returned_by = Some(by);
                call.snoozed_until = None;
            }
        }
        Entry::Answered { answer, .. } => {
            call.state = CallState::Answered;
            call.snoozed_until = None;
            call.forwarded = None;
            call.updating = None;
            call.answer = Some(answer);
        }
        Entry::Reopened { .. } => {
            call.state = CallState::Open;
            call.snoozed_until = None;
            call.updating = None;
            call.answer = None;
            call.outcome = None;
            kept.started = None;
        }
        Entry::Came { outcome, .. } => {
            if call.state == CallState::Open {
                call.state = CallState::Closed;
            }
            call.snoozed_until = None;
            call.forwarded = None;
            call.updating = None;
            call.outcome = Some(outcome);
        }
    }
}

fn page_identity(page: &CallPage) -> (&str, &str) {
    (&page.id, &page.title)
}

fn waits_on_person_at(call: &PersonCall, now: u64) -> bool {
    call.state == CallState::Open
        && !is_snoozed(call, now)
        && !call.is_forwarded()
        && !call.is_updating()
}

/// Whether `now` asks something other than what the open `call` shows.
fn edited(call: &PersonCall, now: &PersonCall) -> bool {
    let call_pages: Vec<(&str, &str)> = call.pages().map(page_identity).collect();
    let now_pages: Vec<(&str, &str)> = now.pages().map(page_identity).collect();
    (
        &call.title,
        &call.question,
        &call.context,
        &call.against,
        &call.options,
        &call.pick,
        call_pages,
        &call.link,
        &call.front,
    ) != (
        &now.title,
        &now.question,
        &now.context,
        &now.against,
        &now.options,
        &now.pick,
        now_pages,
        &now.link,
        &now.front,
    )
}

/// What `entry` closes of a call still open, as the usage report counts it: who
/// answered it and how long it waited.
fn closing(book: &Book, entry: &Entry) -> Option<(Option<CallClient>, u64)> {
    let call = &kept(book, entry.id())?.call;
    if call.state != CallState::Open {
        return None;
    }
    match entry {
        Entry::Answered { answer, .. } => Some((Some(answer.by.clone()), answer.waited_ms)),
        Entry::Came { outcome, .. } => Some((None, outcome.at.saturating_sub(call.raised_at))),
        _ => None,
    }
}

fn ask_outcome_of(book: &Book, entry: &Entry) -> Option<AskOutcome> {
    let call = &kept(book, entry.id())?.call;
    if call.state != CallState::Open {
        return None;
    }
    let outcome = match entry {
        Entry::Answered { answer, .. } => {
            let first_id = call
                .pick
                .as_deref()
                .or_else(|| call.options.first().map(|option| option.id.as_str()));
            if let Some(option) = answer.option.as_deref() {
                if first_id == Some(option) {
                    AskOutcome::PickedFirst
                } else {
                    AskOutcome::PickedOther
                }
            } else if !answer.options.is_empty() {
                if answer.options.len() == 1
                    && first_id == answer.options.first().map(String::as_str)
                {
                    AskOutcome::PickedFirst
                } else {
                    AskOutcome::PickedOther
                }
            } else {
                AskOutcome::CustomReply
            }
        }
        Entry::Came { outcome, .. } if outcome.result == CallResult::Withdrawn => {
            AskOutcome::Withdrawn
        }
        Entry::Snoozed { until: Some(_), .. } => AskOutcome::Snoozed,
        _ => return None,
    };
    Some(outcome)
}

/// Entries that write each of the project's open calls down again whole.
fn still_open(book: &Book, project: &str) -> Vec<Entry> {
    book.iter()
        .filter(|kept| kept.call.project == project && kept.call.state == CallState::Open)
        .map(Kept::whole)
        .collect()
}

impl PersonCalls {
    /// Takes up the calls the files kept. One raised by an action held before the core started,
    /// or by a question `question_open` no longer knows, closes unanswered.
    pub fn new(
        data_dir: Option<&Path>,
        activity: Arc<ActivityLog>,
        question_open: impl Fn(&str) -> bool,
    ) -> Self {
        let log = CallLog::new(data_dir);
        let mut book = Book::new();
        for entries in log.read_all() {
            let mut own = Book::new();
            for entry in entries {
                apply(&mut own, entry);
            }
            for kept in own.into_values() {
                let id = kept.call.id.clone();
                // A core that stopped while a call moved left it in both projects' files.
                if book.get(&id).is_some() {
                    let moved = Entry::Moved { id, at: epoch_ms() };
                    let project = &kept.call.project;
                    if let Err(error) = log.append(project, &moved, false, Vec::new) {
                        eprintln!("sikemux core: a call was not written down: {error}");
                    }
                    continue;
                }
                book.entries.insert(id, kept);
            }
        }
        let now = epoch_ms();
        let mut after_start = AfterStart::default();
        let mut closing = Vec::new();
        for kept in book
            .iter()
            .filter(|kept| kept.call.state == CallState::Open)
        {
            let id = kept.call.id.clone();
            let dead = match &kept.source {
                Source::Question(question) => !question_open(question),
                Source::Raised | Source::Forwarded { .. } => false,
            };
            if dead {
                let outcome = outcome(CallResult::Withdrawn);
                closing.push(Entry::Came { id, outcome });
            } else {
                if kept.call.snoozed_until.is_some_and(|until| until <= now) {
                    closing.push(Entry::Snoozed {
                        id: id.clone(),
                        until: None,
                        at: now,
                    });
                }
                if matches!(
                    kept.call.updating.as_ref().map(|u| u.state),
                    Some(CallUpdateState::Updating | CallUpdateState::Replied)
                ) {
                    after_start.updating.push(id);
                }
            }
        }
        for kept in book.iter() {
            let id = kept.call.id.clone();
            let ended =
                |started: u64| (kept.call.outcome.as_ref()).is_some_and(|came| came.at > started);
            if kept.started.is_some_and(|started| !ended(started)) {
                let mut outcome = outcome(CallResult::MayHaveRun);
                outcome.why = Some(CallWhy::Restarted);
                after_start.interrupted.push(id.clone());
                closing.push(Entry::Came { id, outcome });
                continue;
            }
            if kept.call.state != CallState::Answered || kept.call.outcome.is_some() {
                continue;
            }
            let picked = (kept.call.answer.as_ref()).and_then(|answer| answer.option.as_deref());
            let yes = kept.yes.is_some() && picked.is_some() && kept.yes.as_deref() == picked;
            if !yes {
                after_start.undelivered.push(id);
                continue;
            }
            after_start.lapsed.push(id.clone());
            let outcome = ended_unused();
            closing.push(Entry::Came { id, outcome });
        }
        for entry in closing {
            if let Some(project) = kept(&book, entry.id()).map(|kept| kept.call.project.clone()) {
                if let Err(error) =
                    log.append(&project, &entry, false, || still_open(&book, &project))
                {
                    eprintln!("sikemux core: a call was not written down: {error}");
                }
            }
            apply(&mut book, entry);
        }
        let writer = LogWriter::start(log.clone());
        Self {
            book: Mutex::new(book),
            after_start: Mutex::new(after_start),
            log,
            writer,
            history_cache: Mutex::default(),
            activity,
        }
    }

    /// Moves the calls of a merged project, those open and those settled lately, into the other's
    /// file. A call is written there before it leaves its own, so none is lost on the way.
    pub fn move_project(&self, moving: &ProjectMove, items: &mut Items) {
        let mut book = self.book.locked();
        let ids: Vec<String> = (book.iter())
            .filter(|kept| moving.takes(items, &kept.call.project, &kept.call.id))
            .map(|kept| kept.call.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        for id in ids {
            let into_open = still_open(&book, &moving.into.folder);
            let Some(kept) = book.get_mut(&id) else {
                continue;
            };
            let call = &mut kept.call;
            call.project.clone_from(&moving.into.folder);
            call.task_id = call.task_id.map(|card| moving.card(card));
            if let Some(card) =
                (call.work_id.as_deref()).and_then(|work| work.strip_prefix('#')?.parse().ok())
            {
                call.work_id = Some(format!("#{}", moving.card(card)));
            }
            let (whole, started) = (kept.whole(), kept.started);
            let into = &moving.into.folder;
            self.writer.enqueue(into.clone(), whole, into_open);
            if let Some(at) = started {
                let started = Entry::Started { id: id.clone(), at };
                let into_open = still_open(&book, into);
                self.writer.enqueue(into.clone(), started, into_open);
            }
            let left = Entry::Moved { id, at: epoch_ms() };
            let from_open = still_open(&book, &moving.from.folder);
            (self.writer).enqueue(moving.from.folder.clone(), left, from_open);
        }
        let mut histories = self.history_cache.locked();
        histories.remove(&moving.from.folder);
        histories.remove(&moving.into.folder);
        drop(histories);
        drop(book);
        self.writer.flush();
    }

    fn entry_project(book: &Book, entry: &Entry) -> Option<String> {
        match entry {
            Entry::Raised { call, .. } => Some(call.project.clone()),
            entry => kept(book, entry.id()).map(|kept| kept.call.project.clone()),
        }
    }

    fn note_closed(&self, closes: Option<(Option<CallClient>, u64)>) {
        if let Some((by, waited)) = closes {
            let waited = Duration::from_millis(waited);
            match by {
                Some(CallClient::App) => self.activity.call_closed("ask", Some(&Peer::App), waited),
                Some(CallClient::Device { id }) => {
                    let peer = Peer::device("cloud", id);
                    self.activity.call_closed("ask", Some(&peer), waited);
                }
                Some(CallClient::Chat) => self.activity.call_answered_in_chat("ask", waited),
                Some(CallClient::Teammate { .. }) => self.activity.call_closed("ask", None, waited),
                Some(CallClient::Unknown) | None => self.activity.call_closed("ask", None, waited),
            }
        }
    }

    fn note_outcome(&self, harness: &str, outcome: Option<AskOutcome>, had_choices: bool) {
        if let Some(outcome) = outcome {
            self.activity.ask_outcome("ask", outcome);
            match outcome {
                AskOutcome::Withdrawn => self.activity.record_ask_withdrawn(harness),
                AskOutcome::PickedFirst if had_choices => {
                    self.activity.record_ask_taste(harness, true);
                }
                AskOutcome::PickedOther | AskOutcome::CustomReply if had_choices => {
                    self.activity.record_ask_taste(harness, false);
                }
                _ => {}
            }
        }
    }

    fn entry_harness(book: &Book, entry: &Entry) -> String {
        let cli = match entry {
            Entry::Raised { call, .. } => Some(call.asker.cli.as_str()),
            _ => kept(book, entry.id()).map(|k| k.call.asker.cli.as_str()),
        };
        cli.map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or("unknown")
            .to_owned()
    }

    pub(super) fn note_push_action_tapped(&self) {
        self.activity
            .attention_event(AttentionMetric::PushActionTapped);
    }

    /// Writes `entry` down in its project's file via the serialized writer and applies it
    /// without doing disk I/O while holding `book`.
    pub(super) fn write(&self, book: &mut Book, entry: Entry) {
        let Some(project) = Self::entry_project(book, &entry) else {
            return;
        };
        let open_entries = still_open(book, &project);
        let closes = closing(book, &entry);
        let ask_outcome = ask_outcome_of(book, &entry);
        let harness = Self::entry_harness(book, &entry);
        let raised = matches!(entry, Entry::Raised { .. });
        let had_choices = kept(book, entry.id()).is_some_and(|k| !k.call.options.is_empty());
        self.history_cache.locked().remove(&project);
        self.writer.enqueue(project, entry.clone(), open_entries);
        apply(book, entry);
        if raised {
            self.activity.record_ask_opened(&harness);
        }
        self.note_closed(closes);
        self.note_outcome(&harness, ask_outcome, had_choices);
    }

    /// Writes `entry` durably to disk via the serialized writer WITHOUT holding `self.book`.
    fn append_sure_off_lock(
        &self,
        project: String,
        entry: Entry,
        open_entries: Vec<Entry>,
    ) -> Result<(), String> {
        self.history_cache.locked().remove(&project);
        self.writer
            .append_sure(&self.log, project, entry, open_entries)
            .map_err(|error| format!("Sikemux could not record it, so nothing ran: {error}"))
    }

    fn apply_recorded(&self, book: &mut Book, entry: Entry) {
        let closes = closing(book, &entry);
        let ask_outcome = ask_outcome_of(book, &entry);
        let harness = Self::entry_harness(book, &entry);
        let raised = matches!(entry, Entry::Raised { .. });
        let had_choices = kept(book, entry.id()).is_some_and(|k| !k.call.options.is_empty());
        apply(book, entry);
        if raised {
            self.activity.record_ask_opened(&harness);
        }
        self.note_closed(closes);
        self.note_outcome(&harness, ask_outcome, had_choices);
    }

    pub(super) fn changed(&self, core: &Core) {
        core.changed(What::View);
    }

    pub(super) fn changed_now(&self, core: &Core) {
        core.changed(What::ViewNow);
    }

    /// Every call the device view shows: those still open, oldest first, then those answered or
    /// closed lately, newest first.
    pub fn shown(&self) -> Vec<PersonCall> {
        let now = epoch_ms();
        let book = self.book.locked();
        let mut open: Vec<PersonCall> = (book.iter())
            .filter(|kept| kept.call.state == CallState::Open)
            .map(|kept| {
                let mut call = kept.call.clone();
                call.snoozed_until = snoozed_until_at(&call, now);
                call
            })
            .collect();
        sikemux_base::sort::by_key(&mut open, |call| call.raised_at);
        let mut closed: Vec<PersonCall> = (book.iter())
            .filter(|kept| kept.call.state != CallState::Open)
            .filter(|kept| now.saturating_sub(settled_at(&kept.call)) < SHOWN_AFTER_MS)
            .map(|kept| kept.call.clone())
            .collect();
        sikemux_base::sort::by_key(&mut closed, |call| std::cmp::Reverse(settled_at(call)));
        closed.truncate(MAX_SHOWN_CLOSED);
        open.into_iter().chain(closed).collect()
    }

    /// The open call `agent_id` has waited on longest, and how many it waits on; a look call
    /// or a snoozed call waits on nothing active.
    pub fn of_agent(&self, agent_id: &str) -> Option<AgentCall> {
        let now = epoch_ms();
        let book = self.book.locked();
        let open: Vec<&PersonCall> = (book.iter())
            .map(|kept| &kept.call)
            .filter(|call| waits_on_person_at(call, now) && waits_on(call, agent_id))
            .collect();
        let top = open.iter().min_by_key(|call| call.raised_at)?;
        Some(AgentCall {
            id: top.id.clone(),
            question: sikemux_fold::first_words(&top.question),
            waiting_since: top.raised_at,
            count: open.len(),
        })
    }

    /// When the open call raised or joined by `source` resurfaces, if it is currently snoozed.
    pub fn source_snoozed_until(&self, source: &Source) -> Option<u64> {
        let now = epoch_ms();
        (self.book.locked().iter())
            .find(|kept| kept.call.state == CallState::Open && raised_by(kept, source))
            .and_then(|kept| snoozed_until_at(&kept.call, now))
    }

    pub fn question_snoozed_until(&self, id: &str) -> Option<u64> {
        self.source_snoozed_until(&Source::Question(id.to_owned()))
    }

    /// Whether the open call for `question_id` currently waits on the person
    /// (open, not snoozed, not forwarded, and not held by an updating agent).
    pub fn question_waits_on_person(&self, id: &str) -> bool {
        let now = epoch_ms();
        let source = Source::Question(id.to_owned());
        match (self.book.locked().iter())
            .find(|kept| kept.call.state == CallState::Open && raised_by(kept, &source))
        {
            Some(kept) => waits_on_person_at(&kept.call, now),
            None => true,
        }
    }

    /// Whether the open call for `question_id` currently has a `Replied` or `Updating` marker
    /// owned by `agent_id`.
    pub fn question_is_updating_by(&self, id: &str, agent_id: &str) -> bool {
        let source = Source::Question(id.to_owned());
        self.book
            .locked()
            .iter()
            .find(|kept| kept.call.state == CallState::Open && raised_by(kept, &source))
            .is_some_and(|kept| {
                kept.call.updating.as_ref().is_some_and(|updating| {
                    updating.agent.agent_id == agent_id
                        && matches!(
                            updating.state,
                            CallUpdateState::Replied | CallUpdateState::Updating
                        )
                })
            })
    }

    /// Records that the person replied to open ask `call_id` in chat.
    /// Never holds the ask; if already `Updating`, preserves `Updating`.
    pub fn note_replied(
        &self,
        core: &Core,
        call_id: &str,
        agent: CallAsker,
        page_version: Option<u64>,
    ) -> bool {
        let at = epoch_ms();
        let mut book = self.book.locked();
        let Some(kept) = book
            .get(call_id)
            .filter(|kept| kept.call.state == CallState::Open)
        else {
            return false;
        };
        if kept.call.is_updating() {
            return false;
        }
        let page_id = kept.call.page.as_ref().map(|page| page.id.clone());
        let page_title = kept.call.page.as_ref().map(|page| page.title.clone());
        let entry = Entry::Updating {
            id: call_id.to_owned(),
            updating: Some(CallUpdating {
                state: CallUpdateState::Replied,
                agent,
                at,
                page_id,
                page_title,
            }),
            replied_version: page_version,
            updated_at: None,
            wake_snooze: false,
            at,
        };
        self.write(&mut book, entry);
        drop(book);
        self.changed(core);
        true
    }

    /// Marks open ask `call_id` as actively being updated by `agent`, holding it off the bell.
    pub fn note_updating(
        &self,
        core: &Core,
        call_id: &str,
        agent: CallAsker,
        page_version: Option<u64>,
    ) -> Result<PersonCall, String> {
        let at = epoch_ms();
        let mut book = self.book.locked();
        let Some(kept) = book
            .get(call_id)
            .filter(|kept| kept.call.state == CallState::Open)
        else {
            return Err(format!("no open ask {call_id}"));
        };
        let page_id = kept.call.page.as_ref().map(|page| page.id.clone());
        let page_title = kept.call.page.as_ref().map(|page| page.title.clone());
        let replied_version = kept.call.replied_version.or(page_version);
        let entry = Entry::Updating {
            id: call_id.to_owned(),
            updating: Some(CallUpdating {
                state: CallUpdateState::Updating,
                agent,
                at,
                page_id,
                page_title,
            }),
            replied_version,
            updated_at: None,
            wake_snooze: false,
            at,
        };
        self.write(&mut book, entry);
        let updated = book
            .get(call_id)
            .map(|kept| kept.call.clone())
            .ok_or_else(|| format!("no open ask {call_id}"))?;
        drop(book);
        self.changed_now(core);
        Ok(updated)
    }

    /// Marks every open ask linked to `page_id` as updated with the new artifact version.
    pub fn note_page_updated(
        &self,
        core: &Core,
        page_id: &str,
        title: &str,
        version: Option<u64>,
        by: Option<CallAsker>,
    ) -> Vec<PersonCall> {
        let at = epoch_ms();
        let mut book = self.book.locked();
        let ids: Vec<String> = book
            .iter()
            .filter(|kept| {
                kept.call.state == CallState::Open
                    && kept.call.pages().any(|page| page.id == page_id)
            })
            .map(|kept| kept.call.id.clone())
            .collect();
        if ids.is_empty() {
            return Vec::new();
        }
        let mut updated = Vec::with_capacity(ids.len());
        for id in ids {
            let entry = Entry::PageUpdated {
                id: id.clone(),
                page_id: page_id.to_owned(),
                title: title.to_owned(),
                version,
                by: by.clone(),
                at,
            };
            self.write(&mut book, entry);
            if let Some(kept) = book.get(&id) {
                updated.push(kept.call.clone());
            }
        }
        drop(book);
        self.changed_now(core);
        updated
    }

    /// Transitions open asks tracked by `agent_id` when that agent finishes its turn or stops:
    /// `Replied` clears silently; `Updating` becomes `StoppedWithoutUpdate` (without waking snooze).
    /// Returns `(any_changed, any_stopped_from_updating)`.
    pub fn note_updater_stopped(&self, core: &Core, agent_id: &str) -> (bool, bool) {
        let at = epoch_ms();
        let mut book = self.book.locked();
        let pending: Vec<(String, CallUpdating)> = book
            .iter()
            .filter(|kept| kept.call.state == CallState::Open)
            .filter_map(|kept| {
                let updating = kept.call.updating.as_ref()?;
                if updating.agent.agent_id != agent_id {
                    return None;
                }
                matches!(
                    updating.state,
                    CallUpdateState::Replied | CallUpdateState::Updating
                )
                .then(|| (kept.call.id.clone(), updating.clone()))
            })
            .collect();
        if pending.is_empty() {
            return (false, false);
        }
        let mut stopped_from_updating = false;
        for (id, updating) in pending {
            let next = match updating.state {
                CallUpdateState::Replied => None,
                CallUpdateState::Updating => {
                    stopped_from_updating = true;
                    Some(CallUpdating {
                        state: CallUpdateState::StoppedWithoutUpdate,
                        agent: updating.agent,
                        at,
                        page_id: updating.page_id,
                        page_title: updating.page_title,
                    })
                }
                _ => continue,
            };
            let entry = Entry::Updating {
                id,
                updating: next,
                replied_version: None,
                updated_at: None,
                wake_snooze: false,
                at,
            };
            self.write(&mut book, entry);
        }
        drop(book);
        if stopped_from_updating {
            self.changed_now(core);
        } else {
            self.changed(core);
        }
        (true, stopped_from_updating)
    }

    /// On core restart, transitions persisted `Updating` calls whose agent is no longer running
    /// to `StoppedWithoutUpdate` (preserving snooze), and clears stale `Replied` markers.
    /// Returns `(any_changed, any_stopped_from_updating)`.
    pub fn recover_updating_after_restart(
        &self,
        is_running: impl Fn(&str) -> bool,
    ) -> (bool, bool) {
        let at = epoch_ms();
        let mut book = self.book.locked();
        let stale: Vec<(String, CallUpdating)> = book
            .iter()
            .filter(|kept| kept.call.state == CallState::Open)
            .filter_map(|kept| {
                let updating = kept.call.updating.as_ref()?;
                if !matches!(
                    updating.state,
                    CallUpdateState::Updating | CallUpdateState::Replied
                ) || is_running(&updating.agent.agent_id)
                {
                    return None;
                }
                Some((kept.call.id.clone(), updating.clone()))
            })
            .collect();
        if stale.is_empty() {
            return (false, false);
        }
        let mut stopped_from_updating = false;
        for (id, updating) in stale {
            let next = match updating.state {
                CallUpdateState::Updating => {
                    stopped_from_updating = true;
                    Some(CallUpdating {
                        state: CallUpdateState::StoppedWithoutUpdate,
                        agent: updating.agent,
                        at,
                        page_id: updating.page_id,
                        page_title: updating.page_title,
                    })
                }
                CallUpdateState::Replied => None,
                _ => continue,
            };
            let entry = Entry::Updating {
                id,
                updating: next,
                replied_version: None,
                updated_at: None,
                wake_snooze: false,
                at,
            };
            self.write(&mut book, entry);
        }
        (true, stopped_from_updating)
    }

    pub fn known_ids(&self) -> HashSet<String> {
        self.book.locked().entries.keys().cloned().collect()
    }

    /// The first call of `project` that `matches`, open or not.
    pub fn find(&self, project: &str, matches: impl Fn(&PersonCall) -> bool) -> Option<PersonCall> {
        (self.book.locked().iter())
            .map(|kept| &kept.call)
            .find(|call| call.project == project && matches(call))
            .cloned()
    }

    /// Puts the calls `owns` names among `wanted` to the person, and closes the open calls it
    /// names that are no longer wanted. A call already raised keeps what it was raised with, and
    /// one closed unanswered opens again.
    fn sync(&self, core: &Core, owns: impl Fn(&Source) -> bool, wanted: Vec<Wanted>) {
        let mut entries = Vec::new();
        let mut book = self.book.locked();
        let is_wanted = |source: &Source| wanted.iter().any(|wanted| wanted.source == *source);
        for kept in book.iter() {
            if kept.call.state != CallState::Open || !owns(&kept.source) {
                continue;
            }
            let id = kept.call.id.clone();
            let sources = kept.sources();
            let (live, gone): (Vec<&Source>, Vec<&Source>) =
                sources.partition(|source| is_wanted(source));
            if live.is_empty() {
                let outcome = outcome(CallResult::Withdrawn);
                entries.push(Entry::Came { id, outcome });
                continue;
            }
            for source in gone {
                let source = source.clone();
                let at = epoch_ms();
                entries.push(Entry::Left {
                    id: id.clone(),
                    source,
                    at,
                });
            }
        }
        for Wanted {
            source,
            call,
            key,
            yes,
        } in wanted
        {
            let same = |kept: &&Kept| {
                kept.call.state == CallState::Open
                    && matches!(kept.source, Source::Question(_))
                    && matches!(source, Source::Question(_))
                    && kept.call.multi == call.multi
                    && same_decision(&kept.call, &call)
            };
            match book.iter().find(|kept| raised_by(kept, &source)) {
                Some(kept) if kept.call.state == CallState::Closed => {
                    let id = kept.call.id.clone();
                    entries.push(Entry::Reopened { id, at: epoch_ms() });
                }
                Some(kept) if kept.source == source && edited(&kept.call, &call) => {
                    entries.push(Entry::Edited {
                        id: kept.call.id.clone(),
                        call: Box::new(call),
                        at: Some(epoch_ms()),
                    });
                }
                Some(_) => {}
                None => match book.iter().find(same) {
                    Some(kept) => entries.push(Entry::Joined {
                        id: kept.call.id.clone(),
                        asker: call.asker.clone(),
                        source: Some(source),
                        at: epoch_ms(),
                    }),
                    None => entries.push(Entry::Raised {
                        call: Box::new(call),
                        source,
                        also: Vec::new(),
                        key,
                        yes,
                    }),
                },
            }
        }
        let moved = !entries.is_empty();
        let mut newly_raised = Vec::new();
        let mut cancelled_forwarded = Vec::new();
        let mut withdrawn_calls = Vec::new();
        for entry in entries {
            if let Entry::Raised { call, .. } = &entry {
                newly_raised.push((**call).clone());
            }
            if let Entry::Came { id, outcome } = &entry {
                if let Some(k) = kept(&book, id) {
                    if let Some(fwd) = k.call.forwarded.clone() {
                        cancelled_forwarded.push((fwd.org, fwd.to.member, id.clone()));
                    }
                    if outcome.result == CallResult::Withdrawn && k.call.state == CallState::Open {
                        withdrawn_calls.push(k.call.clone());
                    }
                }
            }
            self.write(&mut book, entry);
        }
        drop(book);
        let now_settled = epoch_ms();
        for call in &withdrawn_calls {
            let work_id = call
                .work_id
                .as_deref()
                .and_then(|raw| raw.trim().trim_start_matches('#').parse::<u64>().ok());
            let harness = (!call.asker.cli.trim().is_empty()).then_some(call.asker.cli.as_str());
            let waited_ms = now_settled.saturating_sub(call.raised_at);
            (core.repo_above().ask_settled)(
                core,
                &call.id,
                work_id,
                harness,
                waited_ms,
                true,
                None,
                !call.options.is_empty(),
                None,
                &call.asker.agent_id,
            );
        }
        if let Some(arc) = core.arc() {
            for (org, member, id) in cancelled_forwarded {
                (core.repo_above().peer_cancel_forwarded_ask)(&arc, org, member, id);
            }
        }
        if !newly_raised.is_empty() {
            let now = epoch_ms();
            let taste_today = taste_answered_today(core, now);
            for call in &newly_raised {
                core.attention().note_if_batched(call, taste_today, now);
            }
        }
        if moved {
            self.changed(core);
        }
    }

    pub(super) fn id_of(&self, source: &Source) -> Option<String> {
        (self.book.locked().iter())
            .find(|kept| raised_by(kept, source) && kept.call.state == CallState::Open)
            .map(|kept| kept.call.id.clone())
    }

    /// The questions waiting on the call `id`: the one that raised it, then those that joined.
    pub fn questions_of(&self, id: &str) -> Vec<String> {
        let book = self.book.locked();
        let Some(kept) = kept(&book, id) else {
            return Vec::new();
        };
        kept.sources()
            .filter_map(|source| match source {
                Source::Question(id) => Some(id.clone()),
                Source::Raised | Source::Forwarded { .. } => None,
            })
            .collect()
    }

    /// Whether `id` is backed by questions and every one of them has already closed.
    pub(super) fn all_questions_closed(&self, core: &Core, id: &str) -> bool {
        let ids: Vec<String> = {
            let book = self.book.locked();
            let Some(kept) = kept(&book, id) else {
                return false;
            };
            if !matches!(kept.source, Source::Question(_)) {
                return false;
            }
            kept.sources()
                .filter_map(|source| match source {
                    Source::Question(id) => Some(id.clone()),
                    Source::Raised | Source::Forwarded { .. } => None,
                })
                .collect()
        };
        !ids.is_empty()
            && ids
                .iter()
                .all(|id| !(core.repo_above().questions_is_open)(core, id))
    }

    /// Takes the person's answer to the open call `id`, which waits for what came of it.
    pub(super) fn take_answer(
        &self,
        id: &str,
        answer: CallAnswer,
    ) -> CoreResult<(PersonCall, Source)> {
        let answered = Entry::Answered {
            id: id.to_owned(),
            answer,
        };
        let mut book = self.book.locked();
        open(&book, id)?;
        self.write(&mut book, answered);
        let kept = kept(&book, id).ok_or(GONE)?;
        Ok((kept.call.clone(), kept.source.clone()))
    }

    /// The answer could not reach what raised the call, so it waits on the person again.
    pub(super) fn reopen(&self, id: &str) {
        let mut book = self.book.locked();
        self.write(
            &mut book,
            Entry::Reopened {
                id: id.to_owned(),
                at: epoch_ms(),
            },
        );
    }

    /// Removes an already-delivered source from `id` before reopening on partial delivery failure.
    pub(super) fn leave_source(&self, id: &str, source: Source) {
        let mut book = self.book.locked();
        self.write(
            &mut book,
            Entry::Left {
                id: id.to_owned(),
                source,
                at: epoch_ms(),
            },
        );
    }

    pub(super) fn settle(&self, id: &str, result: CallResult) {
        let mut book = self.book.locked();
        self.write(
            &mut book,
            Entry::Came {
                id: id.to_owned(),
                outcome: outcome(result),
            },
        );
    }
}

/// Whether `source` raised the call, first or since.
pub(super) fn raised_by(kept: &Kept, source: &Source) -> bool {
    kept.sources().any(|raised| raised == source)
}

/// Whether two calls put the same decision: the same kind, in the same project, asking the same
/// thing with the same options, and both askers waiting or both going on, since letting an
/// assumption stand answers only an asker that goes on.
fn same_decision(one: &PersonCall, other: &PersonCall) -> bool {
    if one.tab.is_some() || other.tab.is_some() || one.action.is_some() || other.action.is_some() {
        return false;
    }
    let plain = |text: &str| {
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        words.trim_end_matches(['?', '.', '!']).to_lowercase()
    };
    let options = |call: &PersonCall| -> Vec<(String, Option<String>)> {
        call.options
            .iter()
            .map(|option| (plain(&option.label), option.detail.as_deref().map(plain)))
            .collect()
    };
    let one_pages: Vec<(&str, &str)> = one.pages().map(page_identity).collect();
    let other_pages: Vec<(&str, &str)> = other.pages().map(page_identity).collect();
    one.project == other.project
        && plain(&one.question) == plain(&other.question)
        && options(one) == options(other)
        && one.assumption.is_some() == other.assumption.is_some()
        && one_pages == other_pages
        && one.link == other.link
        && one.context.as_deref().map(plain) == other.context.as_deref().map(plain)
        && one.against.as_deref().map(plain) == other.against.as_deref().map(plain)
}

fn settled_at(call: &PersonCall) -> u64 {
    (call.outcome.as_ref().map(|outcome| outcome.at))
        .or(call.answer.as_ref().map(|answer| answer.at))
        .unwrap_or(call.raised_at)
}

/// Puts a call to the person, or joins `raise.asker` to the open call of the project with the
/// same key. Answers the call's id, or why a production call could not be raised.
pub fn raise(core: &Core, raise: Raise) -> Result<String, String> {
    raise_inner(core, raise, None)
}

/// Like [`raise`], attributing the card to a teammate (`from_person`) so Story Deck surfaces it
/// cleanly even when `raise.asker.agent_id` is empty.
pub fn raise_with_from_person(
    core: &Core,
    raise: Raise,
    from_person: Teammate,
) -> Result<String, String> {
    raise_inner(core, raise, Some(from_person))
}

fn raise_inner(core: &Core, raise: Raise, from_person: Option<Teammate>) -> Result<String, String> {
    let calls = core.person_calls();
    let (id, newly_raised) = {
        let mut book = calls.book.locked();
        let same = book.iter().find(|kept| {
            kept.call.state == CallState::Open
                && kept.call.project == raise.project
                && kept.key.is_some()
                && kept.key == raise.key
        });
        match same.map(|kept| kept.call.id.clone()) {
            Some(id) => {
                let asker = raise.asker;
                let joined = Entry::Joined {
                    id: id.clone(),
                    asker,
                    source: None,
                    at: epoch_ms(),
                };
                calls.write(&mut book, joined);
                (id, None)
            }
            None => {
                let id = uuid::Uuid::new_v4().simple().to_string();
                let raised = raise.into_entry(id.clone(), from_person);
                let call = match &raised {
                    Entry::Raised { call, .. } => Some((**call).clone()),
                    _ => None,
                };
                calls.write(&mut book, raised);
                (id, call)
            }
        }
    };
    if let Some(call) = newly_raised {
        let now = epoch_ms();
        let taste_today = taste_answered_today(core, now);
        core.attention().note_if_batched(&call, taste_today, now);
    }
    calls.changed(core);
    Ok(id)
}

/// Puts a call the person is only told of, already settled with `outcome`. It never waits on them.
pub fn told(core: &Core, raise: Raise, outcome: CallOutcome) -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let raised = raise.into_entry(id.clone(), None);
    {
        let mut book = core.person_calls().book.locked();
        core.person_calls().write(&mut book, raised);
        core.person_calls().write(
            &mut book,
            Entry::Came {
                id: id.clone(),
                outcome,
            },
        );
    }
    core.person_calls().changed(core);
    id
}

/// Says what came of an answered call.
pub fn set_outcome(core: &Core, id: &str, outcome: CallOutcome) {
    let mut book = core.person_calls().book.locked();
    if kept(&book, id).is_some() {
        core.person_calls().write(
            &mut book,
            Entry::Came {
                id: id.to_owned(),
                outcome,
            },
        );
        drop(book);
        core.person_calls().changed(core);
    }
}

/// What should be put to the person now: what raised it, the call, and the key it is found by.
pub struct Wanted {
    pub source: Source,
    pub call: PersonCall,
    pub key: Option<String>,
    /// The option that lets what it holds run, on a call where one does.
    pub yes: Option<String>,
}

/// The questions now put to the person, as calls.
pub fn sync_questions(core: &Core, wanted: Vec<Wanted>) {
    (core.person_calls()).sync(core, |source| matches!(source, Source::Question(_)), wanted);
}

impl PersonCalls {
    /// Marks the call `id` started when its answer is the yes that runs what it holds now, as an
    /// approval's plugin call runs with the answer.
    pub(super) fn starting_on_yes(&self, id: &str) -> Result<(), String> {
        let pending = {
            let book = self.book.locked();
            let Some(kept) = kept(&book, id) else {
                return Ok(());
            };
            let picked = (kept.call.answer.as_ref()).and_then(|answer| answer.option.as_deref());
            let now = kept.yes.is_some() && picked.is_some() && kept.yes.as_deref() == picked;
            if !now || kept.started.is_some() {
                return Ok(());
            }
            let project = kept.call.project.clone();
            let open_entries = still_open(&book, &project);
            let started = Entry::Started {
                id: id.to_owned(),
                at: epoch_ms(),
            };
            (project, started, open_entries)
        };
        self.append_sure_off_lock(pending.0, pending.1.clone(), pending.2)?;
        let mut book = self.book.locked();
        self.apply_recorded(&mut book, pending.1);
        Ok(())
    }

    /// Takes back an answer whose yes could not be recorded as starting, so nothing ran on it.
    pub(super) fn unanswer(&self, core: &Core, id: &str, error: String) -> CoreError {
        self.reopen(id);
        self.changed(core);
        CoreError::from(error)
    }
}

/// Every question an open call still waits on, which an agent's next turn leaves open.
impl PersonCalls {
    pub fn open_questions(&self) -> Vec<String> {
        (self.book.locked().iter())
            .filter(|kept| kept.call.state == CallState::Open)
            .flat_map(Kept::sources)
            .filter_map(|source| match source {
                Source::Question(id) => Some(id.clone()),
                Source::Raised | Source::Forwarded { .. } => None,
            })
            .collect()
    }
}

/// Closes each call `raise` put whose askers have all `gone`: nobody is left to hear its answer.
pub fn close_left(core: &Core, gone: impl Fn(&str) -> bool) {
    let mut book = core.person_calls().book.locked();
    let left: Vec<String> = (book.iter())
        .filter(|kept| kept.source == Source::Raised && kept.call.state == CallState::Open)
        .filter(|kept| {
            let askers = std::iter::once(&kept.call.asker).chain(&kept.call.joined);
            (askers.into_iter()).all(|asker| !asker.agent_id.is_empty() && gone(&asker.agent_id))
        })
        .map(|kept| kept.call.id.clone())
        .collect();
    if left.is_empty() {
        return;
    }
    for id in left {
        let outcome = outcome(CallResult::Withdrawn);
        core.person_calls()
            .write(&mut book, Entry::Came { id, outcome });
    }
    drop(book);
    core.person_calls().changed(core);
}

fn snoozed_until_at(call: &PersonCall, now: u64) -> Option<u64> {
    (call.state == CallState::Open)
        .then_some(call.snoozed_until)
        .flatten()
        .filter(|&until| until > now)
}

fn is_snoozed(call: &PersonCall, now: u64) -> bool {
    snoozed_until_at(call, now).is_some()
}

/// Snoozes the open call `params.id` until `params.until`, or unsnoozes it when `until` is none.
pub fn snooze(core: &Core, peer: &Peer, params: SnoozeCallParams) -> CoreResult<()> {
    let _ = client_of(peer).ok_or(NOT_A_CLIENT)?;
    let now = epoch_ms();
    if params.until.is_some_and(|until| until <= now) {
        return Err("that time has already passed".into());
    }
    let calls = core.person_calls();
    let call_id = params.id.clone();
    let (project, task_id, entry, open_entries) = {
        let book = calls.book.locked();
        let kept = open(&book, &params.id)?;
        let project = kept.call.project.clone();
        let task_id = kept.call.task_id;
        let open_entries = still_open(&book, &project);
        let entry = Entry::Snoozed {
            id: params.id,
            until: params.until,
            at: now,
        };
        (project, task_id, entry, open_entries)
    };
    calls.append_sure_off_lock(project.clone(), entry.clone(), open_entries)?;
    {
        let mut book = calls.book.locked();
        calls.apply_recorded(&mut book, entry);
    }
    (core.repo_above().board_ask_snooze_changed)(core, &project, task_id, &call_id);
    calls.changed_now(core);
    Ok(())
}

/// Clears expired snoozes on open calls, returning whether any resurfaced and the earliest
/// remaining `snoozed_until` timestamp across open calls.
pub fn sweep_snoozes(core: &Core) -> (bool, Option<u64>) {
    sweep_snoozes_at(core, epoch_ms())
}

pub fn sweep_snoozes_at(core: &Core, now: u64) -> (bool, Option<u64>) {
    let (resurfaced, due_linked, next) = {
        let mut book = core.person_calls().book.locked();
        let due: Vec<(String, String, Option<u64>)> = (book.iter())
            .filter(|kept| {
                kept.call.state == CallState::Open
                    && kept.call.snoozed_until.is_some_and(|until| until <= now)
            })
            .map(|kept| {
                (
                    kept.call.id.clone(),
                    kept.call.project.clone(),
                    kept.call.task_id,
                )
            })
            .collect();
        let resurfaced = !due.is_empty();
        for (id, _, _) in &due {
            core.person_calls().write(
                &mut book,
                Entry::Snoozed {
                    id: id.clone(),
                    until: None,
                    at: now,
                },
            );
        }
        let next = (book.iter())
            .filter(|kept| kept.call.state == CallState::Open)
            .filter_map(|kept| kept.call.snoozed_until)
            .filter(|&until| until > now)
            .min();
        (resurfaced, due, next)
    };
    if resurfaced {
        for (ask_id, project, task_id) in &due_linked {
            (core.repo_above().board_ask_snooze_changed)(core, project, *task_id, ask_id);
        }
        core.person_calls().changed(core);
    }
    (resurfaced, next)
}

/// The call `id` while it waits on the person.
pub fn open_call(core: &Core, id: &str) -> Option<PersonCall> {
    call_of(core, id).ok()
}

/// The open call the question `id` raised or joined.
pub fn asked_by(core: &Core, id: &str) -> Option<PersonCall> {
    let source = Source::Question(id.to_owned());
    let call = core.person_calls().id_of(&source)?;
    open_call(core, &call)
}

/// The open calls only this module tells the person of: those not raised by a question or a
/// held action, which are told of as they always were.
pub fn raised_open(core: &Core) -> Vec<PersonCall> {
    let now = epoch_ms();
    (core.person_calls().book.locked().iter())
        .filter(|kept| kept.source == Source::Raised && waits_on_person_at(&kept.call, now))
        .map(|kept| kept.call.clone())
        .collect()
}

impl super::part::Part for PersonCalls {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        let left = std::mem::take(&mut *self.after_start.locked());
        let nothing = left.lapsed.is_empty()
            && left.interrupted.is_empty()
            && left.undelivered.is_empty()
            && left.updating.is_empty();
        if nothing {
            return Vec::new();
        }
        let core = core.clone();
        vec![sikemux_base::runtime::spawn_task(async move {
            after_restart(&core, left).await
        })]
    }
}

/// Every call `project` has had, as its file keeps them, newest first, or `None` when its file
/// could not be read. Reads the disk, so it blocks.
pub fn history(core: &Core, project: &str) -> Option<Vec<PersonCall>> {
    let calls = core.person_calls();
    if let Some(cached) = calls.history_cache.locked().get(project).cloned() {
        return Some(cached);
    }
    calls.writer.flush();
    let mut book = Book::new();
    for entry in calls.log.read_project(project)? {
        apply_with(&mut book, entry, false);
    }
    let mut listed: Vec<PersonCall> = book.into_values().map(|kept| kept.call).collect();
    sikemux_base::sort::by_key(&mut listed, |call| std::cmp::Reverse(call.raised_at));
    calls
        .history_cache
        .locked()
        .insert(project.to_owned(), listed.clone());
    Some(listed)
}

/// The calls of `project` the person answered from `from` to `to`, read from its whole record:
/// whether each answer was the asker's pick, chosen or typed as its label.
pub fn answered_since(core: &Core, project: &str, from: u64, to: u64) -> Vec<bool> {
    (history(core, project).unwrap_or_default().into_iter())
        .filter_map(|call| {
            let answer = (call.answer.as_ref()).filter(|answer| (from..to).contains(&answer.at))?;
            let pick = (call.options.iter()).find(|option| Some(&option.id) == call.pick.as_ref());
            let typed_pick = (answer.words.as_deref().zip(pick)).is_some_and(|(words, pick)| {
                words.trim().to_lowercase() == pick.label.trim().to_lowercase()
            });
            Some((call.pick.is_some() && answer.option == call.pick) || typed_pick)
        })
        .collect()
}

pub fn taste_answered_today(core: &Core, now_ms: u64) -> u32 {
    let midnight = super::attention::local_midnight_ms(now_ms);
    core.person_calls()
        .book
        .locked()
        .iter()
        .filter(|kept| {
            kept.call
                .answer
                .as_ref()
                .is_some_and(|answer| answer.at >= midnight)
        })
        .count() as u32
}

pub fn week_stats(core: &Core, now_ms: u64) -> (u32, u32, u8) {
    let cutoff = now_ms.saturating_sub(7 * 24 * 60 * 60 * 1000);
    let mut seen: HashMap<String, (bool, bool)> = HashMap::new();
    let collect_call = |call: &PersonCall, map: &mut HashMap<String, (bool, bool)>| {
        if call.raised_at < cutoff {
            return;
        }
        let answered = call.answer.is_some();
        let matched = matched_pick(call);
        map.entry(call.id.clone()).or_insert((answered, matched));
    };
    for kept in core.person_calls().book.locked().iter() {
        collect_call(&kept.call, &mut seen);
    }
    for calls in core.person_calls().history_cache.locked().values() {
        for call in calls {
            collect_call(call, &mut seen);
        }
    }
    let mut interrupts: u32 = 0;
    let mut taste_answered: u32 = 0;
    let mut pick_total: u32 = 0;
    let mut pick_matched: u32 = 0;
    for (answered, matched) in seen.values() {
        interrupts = interrupts.saturating_add(1);
        if *answered {
            taste_answered = taste_answered.saturating_add(1);
            pick_total = pick_total.saturating_add(1);
            if *matched {
                pick_matched = pick_matched.saturating_add(1);
            }
        }
    }
    let rate = if pick_total > 0 {
        ((u64::from(pick_matched) * 100) / u64::from(pick_total)).min(100) as u8
    } else {
        0
    };
    (interrupts, taste_answered, rate)
}

fn matched_pick(call: &PersonCall) -> bool {
    let Some(answer) = call.answer.as_ref() else {
        return false;
    };
    let pick = call
        .options
        .iter()
        .find(|option| Some(&option.id) == call.pick.as_ref());
    let typed_pick = (answer.words.as_deref().zip(pick))
        .is_some_and(|(words, pick)| words.trim().eq_ignore_ascii_case(pick.label.trim()));
    (call.pick.is_some() && answer.option == call.pick) || typed_pick
}

fn normalize_pattern_key(call: &PersonCall, pick_label: &str) -> (String, String) {
    let source = call
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&call.question);
    let words: Vec<String> = source
        .split_whitespace()
        .map(|word| {
            let trimmed = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
            if trimmed.chars().all(|c| c.is_ascii_digit()) && !trimmed.is_empty() {
                "#".to_owned()
            } else {
                trimmed.to_ascii_lowercase()
            }
        })
        .filter(|word| !word.is_empty())
        .take(12)
        .collect();
    let norm = format!(
        "{}|{}",
        words.join(" "),
        pick_label.trim().to_ascii_lowercase()
    );
    let display = source
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(['?', '.', '!'])
        .to_owned();
    (norm, display)
}

/// Surfaces repeated high-agreement first-pick patterns ready for 1-tap graduation into Playbook rules.
pub fn graduation_candidates(core: &Core, project: &str) -> Vec<GraduationCandidate> {
    let policy = core.attention().policy();
    let min_picks = policy.auto_graduate_min_picks.max(1);
    let min_pct = policy.auto_graduate_min_match_pct.clamp(50, 100);
    let calls = history(core, project).unwrap_or_default();

    struct Bucket {
        pattern: String,
        sample_question: String,
        picked_label: String,
        matches: u32,
        total: u32,
        last_at: u64,
    }

    let mut groups: HashMap<String, Bucket> = HashMap::new();
    for call in calls {
        let Some(answer) = call.answer.as_ref() else {
            continue;
        };
        let Some(pick_option) = call
            .options
            .iter()
            .find(|option| Some(&option.id) == call.pick.as_ref())
        else {
            continue;
        };
        let (norm, display) = normalize_pattern_key(&call, &pick_option.label);
        let matched = matched_pick(&call);
        let entry = groups.entry(norm).or_insert_with(|| Bucket {
            pattern: display,
            sample_question: call.question.clone(),
            picked_label: pick_option.label.clone(),
            matches: 0,
            total: 0,
            last_at: answer.at,
        });
        entry.total = entry.total.saturating_add(1);
        if matched {
            entry.matches = entry.matches.saturating_add(1);
        }
        if answer.at > entry.last_at {
            entry.last_at = answer.at;
        }
    }

    let mut candidates: Vec<GraduationCandidate> = groups
        .into_iter()
        .filter_map(|(norm, bucket)| {
            let overrules = bucket.total.saturating_sub(bucket.matches);
            let match_pct = if bucket.total > 0 {
                ((u64::from(bucket.matches) * 100) / u64::from(bucket.total)).min(100) as u8
            } else {
                0
            };
            if bucket.matches < min_picks || match_pct < min_pct {
                return None;
            }
            let hash = hex::encode(Sha256::digest(format!("{project}|{norm}").as_bytes()));
            let prefix: String = hash.chars().take(12).collect();
            let id = format!("grad-{prefix}");
            if core.attention().is_graduation_excluded(&id) {
                return None;
            }
            let proposed_rule = format!(
                "For \"{}\", default to \"{}\" without asking.",
                bucket.pattern, bucket.picked_label
            );
            Some(GraduationCandidate {
                id,
                project: project.to_owned(),
                pattern: bucket.pattern,
                proposed_rule,
                sample_question: bucket.sample_question,
                picked_label: bucket.picked_label,
                matches: bucket.matches,
                total: bucket.total,
                match_pct,
                overrules,
                last_at: bucket.last_at,
            })
        })
        .collect();
    sikemux_base::sort::by_key(&mut candidates, |a| {
        std::cmp::Reverse((a.matches, a.last_at))
    });
    candidates
}

/// Classifies each open call's attention lane and deck release timestamp using its current fields
/// (including `proof`, once attached).
pub fn classify(core: &Core, calls: &mut [PersonCall]) {
    let now = epoch_ms();
    let taste_today = taste_answered_today(core, now);
    for call in calls {
        if call.state == CallState::Open {
            let (lane, deck_release_at) = core.attention().classify_call(call, taste_today, now);
            call.lane = lane;
            call.deck_release_at = deck_release_at;
        }
    }
}

/// Every call the device view shows, with its headline, attention lane, and chief markers.
pub fn shown(core: &Core) -> Vec<PersonCall> {
    let chiefs = (core.repo_above().chief_all)(core);
    let mut calls = core.person_calls().shown();
    for call in &mut calls {
        let asked_for = (call.work.as_ref())
            .and(call.title.as_deref())
            .map(str::trim)
            .filter(|title| !title.is_empty());
        call.headline = match asked_for {
            Some(title) => title.to_owned(),
            None => sikemux_fold::first_words(&call.question),
        };
        for (ix, option) in call.options.iter_mut().enumerate() {
            let clean = sikemux_view::calls::strip_option_prefix(ix, &option.label);
            if clean.len() != option.label.len() {
                option.label = clean.to_owned();
            }
        }
        for asker in std::iter::once(&mut call.asker).chain(call.joined.iter_mut()) {
            asker.chief = chiefs.contains(&asker.agent_id);
        }
    }
    classify(core, &mut calls);
    calls
}

/// The files given with an answer as its text lists them.
pub fn attached(paths: &[String]) -> String {
    let listed: Vec<String> = paths.iter().map(|path| format!("- {path}")).collect();
    format!("Attached:\n{}", listed.join("\n"))
}

/// An answer's text without its list of `paths`, for an agent that takes the files themselves.
pub fn without_attached(text: &str, paths: &[String]) -> String {
    let list = attached(paths);
    let text = text.replacen(&format!("\n\n{list}"), "", 1);
    text.replacen(&list, "", 1).trim().to_owned()
}

/// Checks that `peer` is a human client allowed to forward, reclaim, or send items.
pub fn check_reclaim_client(peer: &Peer) -> CoreResult<()> {
    let _ = client_of(peer).ok_or(NOT_A_CLIENT)?;
    Ok(())
}

/// Validates that open call `id` may be forwarded to a teammate and returns a snapshot of it.
/// Vault/secrets, db_connect, access, money, local browser tabId takeovers, and system-raised
/// asks stay local-only.
pub fn check_forwardable(core: &Core, peer: &Peer, id: &str) -> CoreResult<PersonCall> {
    let _ = client_of(peer).ok_or(NOT_A_CLIENT)?;
    let book = core.person_calls().book.locked();
    let kept = open(&book, id)?;
    let call = &kept.call;
    if call.tab.is_some() {
        return Err("Browser tab takeover asks stay local".into());
    }
    if call.from_person.is_some() || matches!(kept.source, Source::Forwarded { .. }) {
        return Err("Use Send back to return a teammate's ask".into());
    }
    if let Some(key) = &kept.key {
        if key.starts_with(ACCOUNT_REFUSED)
            || key.starts_with(ORG_WAITING)
            || key.starts_with(TEAMMATE_TRUST)
            || key.starts_with(TEAMMATE_SHARE)
            || key.starts_with(ORG_PROJECT_REQUEST)
            || super::desktop_holds::DesktopHolds::is_key(key)
        {
            return Err("System asks stay local".into());
        }
    }
    if kept.source == Source::Raised && kept.yes.is_some() {
        return Err("System approval asks stay local".into());
    }
    Ok(call.clone())
}

/// Marks open call `id` as forwarded to `forwarded`.
pub fn mark_forwarded(core: &Core, id: &str, forwarded: CallForwarded) -> CoreResult<()> {
    let calls = core.person_calls();
    let (project, entry, open_entries) = {
        let book = calls.book.locked();
        let kept = open(&book, id)?;
        let project = kept.call.project.clone();
        let open_entries = still_open(&book, &project);
        let entry = Entry::Forwarded {
            id: id.to_owned(),
            forwarded,
        };
        (project, entry, open_entries)
    };
    calls.append_sure_off_lock(project, entry.clone(), open_entries)?;
    {
        let mut book = calls.book.locked();
        calls.apply_recorded(&mut book, entry);
    }
    calls.changed(core);
    Ok(())
}

/// Reclaims a forwarded open call back onto the sender's own Story Deck.
/// Returns `(org, member)` that held it, when it was forwarded.
pub fn reclaim_forwarded(core: &Core, id: &str) -> CoreResult<Option<(String, String)>> {
    let calls = core.person_calls();
    let (project, entry, open_entries, prev) = {
        let book = calls.book.locked();
        let kept = open(&book, id)?;
        let prev = kept
            .call
            .forwarded
            .as_ref()
            .map(|f| (f.org.clone(), f.to.member.clone()));
        let project = kept.call.project.clone();
        let open_entries = still_open(&book, &project);
        let entry = Entry::Reclaimed {
            id: id.to_owned(),
            at: epoch_ms(),
        };
        (project, entry, open_entries, prev)
    };
    calls.append_sure_off_lock(project, entry.clone(), open_entries)?;
    {
        let mut book = calls.book.locked();
        calls.apply_recorded(&mut book, entry);
    }
    calls.changed(core);
    Ok(prev)
}

/// Marks an open forwarded call as sent back by `by` so it returns to the sender's deck.
pub fn mark_returned(core: &Core, id: &str, org: &str, by: Teammate) -> CoreResult<bool> {
    let calls = core.person_calls();
    let pending = {
        let book = calls.book.locked();
        let Some(kept) = kept(&book, id) else {
            return Ok(false);
        };
        if kept.call.state != CallState::Open {
            return Ok(false);
        }
        let matches = kept
            .call
            .forwarded
            .as_ref()
            .is_some_and(|f| f.org == org && f.to.member == by.member);
        if !matches {
            return Ok(false);
        }
        let project = kept.call.project.clone();
        let open_entries = still_open(&book, &project);
        let entry = Entry::Returned {
            id: id.to_owned(),
            by,
            at: epoch_ms(),
        };
        (project, entry, open_entries)
    };
    calls.append_sure_off_lock(pending.0, pending.1.clone(), pending.2)?;
    {
        let mut book = calls.book.locked();
        calls.apply_recorded(&mut book, pending.1);
    }
    calls.changed(core);
    Ok(true)
}

/// An artifact, chat snapshot, or screenshot shared by a teammate, surfaced as a Look ask; or,
/// with `work`, what a teammate did with a work request, which has no page to open.
pub struct TeammateShare {
    pub project: String,
    pub item_id: String,
    pub title: String,
    pub question: String,
    pub from_person: Teammate,
    pub from_note: Option<String>,
    pub work: Option<CallWork>,
}

/// Raises a teammate share ask, deduplicated by `item_id`.
pub fn raise_teammate_share(core: &Core, share: TeammateShare) -> String {
    let calls = core.person_calls();
    let key = format!("{TEAMMATE_SHARE}{}", share.item_id);
    let (id, newly_raised) = {
        let mut book = calls.book.locked();
        if let Some(existing) = book.iter().find(|kept| {
            kept.call.state == CallState::Open && kept.key.as_deref() == Some(key.as_str())
        }) {
            return existing.call.id.clone();
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let call = PersonCall {
            id: id.clone(),
            project: share.project,
            can_hand_back: false,
            title: Some(share.title.clone()),
            asker: CallAsker {
                agent_id: String::new(),
                name: share.from_person.name.clone(),
                cli: String::new(),
                chief: false,
            },
            joined: Vec::new(),
            about: None,
            from_person: Some(share.from_person),
            from_note: share.from_note.clone(),
            forwarded: None,
            returned_by: None,
            page: share.work.is_none().then_some(CallPage {
                id: share.item_id,
                title: share.title,
                version: None,
                updated_at: None,
            }),
            more_pages: Vec::new(),
            shown_in: Vec::new(),
            link: None,
            tab: None,
            front: None,
            question: share.question,
            headline: String::new(),
            context: share.from_note,
            assumption: None,
            options: vec![CallOption {
                id: "seen".to_owned(),
                label: "Seen".to_owned(),
                detail: None,
                picture: None,
            }],
            pick: Some("seen".to_owned()),
            against: None,
            evidence: Vec::new(),
            opened: Vec::new(),
            action: None,
            brief: None,
            place: None,
            multi: false,
            raised_at: epoch_ms(),
            state: CallState::Open,
            snoozed_until: None,
            answer: None,
            outcome: None,
            proof: None,
            lane: AttentionLane::Immediate,
            deck_release_at: None,
            outbound_hold: false,
            work: share.work,
            task_id: None,
            work_id: None,
            org_project_request: None,
            approval_preview: None,
            updating: None,
            replied_version: None,
            updated_at: None,
        };
        let raised = Entry::Raised {
            call: Box::new(call.clone()),
            source: Source::Raised,
            also: Vec::new(),
            key: Some(key),
            yes: None,
        };
        calls.write(&mut book, raised);
        (id, call)
    };
    let now = epoch_ms();
    let taste_today = taste_answered_today(core, now);
    core.attention()
        .note_if_batched(&newly_raised, taste_today, now);
    calls.changed(core);
    id
}

/// Settles any open teammate-share ask for `item_id` with `result`.
pub fn settle_teammate_share(core: &Core, item_id: &str, result: CallResult) -> bool {
    let key = format!("{TEAMMATE_SHARE}{item_id}");
    let calls = core.person_calls();
    let targets: Vec<String> = {
        let book = calls.book.locked();
        book.iter()
            .filter(|kept| {
                kept.call.state == CallState::Open && kept.key.as_deref() == Some(key.as_str())
            })
            .map(|kept| kept.call.id.clone())
            .collect()
    };
    if targets.is_empty() {
        return false;
    }
    {
        let mut book = calls.book.locked();
        for id in targets {
            calls.write(
                &mut book,
                Entry::Came {
                    id,
                    outcome: outcome(result),
                },
            );
        }
    }
    calls.changed(core);
    true
}

/// A work request from a teammate, surfaced in Story Deck for Research / Build / Discard triage.
pub struct TeammateWorkRequest {
    pub project: String,
    pub request_id: String,
    pub title: String,
    pub question: String,
    pub details: Option<String>,
    pub from_person: Teammate,
    pub from_note: Option<String>,
    pub from_agent: Option<String>,
    pub pages: Vec<CallPage>,
    pub files: Vec<String>,
    pub options: Vec<CallOption>,
}

/// Settles any open teammate work-request ask for `request_id` with `result`.
pub fn settle_teammate_work_request(core: &Core, request_id: &str, result: CallResult) -> bool {
    let key = format!("{TEAMMATE_WORK_REQUEST}{request_id}");
    let calls = core.person_calls();
    let targets: Vec<String> = {
        let book = calls.book.locked();
        book.iter()
            .filter(|kept| {
                kept.call.state == CallState::Open && kept.key.as_deref() == Some(key.as_str())
            })
            .map(|kept| kept.call.id.clone())
            .collect()
    };
    if targets.is_empty() {
        return false;
    }
    {
        let mut book = calls.book.locked();
        for id in targets {
            calls.write(
                &mut book,
                Entry::Came {
                    id,
                    outcome: outcome(result),
                },
            );
        }
    }
    calls.changed(core);
    true
}

/// Raises a teammate work-request triage ask, deduplicated by `request_id`.
pub fn raise_teammate_work_request(core: &Core, req: TeammateWorkRequest) -> String {
    let calls = core.person_calls();
    let key = format!("{TEAMMATE_WORK_REQUEST}{}", req.request_id);
    let (id, newly_raised) = {
        let mut book = calls.book.locked();
        if let Some(existing) = book.iter().find(|kept| {
            kept.call.state == CallState::Open && kept.key.as_deref() == Some(key.as_str())
        }) {
            return existing.call.id.clone();
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let mut pages = req.pages.into_iter();
        let page = pages.next();
        let more_pages: Vec<CallPage> = pages.collect();
        let call = PersonCall {
            id: id.clone(),
            project: req.project,
            can_hand_back: false,
            title: Some(req.title),
            asker: CallAsker {
                agent_id: String::new(),
                name: req.from_person.name.clone(),
                cli: String::new(),
                chief: false,
            },
            joined: Vec::new(),
            about: None,
            from_person: Some(req.from_person),
            from_note: req.from_note,
            forwarded: None,
            returned_by: None,
            page,
            more_pages,
            shown_in: Vec::new(),
            link: None,
            tab: None,
            front: None,
            question: req.question,
            headline: String::new(),
            context: req.details,
            assumption: None,
            options: if req.options.is_empty() {
                vec![
                    CallOption {
                        id: "accept".to_owned(),
                        label: "Hand to @Chief".to_owned(),
                        detail: Some(
                            "Send this request to @Chief to inspect, route, or triage".to_owned(),
                        ),
                        picture: None,
                    },
                    CallOption {
                        id: "decline".to_owned(),
                        label: "Decline".to_owned(),
                        detail: Some("Decline and notify the sender".to_owned()),
                        picture: None,
                    },
                ]
            } else {
                req.options
            },
            pick: None,
            against: None,
            evidence: Vec::new(),
            opened: Vec::new(),
            action: None,
            brief: None,
            place: None,
            multi: false,
            raised_at: epoch_ms(),
            state: CallState::Open,
            snoozed_until: None,
            answer: None,
            outcome: None,
            proof: None,
            lane: AttentionLane::Immediate,
            deck_release_at: None,
            outbound_hold: false,
            work: Some(CallWork::Request {
                files: req.files,
                from_agent: req.from_agent,
            }),
            task_id: None,
            work_id: None,
            org_project_request: None,
            approval_preview: None,
            updating: None,
            replied_version: None,
            updated_at: None,
        };
        let raised = Entry::Raised {
            call: Box::new(call.clone()),
            source: Source::Raised,
            also: Vec::new(),
            key: Some(key),
            yes: None,
        };
        calls.write(&mut book, raised);
        (id, call)
    };
    let now = epoch_ms();
    let taste_today = taste_answered_today(core, now);
    core.attention()
        .note_if_batched(&newly_raised, taste_today, now);
    calls.changed(core);
    id
}

/// An incoming org project request surfaced as an Ask for authorized approvers.
pub struct OrgProjectRequestAsk {
    pub project: String,
    pub key: String,
    pub title: String,
    pub headline: String,
    pub question: String,
    pub context: Option<String>,
    pub asker_name: String,
    pub from_person: Option<Teammate>,
    pub metadata: sikemux_view::org_catalog::OrgProjectRequestCall,
}

/// Raises an incoming org project request ask, deduplicated by `ask.key`.
pub fn raise_org_project_request(core: &Core, ask: OrgProjectRequestAsk) -> String {
    let calls = core.person_calls();
    let (id, newly_raised) = {
        let mut book = calls.book.locked();
        if let Some(existing) = book.iter().find(|kept| {
            kept.call.state == CallState::Open && kept.key.as_deref() == Some(ask.key.as_str())
        }) {
            return existing.call.id.clone();
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let call = PersonCall {
            id: id.clone(),
            project: ask.project,
            can_hand_back: false,
            title: Some(ask.title),
            asker: CallAsker {
                agent_id: String::new(),
                name: ask.asker_name,
                cli: String::new(),
                chief: false,
            },
            joined: Vec::new(),
            about: None,
            from_person: ask.from_person,
            from_note: ask.metadata.reason.clone(),
            forwarded: None,
            returned_by: None,
            page: None,
            more_pages: Vec::new(),
            shown_in: Vec::new(),
            link: None,
            tab: None,
            front: None,
            question: ask.question,
            headline: ask.headline,
            context: ask.context,
            assumption: None,
            options: vec![
                CallOption {
                    id: "approve".to_owned(),
                    label: "Approve".to_owned(),
                    detail: None,
                    picture: None,
                },
                CallOption {
                    id: "reject".to_owned(),
                    label: "Reject".to_owned(),
                    detail: None,
                    picture: None,
                },
            ],
            pick: None,
            against: None,
            evidence: Vec::new(),
            opened: Vec::new(),
            action: None,
            brief: None,
            place: None,
            multi: false,
            raised_at: epoch_ms(),
            state: CallState::Open,
            snoozed_until: None,
            answer: None,
            outcome: None,
            proof: None,
            lane: AttentionLane::Immediate,
            deck_release_at: None,
            outbound_hold: false,
            work: None,
            task_id: None,
            work_id: None,
            org_project_request: Some(ask.metadata),
            approval_preview: None,
            updating: None,
            replied_version: None,
            updated_at: None,
        };
        let raised = Entry::Raised {
            call: Box::new(call.clone()),
            source: Source::Raised,
            also: Vec::new(),
            key: Some(ask.key),
            yes: None,
        };
        calls.write(&mut book, raised);
        (id, call)
    };
    let now = epoch_ms();
    let taste_today = taste_answered_today(core, now);
    core.attention()
        .note_if_batched(&newly_raised, taste_today, now);
    calls.changed(core);
    id
}

/// Settles any open org project request ask matching `key` with `result`.
pub fn settle_org_project_request(core: &Core, key: &str, result: CallResult) -> bool {
    let calls = core.person_calls();
    let targets: Vec<String> = {
        let book = calls.book.locked();
        book.iter()
            .filter(|kept| kept.call.state == CallState::Open && kept.key.as_deref() == Some(key))
            .map(|kept| kept.call.id.clone())
            .collect()
    };
    if targets.is_empty() {
        return false;
    }
    {
        let mut book = calls.book.locked();
        for id in targets {
            calls.write(
                &mut book,
                Entry::Came {
                    id,
                    outcome: outcome(result),
                },
            );
        }
    }
    calls.changed(core);
    true
}

/// Raises a call received from a teammate on the receiver's Story Deck.
pub fn raise_forwarded(
    core: &Core,
    org: String,
    member: String,
    host: String,
    forward_id: String,
    mut call: PersonCall,
) -> String {
    let calls = core.person_calls();
    let source = Source::Forwarded {
        org,
        member,
        host,
        forward_id: forward_id.clone(),
    };
    let id = {
        let mut book = calls.book.locked();
        if let Some(existing) = book.iter().find(|kept| {
            kept.call.state == CallState::Open
                && matches!(&kept.source, Source::Forwarded { forward_id: fid, .. } if fid == &forward_id)
        }) {
            return existing.call.id.clone();
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        call.id = id.clone();
        call.state = CallState::Open;
        call.snoozed_until = None;
        call.forwarded = None;
        call.returned_by = None;
        call.answer = None;
        call.outcome = None;
        call.raised_at = epoch_ms();
        let raised = Entry::Raised {
            call: Box::new(call),
            source,
            also: Vec::new(),
            key: Some(format!("forwarded:{forward_id}")),
            yes: None,
        };
        calls.write(&mut book, raised);
        id
    };
    calls.changed(core);
    id
}

/// Closes a received forwarded call when the sender reclaimed or settled it.
pub fn close_forwarded(core: &Core, org: &str, member: &str, forward_id: &str) -> bool {
    let calls = core.person_calls();
    let target = {
        let book = calls.book.locked();
        let found = book
            .iter()
            .find(|kept| {
                kept.call.state == CallState::Open
                    && matches!(
                        &kept.source,
                        Source::Forwarded {
                            org: o,
                            member: m,
                            forward_id: fid,
                            ..
                        } if o == org && m == member && fid == forward_id
                    )
            })
            .map(|kept| kept.call.id.clone());
        found
    };
    let Some(id) = target else {
        return false;
    };
    {
        let mut book = calls.book.locked();
        calls.write(
            &mut book,
            Entry::Came {
                id,
                outcome: outcome(CallResult::Withdrawn),
            },
        );
    }
    calls.changed(core);
    true
}

/// Returns the `(org, host, forward_id)` of a received forwarded call `id`, and settles it as
/// `HandedBack` once the caller notifies the sender's host.
pub fn forwarded_source(
    core: &Core,
    peer: &Peer,
    id: &str,
) -> CoreResult<(String, String, String)> {
    let _ = client_of(peer).ok_or(NOT_A_CLIENT)?;
    let book = core.person_calls().book.locked();
    let kept = open(&book, id)?;
    match &kept.source {
        Source::Forwarded {
            org,
            host,
            forward_id,
            ..
        } => Ok((org.clone(), host.clone(), forward_id.clone())),
        _ => Err("that ask was not forwarded by a teammate".into()),
    }
}

/// Marks a received forwarded call as handed back after sending it back to the sender.
pub fn settle_sent_back(core: &Core, id: &str) {
    core.person_calls().settle(id, CallResult::HandedBack);
    core.person_calls().changed(core);
}

/// Applies an authenticated teammate's answer to a forwarded open call on the sender's host
/// and wakes the waiting agent immediately.
#[allow(clippy::too_many_arguments)]
pub async fn answer_from_teammate(
    core: &Arc<Core>,
    org: &str,
    member: &str,
    teammate_name: &str,
    forward_id: &str,
    option: Option<String>,
    options: Vec<String>,
    note: Option<String>,
    words: Option<String>,
) -> CoreResult<()> {
    let call = {
        let book = core.person_calls().book.locked();
        let kept = open(&book, forward_id)?;
        let matches = kept
            .call
            .forwarded
            .as_ref()
            .is_some_and(|f| f.org == org && f.to.member == member);
        if !matches {
            return Err("that ask is no longer forwarded to you".into());
        }
        kept.call.clone()
    };
    let clean = |text: Option<String>| {
        text.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let (note, words) = (clean(note), clean(words));
    if let Some(opt) = &option {
        if !call.options.iter().any(|o| &o.id == opt) {
            return Err("that is not one of the call's options".into());
        }
    }
    let typed = note.clone().or(words.clone());
    let answer = CallAnswer {
        option,
        options,
        note,
        words,
        edited_fields: Vec::new(),
        by: CallClient::Teammate {
            member: member.to_owned(),
            name: teammate_name.to_owned(),
        },
        at: epoch_ms(),
        waited_ms: epoch_ms().saturating_sub(call.raised_at),
    };
    let (call, source) = core.person_calls().take_answer(&call.id, answer)?;
    core.person_calls().changed(core);
    let reached = Box::pin(delivery::deliver(
        core,
        &call,
        &source,
        typed,
        Vec::new(),
        None,
    ))
    .await;
    if let Err(ref error) = reached {
        core.person_calls().reopen(&call.id);
        if error.kind == Some(ErrorKind::NotPending) {
            core.person_calls().settle(&call.id, CallResult::Withdrawn);
        }
        core.person_calls().changed(core);
    }
    reached
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::calls::{CallLink, CallOption, CallPage, CallTab};

    fn sample_call() -> PersonCall {
        PersonCall {
            id: "c1".into(),
            project: "/proj".into(),
            title: None,
            asker: CallAsker {
                agent_id: "a1".into(),
                name: "A".into(),
                cli: "claude".into(),
                chief: false,
            },
            joined: Vec::new(),
            about: None,
            from_person: None,
            from_note: None,
            forwarded: None,
            returned_by: None,
            page: None,
            more_pages: Vec::new(),
            shown_in: Vec::new(),
            link: None,
            tab: None,
            front: None,
            question: "Pick a color?".into(),
            headline: String::new(),
            context: None,
            assumption: None,
            options: vec![CallOption {
                id: "1".into(),
                label: "Blue".into(),
                detail: Some("Cool tone".into()),
                picture: None,
            }],
            pick: None,
            against: None,
            evidence: Vec::new(),
            opened: Vec::new(),
            action: None,
            brief: None,
            place: None,
            can_hand_back: false,
            multi: false,
            raised_at: 1,
            state: CallState::Open,
            snoozed_until: None,
            answer: None,
            outcome: None,
            proof: None,
            lane: sikemux_view::attention::AttentionLane::Immediate,
            deck_release_at: None,
            outbound_hold: false,
            work: None,
            task_id: None,
            work_id: None,
            org_project_request: None,
            approval_preview: None,
            updating: None,
            replied_version: None,
            updated_at: None,
        }
    }

    #[test]
    fn same_decision_rejects_tab_action_and_distinguishes_metadata() {
        let base = sample_call();
        assert!(same_decision(&base, &base));

        let mut with_tab = base.clone();
        with_tab.tab = Some(CallTab {
            agent_id: "a1".into(),
            tab_id: "tab-1".into(),
            profile_id: None,
            url: "https://example.com".into(),
        });
        assert!(!same_decision(&with_tab, &with_tab));

        let mut with_action = base.clone();
        with_action.action = Some("deploy prod".into());
        assert!(!same_decision(&with_action, &with_action));

        let mut diff_page = base.clone();
        diff_page.page = Some(CallPage {
            id: "p1".into(),
            title: "Mockup A".into(),
            version: None,
            updated_at: None,
        });
        assert!(!same_decision(&base, &diff_page));

        let mut diff_link = base.clone();
        diff_link.link = Some(CallLink {
            label: "PR".into(),
            url: "https://example.com/pr/1".into(),
        });
        assert!(!same_decision(&base, &diff_link));

        let mut diff_context = base.clone();
        diff_context.context = Some("Different context".into());
        assert!(!same_decision(&base, &diff_context));

        let mut diff_against = base.clone();
        diff_against.against = Some("Clashes with the brand".into());
        assert!(!same_decision(&base, &diff_against));

        let mut diff_detail = base.clone();
        diff_detail.options[0].detail = Some("Warm tone".into());
        assert!(!same_decision(&base, &diff_detail));
    }
}
