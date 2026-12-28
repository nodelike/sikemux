//! A chat folded from what its agent says into the rows clients draw. The
//! events go in as the core's feed keeps them; what changed goes out at each
//! flush as [`sikemux_view::chat::ChatChange`]s, so a client never reads an
//! agent's own messages and a streamed token costs only itself.

mod ended;
mod event;
mod find;
mod ingest;
mod kinds;
mod left_out;
mod mentions;
mod notices;
mod own;
mod parse;
pub mod pickers;
mod prompt;
pub use prompt::{is_agent_letter, is_envelope_title, sent_spans, SentNames, SentSpanAnchor};
mod row;
mod send;
mod servers;
mod state;
mod stream;
mod team;
#[cfg(test)]
mod tests;
mod tool_rows;
mod tools;
pub mod trigger;
mod turns;
pub mod update;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
#[cfg(test)]
use sikemux_view::chat::{
    AccountMove, AsyncTask, ChatCommandInfo, ChatFailure, ChatMessage, ChatRole, ContentBlock,
    ContextUsage, EndedTasks, FailureKind, LetterKind, MoveReason, NoticeSeverity, NoticeState,
    OverruledDecision, PermissionAsk, PermissionKind, PermissionOption, Retrying, SentContext,
    SubagentCard, SubagentState, TaskState, TaskUsage, UsageCost,
};
use sikemux_view::chat::{
    AgentLetter, AgentNotice, ChatConnection, ChatDraft, ChatGoal, ChatHead, ChatPart, ChatTrigger,
    GuestMessage, PlanEntry, QueuedMessage, RestoredPart, ToolDetail, CHIEF_ROLE,
};
use sikemux_view::shown::TurnShown;
use sikemux_view::turn::TurnState;
use sikemux_wire::protocol::PermissionMode;
#[cfg(test)]
use tools::WithRow;

pub use event::{ChatEvent, ChatEventKind};
pub use find::{
    found_in, matches, searchable, searchable_text, Found, MatchSpan, PreparedQuery, Query,
};
pub use left_out::restored_parts;
use parse::plan_entries;
pub(crate) use parse::trailing_open_part;
pub use parse::{call_answered, person_wrote, says_nothing, strip_trailing_lone_dash};
pub use send::{rows_for_find, with_trees, FindContext, PageOf, PAGE_BYTES, TAIL_TURNS};
pub use state::row_event;
use state::{same_times, CardPlace, Details, GifWait, Row, Side, ToolPlace, Transcript, Within};
pub use team::{first_words, CALM_HEADING, REPORT_OPENING};
pub use update::UpdateKind;

/// The steps the agent plans, when an event of `kind` is a plan the agent just said, for a reader
/// that keeps no fold. Only a live event's one update is looked at, by its kind alone, so the
/// streamed text around it costs a field read each.
pub fn plan_in(kind: ChatEventKind, payload: &Value) -> Option<Vec<PlanEntry>> {
    if !matches!(kind, ChatEventKind::SessionUpdate) {
        return None;
    }
    let update = payload.get("update")?;
    match UpdateKind::of(update)? {
        UpdateKind::Plan => plan_entries(update),
        UpdateKind::ToolCall | UpdateKind::ToolCallUpdate if update::is_steps_tool(update) => {
            plan_entries(&update::steps_plan(update)?)
        }
        _ => None,
    }
}

/// The change a call made and what it printed, from everything said of it.
pub fn detail_of(raw: &Map<String, Value>, work: Option<(&Path, &Place)>) -> ToolDetail {
    let mut settled = tools::settle(raw);
    if let (Some(diff), Some((folder, place))) = (settled.diff.as_mut(), work) {
        tools::place(diff, raw, place);
        diff.path = tools::rooted(Some(folder), std::mem::take(&mut diff.path));
    }
    tools::detail(&settled)
}

/// Finds the line an edit's new text starts on in its file as the file is now, from the
/// path the agent gave and that text; none unless it is there exactly once.
pub type Place = std::sync::Arc<dyn Fn(&str, &str) -> Option<u64> + Send + Sync>;

/// The agents a chat's calls reach, as the core knows them.
pub trait AgentBook: Send + Sync {
    /// The id and name of the agent a call named, by its id, its name or its session.
    fn called(&self, named: &str) -> Option<(String, String)>;
    /// The id and name of the worker this chat's agent is starting for the task titled `task`.
    fn hired(&self, task: &str) -> Option<(String, String)>;
    /// The model the agent runs on, once it has started.
    fn model(&self, agent_id: &str) -> Option<String>;
    /// Names of agents this chat has started (open or closed), for resolving bare names in its replies.
    fn started_names(&self) -> Vec<String> {
        Vec::new()
    }
    /// Resolves `@name` to any agent this project has had (open or closed), for drawing its pill.
    fn mention(&self, _name: &str) -> Option<sikemux_view::chat::NamedAgent> {
        None
    }
}

pub type Agents = std::sync::Arc<dyn AgentBook>;

pub struct Fold {
    head: ChatHead,
    main: Transcript,
    subs: HashMap<String, Transcript>,
    cards: HashMap<String, CardPlace>,
    tools: HashMap<(Option<String>, String), ToolPlace>,
    plan_tools: HashSet<(Option<String>, String)>,
    /// The GIF the reply asked for that has not come yet, and what the reply said after it,
    /// which waits for it so the GIF shows where it was asked for.
    gif_waits: Option<GifWait>,
    /// GIFs that stopped being waited for, by the event that held their place, and where each
    /// goes should it come.
    late_gifs: HashMap<u64, Within>,
    details: Details,
    notices: HashSet<String>,
    /// The line of ended tasks in the turn now running, by its row and part.
    turn_tasks: Option<(String, usize)>,
    /// The compactions already counted, as an agent may say one has finished more than once.
    compacted: HashSet<String>,
    suppress_user_echo: bool,
    /// Head fields changed since the last flush.
    head_dirty: BTreeSet<&'static str>,
    /// Rows from this one on were taken back since the last flush.
    dropped: Option<String>,
    /// The main rows from this position on may have new folds or meta.
    settle_from: Option<usize>,
    /// The number of the change it takes in now.
    seq: u64,
    /// The change that last said whether a turn runs.
    running_v: u64,
    /// The agent always offers an effort picker, empty until its session
    /// lists the levels.
    offers_effort: bool,
    /// The folder the agent works in, which the paths it names relative to are made whole against.
    folder: Option<PathBuf>,
    /// Where a finished edit's lines sit in its file, so they carry the file's numbers.
    place: Option<Place>,
    agents: Option<Agents>,
    /// Bare names of agents this chat has itself started or messaged.
    reached_agents: HashSet<String>,
    /// The label each process run was started under, by its id, so a row names a run by it.
    runs: HashMap<String, String>,
    /// How many bytes each row's JSON is as a client opening the chat is sent it, by row id,
    /// with the change it was measured at.
    sent_bytes: RefCell<HashMap<String, (u64, usize)>>,
    /// Decisions the agent recorded during the running turn, which go under its reply when the
    /// turn ends, as part of it, by the event that brought each and when it came.
    decided_in_turn: Vec<(u64, Option<u64>, AgentNotice)>,
    /// Rebuilt from mid-turn events, so the first row's id may differ from what clients hold.
    cut_start: bool,
}

impl Fold {
    /// Makes the paths the agent names whole against `folder`, and numbers the lines of
    /// each edit that finishes from where `place` finds it in its file.
    pub fn work_in(&mut self, folder: PathBuf, place: Place) {
        self.folder = Some(folder);
        self.place = Some(place);
    }

    pub fn know_agents(&mut self, agents: Agents) {
        self.agents = Some(agents);
        self.resolve_named_all();
    }

    /// Names again the agents the running calls reach, as one the core has just hired.
    pub fn rename_agents(&mut self) {
        let running: Vec<(ToolPlace, Map<String, Value>)> = (self.tools.values())
            .filter_map(|place| Some((place.clone(), place.raw.clone()?)))
            .collect();
        for (place, raw) in running {
            let call = self.shown_call(&raw);
            if call.row.agents.is_empty() {
                continue;
            }
            self.replace_tool(&place.within, &place.row, place.part, |part| {
                if let ChatPart::Tool { tool, .. } = part {
                    *tool = same_times(tool, call);
                }
            });
        }
    }

    pub fn new(permission_mode: PermissionMode) -> Self {
        Self {
            head: ChatHead {
                permission_mode,
                capabilities: Default::default(),
                setup: Value::Object(Map::new()),
                ..ChatHead::default()
            },
            main: Transcript::default(),
            subs: HashMap::new(),
            cards: HashMap::new(),
            tools: HashMap::new(),
            plan_tools: HashSet::new(),
            gif_waits: None,
            late_gifs: HashMap::new(),
            details: Details::default(),
            notices: HashSet::new(),
            turn_tasks: None,
            compacted: HashSet::new(),
            suppress_user_echo: false,
            head_dirty: BTreeSet::new(),
            dropped: None,
            settle_from: None,
            seq: 1,
            running_v: 0,
            offers_effort: false,
            folder: None,
            place: None,
            agents: None,
            reached_agents: HashSet::new(),
            runs: HashMap::new(),
            sent_bytes: RefCell::default(),
            decided_in_turn: Vec::new(),
            cut_start: false,
        }
    }

    pub fn set_cut_start(&mut self) {
        self.cut_start = true;
    }

    /// Shows an effort picker from the start, as agents that offer effort on
    /// every model do.
    pub fn offer_effort(&mut self) {
        self.offers_effort = true;
        self.read_pickers();
    }

    /// Lets go of the session, capabilities and setup of the chat's last agent.
    pub fn leave_agent(&mut self) {
        self.offers_effort = false;
        self.head.connection = ChatConnection::Connecting;
        self.head.session_id = None;
        self.head.capabilities = Default::default();
        self.head.setup = Value::Object(Map::new());
        for field in ["connection", "sessionId", "capabilities", "setup"] {
            self.set_head(field);
        }
        self.read_pickers();
    }

    pub(crate) fn read_pickers(&mut self) {
        let options = self.head.setup.get("configOptions").unwrap_or(&Value::Null);
        let (model, mut effort) = pickers::pickers(options);
        if effort.is_none() && self.offers_effort {
            effort = Some(sikemux_view::workspace::ConfigPicker {
                id: "effort".into(),
                current: String::new(),
                choices: Vec::new(),
            });
        }
        if self.head.model != model {
            self.head.model = model;
            self.set_head("model");
        }
        if self.head.effort != effort {
            self.head.effort = effort;
            self.set_head("effort");
        }
        let options = self.head.setup.get("configOptions").unwrap_or(&Value::Null);
        let speed = pickers::speed(options);
        if self.head.speed != speed {
            self.head.speed = speed;
            self.set_head("speed");
        }
        let options = self.head.setup.get("configOptions").unwrap_or(&Value::Null);
        let session_mode = pickers::session_mode(options);
        if self.head.session_mode != session_mode {
            self.head.session_mode = session_mode;
            self.set_head("sessionMode");
        }
    }

    /// Counts what it takes in from now on as change `seq`.
    pub fn number(&mut self, seq: u64) {
        self.seq = seq;
        self.main.now = seq;
    }

    pub(crate) fn set_head(&mut self, field: &'static str) {
        if field == "running" {
            self.running_v = self.seq;
        }
        self.head_dirty.insert(field);
    }

    pub fn set_permission_mode(&mut self, mode: PermissionMode) {
        if self.head.permission_mode != mode {
            self.head.permission_mode = mode;
            self.set_head("permissionMode");
        }
    }

    pub fn set_permission_policy(
        &mut self,
        policy: Option<sikemux_view::org_catalog::PermissionPolicyLock>,
    ) {
        if self.head.permission_policy != policy {
            self.head.permission_policy = policy;
            self.set_head("permissionPolicy");
        }
    }

    pub fn set_changing_mode(&mut self, changing: bool) {
        if self.head.changing_mode != changing {
            self.head.changing_mode = changing;
            self.set_head("changingMode");
        }
    }

    pub fn set_turned(&mut self, turned: bool) {
        if self.head.turned != turned {
            self.head.turned = turned;
            self.set_head("turned");
        }
    }

    /// The person's ask that the turn the next events start inside of answers, when they start
    /// past the prompt that opened it.
    pub fn answering(&mut self, ask: Option<u64>) {
        self.main.ask = ask;
    }

    pub fn set_running(&mut self, running: bool) {
        if self.head.running != running {
            if !running {
                self.place_decided();
            }
            self.head.running = running;
            self.set_head("running");
            self.settle_last_run();
        }
        if running {
            self.drop_suggestion();
        }
    }

    /// The models and efforts the session offers, on the ones it runs.
    pub fn config_options(&self) -> Option<&Value> {
        self.head
            .setup
            .get("configOptions")
            .filter(|options| options.is_array())
    }

    pub fn set_config_options(&mut self, options: Value) {
        if !self.head.setup.is_object() {
            self.head.setup = Value::Object(Map::new());
        }
        if let Some(setup) = self.head.setup.as_object_mut() {
            setup.insert("configOptions".into(), options);
        }
        self.set_head("setup");
        self.read_pickers();
    }

    pub fn set_queued(&mut self, queued: Vec<QueuedMessage>) {
        self.head.queued = queued;
        self.set_head("queued");
    }

    /// The letters among `waiting`, the messages the mailbox holds for the agent.
    pub fn set_mail(&mut self, waiting: &[String]) {
        let mail: Vec<AgentLetter> = waiting
            .iter()
            .filter_map(|text| prompt::agent_letters(text))
            .flatten()
            .collect();
        if self.head.mail != mail {
            self.head.mail = mail;
            self.set_head("mail");
        }
    }

    pub fn set_guests(&mut self, guests: Vec<GuestMessage>) {
        if self.head.guests != guests {
            self.head.guests = guests;
            self.set_head("guests");
        }
    }

    pub fn set_triggers(&mut self, triggers: Vec<ChatTrigger>) {
        if self.head.triggers != triggers {
            self.head.triggers = triggers;
            self.set_head("triggers");
        }
    }

    pub fn set_asked_by(&mut self, asked_by: Vec<sikemux_view::task_list::TeammateAsk>) {
        if self.head.asked_by != asked_by {
            self.head.asked_by = asked_by;
            self.set_head("askedBy");
        }
    }

    pub fn set_draft(&mut self, draft: Option<ChatDraft>) {
        if self.head.draft != draft {
            self.head.draft = draft;
            self.set_head("draft");
        }
    }

    pub fn set_chief_hears(&mut self, chief: Option<String>) {
        if self.head.chief_hears != chief {
            self.head.chief_hears = chief;
            self.set_head("chiefHears");
        }
    }

    pub fn set_chief(&mut self, chief: bool) {
        if self.head.chief != chief {
            self.head.chief = chief;
            self.set_head("chief");
        }
        if chief && self.head.title.as_deref() != Some(CHIEF_ROLE) {
            self.head.title = Some(CHIEF_ROLE.to_owned());
            self.set_head("title");
        }
    }

    pub fn set_shown(&mut self, shown: Vec<TurnShown>) {
        if self.head.shown != shown {
            self.head.shown = shown;
            self.set_head("shown");
        }
    }

    pub fn set_turn(&mut self, turn: Option<TurnState>) {
        if self.head.turn != turn {
            self.head.turn = turn;
            self.set_head("turn");
        }
    }

    /// What the next message hands over. A chat handed to another agent has moved on from the
    /// turn its old agent failed.
    pub fn set_handoff(&mut self, handoff: Option<sikemux_view::chat::Handoff>) {
        if handoff.is_some() && (self.head.error.is_some() || self.head.failure.is_some()) {
            self.head.error = None;
            self.head.failure = None;
            self.set_head("error");
            self.set_head("failure");
        }
        if self.head.handoff != handoff {
            self.head.handoff = handoff;
            self.set_head("handoff");
        }
    }

    pub fn set_expired_cache(&mut self, expired: Option<sikemux_view::chat::ExpiredCache>) {
        if self.head.expired_cache != expired {
            self.head.expired_cache = expired;
            self.set_head("expiredCache");
        }
    }

    pub fn set_goal(&mut self, goal: Option<ChatGoal>) {
        if self.head.goal != goal {
            self.head.goal = goal;
            self.set_head("goal");
        }
    }

    pub fn set_earlier_lost(&mut self) {
        if !self.head.earlier_lost {
            self.head.earlier_lost = true;
            self.set_head("earlierLost");
        }
    }

    pub fn tool_detail(&self, tool_call_id: &str) -> Option<ToolDetail> {
        self.details.get(tool_call_id).cloned()
    }

    /// The text parts of the message `id`, while the fold holds it, that had sentences left out,
    /// each with them back where they stood. Empty for one it holds no longer, which a fold of
    /// the history from [`row_event`] finds.
    pub fn left_out_shown(&self, id: &str) -> Vec<RestoredPart> {
        (self.main.rows.iter())
            .find(|row| row.msg.id == id)
            .map(|row| restored_parts(&row.msg))
            .unwrap_or_default()
    }
}
