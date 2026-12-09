//! An agent's chat: the rows the core folds, kept in a transcript, and how
//! each row draws. Rows change only by the core's changes.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::f32::consts::FRAC_PI_2;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use cards::*;
use changes::Changed;
use composing::*;
use gpui_kit::base::{Button as BaseButton, Scrollbar};
use gpui_kit::component::WindowExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, div, px, relative, AnyElement, AnyView, App, AppContext, Context, Div, Entity,
    Focusable, FontWeight, HighlightStyle, Hsla, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Radians, Render, SharedString, StatefulInteractiveElement, StyleRefinement,
    Styled, Subscription, Transformation, WeakEntity, Window,
};
use gpui_transcript::{
    AwayChanged, Change, CodeColours, EmptyChanged, FoundChanged, Markdown, Pen, Row, RowsChanged,
    Style, Transcript,
};
use looks::*;
use questions::*;
use rows::*;
use serde_json::{json, Value};
use sikemux_view::catalog::ChatDriver;
use sikemux_view::chat::{
    AgentLetter, AgentNotice, ChatConnection, ChatHead, ChatMessage, ChatPage, ChatPart, ChatRole,
    ChatView, FiredRequest, LetterKind, MoveReason, NoticeSeverity, NoticeState, PartTree,
    PermissionAsk, RestoredPart, SubagentCard, SubagentState, TeamFold, TeamLine, ToolDetail,
    WorkFold,
};
use sikemux_view::layout::PaneKind;
use sikemux_view::questions::{AgentQuestion, QuestionState};
use sikemux_view::workspace::{ConfigPicker, WorkspaceAgent};
use sikemux_wire::protocol::{AgentStatus, ChatAttachment, ChatContext, ChatMark, PermissionMode};
use tokio::sync::mpsc::UnboundedSender;

use crate::agents::rows::AgentRow;
use crate::agents::setup::Installing;
use crate::calls::reply::About;
use crate::chat::composer::{Act, Composer, Notice, Strip};
use crate::core::{Ask, ChatAsk, ChatNews, Target};
use crate::icons::Icon;
use crate::picture::Picture;
use crate::tabs::shows;
use crate::theme::Tokens;
use crate::ui::{Button, IconButton, Variant};
use crate::workbench::actions::{TextSizeDecrease, TextSizeIncrease, TextSizeReset};
use crate::workbench::Workbench;
use crate::{motion, syntax, theme, ui};

mod announce;
mod app;
mod asked_by;
mod attach;
mod cards;
pub mod changes;
pub(crate) mod clip;
pub mod column;
pub mod composer;
mod composing;
mod content;
pub(crate) mod draft;
mod edit;
mod ended;
mod files;
mod find;
mod gestures;
mod handoff;
mod installing;
pub(crate) mod link;
mod listening;
pub(crate) mod live;
mod looks;
mod math;
mod mention;
mod mermaid;
mod moving;
mod passage;
mod pills;
mod rotation;
pub(crate) use attach::{
    agent_pill, agent_pill_of, context_chip, file_chip, named, named_agents, pill, site_icon,
    unknown_agent_pill, with_agent_chips, Made, Mention, SNIP_NAME,
};
pub use mention::Tray;
mod meta;
pub mod model_picker;
pub(crate) mod narrowed;
pub(crate) mod page;
mod questions;
mod rows;
mod schema;
mod shown;
mod sign_in_card;
pub(crate) use shown::{turn_picture, turn_picture_held};
pub(crate) mod status;
mod team;
mod tools;
pub(crate) mod vault_cards;
pub(crate) use installing::installs_moved;

mod worktree;

pub use attach::lasting;
pub(crate) use attach::{drop_hint, takes_drops};
pub use composing::{dictate, ComposeStage, ComposerView, Composing, Sent};
pub(crate) use composing::{drafting, mounted};
pub(crate) use mention::{AGENT, FILE, TRACKED};
pub(crate) use meta::clock;
pub use questions::{question_keys, Answering, Question};

/// Turns asked for each time the reader nears the top of what is held.
const PAGE_TURNS: u32 = 20;
/// The turns a chat holds while it follows its latest rows; earlier ones are dropped, and
/// paged back when the reader scrolls up to them.
const HELD_TURNS: usize = 40;
/// How many turns past `HELD_TURNS` gather before any are dropped, so rows go in batches.
const SLACK_TURNS: usize = 20;
/// The rows a chat holds above and below the one at the top of its view while the reader is
/// scrolled up, and how many more gather on either side before any are dropped.
const HELD_AROUND: usize = 150;
const SLACK_ROWS: usize = 50;
/// The most rows a chat following its latest rows holds, for a turn of many tool calls.
const HELD_ROWS: usize = 400;
/// The rows a subagent's card holds, its latest, as the core sends them.
const SUBAGENT_ROWS: usize = 40;

/// A text longer than this many characters shows its start, with a way to show the rest.
const LONG_TEXT: usize = 20_000;

/// One message as the core folded it, and the tree of each text it holds.
pub struct ChatRow {
    message: ChatMessage,
    docs: Vec<Doc>,
    /// Each text part that had sentences left out, with them back where they stood, drawn faint.
    restored: Vec<Doc>,
    /// The reader asked to see what was left out, so the row is drawn, and selected and copied
    /// from, with `restored` in place of those parts.
    left_out_shown: std::cell::Cell<bool>,
    /// The parts that left the row, or lost their card, and are drawn until the transcript lets
    /// them go.
    leaving: Vec<String>,
    /// The folds as the core sent them, which count none of the parts that left, while some are
    /// `leaving`.
    folds: Option<Folds>,
}

#[derive(Clone)]
struct Folds {
    work: Option<WorkFold>,
    team: Option<TeamFold>,
}

/// A text part's markdown, and its text's length in UTF-16 units, which the core's patches count.
struct Doc {
    part: String,
    markdown: Markdown,
    units: usize,
}

/// How long a chat stays attached once its tab leaves the front, so flicking between tabs
/// keeps them live while a long-hidden one stops streaming every change to the app.
const CHAT_RESTS_AFTER: Duration = Duration::from_secs(60);

impl Doc {
    fn new(part: &str, text: &str, md: Option<&PartTree>) -> Doc {
        let units = text.encode_utf16().count();
        let markdown = match md {
            Some(tree) => Markdown::new(&tree.blocks, units_of(tree.n)),
            None => Markdown::new(&paragraphs(text), units),
        };
        Doc {
            part: part.to_owned(),
            markdown,
            units,
        }
    }
}

impl Doc {
    /// A part drawn from a tree alone, which no patch ever writes on to.
    fn of_tree(part: &str, md: &PartTree) -> Doc {
        let units = units_of(md.n);
        Doc {
            part: part.to_owned(),
            markdown: Markdown::new(&md.blocks, units),
            units,
        }
    }

    fn from_markdown(part: &str, text: &str) -> Doc {
        Doc {
            part: part.to_owned(),
            markdown: crate::reading::render(text),
            units: text.encode_utf16().count(),
        }
    }
}

fn units_of(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// Text the core sends without a tree, as the paragraphs it was written in.
fn paragraphs(text: &str) -> Value {
    let lines = |paragraph: &str| -> Vec<Value> {
        let mut nodes = Vec::new();
        for (ix, line) in paragraph.lines().enumerate() {
            if ix > 0 {
                nodes.push(json!({ "t": "br" }));
            }
            nodes.push(json!(line));
        }
        nodes
    };
    Value::Array(
        text.split("\n\n")
            .filter(|paragraph| !paragraph.trim().is_empty())
            .map(|paragraph| json!({ "t": "p", "c": lines(paragraph) }))
            .collect(),
    )
}

fn text_of(part: &ChatPart) -> Option<(&str, Option<&PartTree>)> {
    match part {
        ChatPart::Text { text, md, .. } | ChatPart::Thought { text, md, .. } => {
            Some((text, md.as_ref()))
        }
        _ => None,
    }
}

fn doc_of(part: &ChatPart) -> Option<Doc> {
    if let ChatPart::Tool {
        sent: Some(sent), ..
    } = part
    {
        return Some(Doc::of_tree(part.id(), sent));
    }
    text_of(part).map(|(text, md)| Doc::new(part.id(), text, md))
}

impl ChatRow {
    /// The chat event that opened the row, which pages are asked from.
    fn first_event(&self) -> Option<u64> {
        self.message.from_event
    }

    fn opens_turn(&self) -> bool {
        self.message.role == ChatRole::User
    }

    fn new(message: ChatMessage) -> ChatRow {
        let mut row = ChatRow {
            message,
            docs: Vec::new(),
            restored: Vec::new(),
            left_out_shown: std::cell::Cell::new(false),
            leaving: Vec::new(),
            folds: None,
        };
        row.read_docs();
        row
    }

    /// The markdown of each text part, and of each message the agent or another one sent, which the row draws in place of its text.
    fn read_docs(&mut self) {
        let parts = self.message.parts.iter().filter_map(doc_of);
        let letters = self
            .message
            .letters
            .iter()
            .enumerate()
            .filter(|(_, letter)| letter.kind != LetterKind::Answer);
        let questions = self
            .message
            .letters
            .iter()
            .enumerate()
            .filter(|(_, letter)| letter.kind == LetterKind::Answer && !letter.question.is_empty())
            .map(|(ix, letter)| match &letter.question_tree {
                Some(tree) => Doc::of_tree(&question_doc(ix), tree),
                None => Doc::from_markdown(&question_doc(ix), &letter.question),
            });
        let bodies = self
            .message
            .letters
            .iter()
            .enumerate()
            .filter_map(|(ix, letter)| {
                let request = letter.trigger.as_ref()?.request.as_ref()?;
                Some(Doc::new(
                    &request_doc(ix),
                    &request.body,
                    Some(request.body_tree.as_ref()?),
                ))
            });
        self.docs =
            parts
                .chain(letters.map(|(ix, letter)| {
                    Doc::new(&letter_doc(ix), &letter.text, letter.tree.as_ref())
                }))
                .chain(questions)
                .chain(bodies)
                .collect();
    }

    fn doc(&self, part: &str) -> Option<&Doc> {
        self.docs.iter().find(|doc| doc.part == part)
    }

    /// The doc the row draws for `part`: what was left out of it put back while the reader
    /// asked to see it.
    fn shown_doc(&self, part: &str) -> Option<&Doc> {
        match self.left_out_shown.get() {
            true => self.restored(part).or_else(|| self.doc(part)),
            false => self.doc(part),
        }
    }

    /// The text part `part` with the sentences left out of it back in place, when any were.
    fn restored(&self, part: &str) -> Option<&Doc> {
        self.restored.iter().find(|doc| doc.part == part)
    }

    fn set_restored(&mut self, parts: &[RestoredPart]) {
        self.restored = parts
            .iter()
            .map(|part| Doc::of_tree(&part.part, &part.md))
            .collect();
    }

    fn put_part(&mut self, mut part: ChatPart) {
        if let Some(doc) = doc_of(&part) {
            match self.docs.iter_mut().find(|held| held.part == doc.part) {
                Some(held) => *held = doc,
                None => self.docs.push(doc),
            }
        }
        self.sent_folds();
        match self
            .message
            .parts
            .iter_mut()
            .find(|held| held.id() == part.id())
        {
            Some(held) => {
                self.leaving.retain(|left| left != part.id());
                if keeps_card(held, &mut part) {
                    self.leaving.push(part.id().to_owned());
                }
                *held = part;
            }
            None => self.message.parts.push(part),
        }
        self.keep_folds();
    }

    fn write(&mut self, part: &str, more: &str, md: Option<&Value>) {
        let Some(ChatPart::Text { text, .. } | ChatPart::Thought { text, .. }) =
            self.message.parts.iter_mut().find(|held| held.id() == part)
        else {
            return;
        };
        text.push_str(more);
        if let Some(doc) = self.docs.iter_mut().find(|doc| doc.part == part) {
            doc.units += more.encode_utf16().count();
            if let Some(md) = md {
                doc.markdown.write(md, doc.units);
            }
        }
    }

    /// Puts back the parts of `was` that left, and the cards of those that lost one, until the
    /// transcript says they can go.
    fn keep_leaving(&mut self, was: Vec<ChatPart>) {
        self.leaving.clear();
        let mut before: Option<String> = None;
        for mut part in was {
            let id = part.id().to_owned();
            let parts = &mut self.message.parts;
            match parts.iter_mut().find(|held| held.id() == id) {
                Some(held) => {
                    if keeps_card(&mut part, held) {
                        self.leaving.push(id.clone());
                    }
                }
                None => {
                    let at = (before.as_ref())
                        .and_then(|before| parts.iter().position(|held| held.id() == before));
                    parts.insert(at.map_or(0, |at| at + 1), part);
                    self.leaving.push(id.clone());
                }
            }
            before = Some(id);
        }
    }

    /// Puts the folds back as the core sent them.
    fn sent_folds(&mut self) {
        if let Some(folds) = self.folds.take() {
            self.message.fold = folds.work;
            self.message.team = folds.team;
        }
    }

    /// Counts the parts still `leaving` in the folds, as parts that stay in view.
    fn keep_folds(&mut self) {
        if self.leaving.is_empty() {
            return;
        }
        let ChatMessage {
            parts, fold, team, ..
        } = &mut self.message;
        self.folds = Some(Folds {
            work: fold.clone(),
            team: team.clone(),
        });
        let leaves = |part: &ChatPart| self.leaving.iter().any(|left| left == part.id());
        let sent: Vec<u64> = (0..)
            .zip(&*parts)
            .filter(|(_, part)| !leaves(part) || matches!(part, ChatPart::Tool { .. }))
            .map(|(at, _)| at)
            .collect();
        let place = |at: u64| {
            let held = usize::try_from(at).ok().and_then(|at| sent.get(at));
            held.copied().unwrap_or(parts.len() as u64)
        };
        let in_view = |shown: &[u64]| -> Vec<u64> {
            let shown: Vec<u64> = shown.iter().map(|at| place(*at)).collect();
            (0..)
                .zip(&*parts)
                .filter(|(at, part)| shown.contains(at) || leaves(part))
                .map(|(at, _)| at)
                .collect()
        };
        if let Some(fold) = fold {
            fold.from = place(fold.from);
            fold.shown = in_view(&fold.shown);
        }
        if let Some(team) = team {
            team.shown = in_view(&team.shown);
        }
    }

    fn set(&mut self, fields: changes::Fields<ChatMessage>, docs: bool) {
        self.sent_folds();
        let was = docs.then(|| self.message.parts.clone());
        let had_left_out = self.message.left_out.clone();
        for field in fields {
            field(&mut self.message);
        }
        if let Some(was) = was {
            self.keep_leaving(was);
        }
        self.keep_folds();
        // A part's own tree is the one it arrived with; its text's later patches live only
        // in its doc, so the docs are read again only when the parts themselves changed.
        if docs {
            self.read_docs();
        }
        if docs || self.message.left_out != had_left_out {
            self.restored.clear();
        }
    }
}

impl Row for ChatRow {
    fn id(&self) -> &str {
        &self.message.id
    }

    fn docs(&self) -> Vec<&Markdown> {
        if !self.message.letters.is_empty() {
            return (0..self.message.letters.len())
                .filter_map(|ix| {
                    self.doc(&letter_doc(ix))
                        .or_else(|| self.doc(&question_doc(ix)))
                })
                .map(|doc| &doc.markdown)
                .collect();
        }
        self.message
            .parts
            .iter()
            .filter_map(|part| self.shown_doc(part.id()))
            .map(|doc| &doc.markdown)
            .collect()
    }

    /// Find reads the chat's prose, as on the Mac: not the agent's thinking, nor a message
    /// another agent sent.
    fn findable(&self, doc: usize) -> bool {
        self.message.letters.is_empty()
            && self
                .message
                .parts
                .iter()
                .filter(|part| self.doc(part.id()).is_some())
                .nth(doc)
                .is_some_and(|part| matches!(part, ChatPart::Text { .. }))
    }

    fn doc_name(&self, doc: usize) -> Option<&str> {
        self.doc_parts().nth(doc)
    }

    fn doc_named(&self, name: &str) -> Option<usize> {
        self.doc_parts().position(|part| part == name)
    }

    fn letting_go(&self) -> bool {
        !self.leaving.is_empty()
    }

    fn let_go(&mut self) {
        self.sent_folds();
        let leaving = std::mem::take(&mut self.leaving);
        self.message.parts.retain_mut(|part| {
            if !leaving.iter().any(|left| left == part.id()) {
                return true;
            }
            match part {
                ChatPart::Tool { page, .. } => {
                    *page = None;
                    true
                }
                _ => false,
            }
        });
        self.read_docs();
    }
}

/// Keeps the card `held` draws on `part`, which comes without it. Answers whether it had one.
fn keeps_card(held: &mut ChatPart, part: &mut ChatPart) -> bool {
    let (ChatPart::Tool { page: held, .. }, ChatPart::Tool { page, .. }) = (held, part) else {
        return false;
    };
    let leaves = held.is_some() && page.is_none();
    if leaves {
        *page = held.take();
    }
    leaves
}

impl ChatRow {
    /// The parts with a doc, in the order `docs` gives them; a message from another agent's
    /// letters are not parts, so it has none.
    fn doc_parts(&self) -> impl Iterator<Item = &str> {
        let parts = match self.message.letters.is_empty() {
            true => self.message.parts.as_slice(),
            false => &[],
        };
        parts
            .iter()
            .map(ChatPart::id)
            .filter(|part| self.doc(part).is_some())
    }
}

fn letter_doc(ix: usize) -> String {
    format!("letter-{ix}")
}

fn question_doc(ix: usize) -> String {
    format!("letter-{ix}-question")
}

/// The doc of the body of the webhook request that fired letter `ix`'s trigger.
fn request_doc(ix: usize) -> String {
    format!("letter-{ix}-request")
}

actions!(
    questions,
    [
        PreviousChoice,
        NextChoice,
        PreviousQuestion,
        NextQuestion,
        Confirm
    ]
);
actions!(chat, [FindInChat]);
actions!(
    composer,
    [
        OlderPrompt,
        NewerPrompt,
        StopTurn,
        TakeSuggestion,
        CancelEdit,
        StashPrompt
    ]
);

/// Picks the choice at this index of the question on show, from its number key.
#[derive(Clone, PartialEq, gpui::Action)]
#[action(name = "questions.choose", no_json)]
pub struct Choose(pub usize);

/// Binds a transcript's keys, the composer's, and those the open question in front takes while
/// the draft is empty, whether the draft or something else in the chat holds the focus. The
/// question's come last, so they win over the composer's while it asks.
pub fn install(cx: &mut App) {
    gpui_transcript::init(cx);
    crate::ui::find_bar::install(cx);
    let find = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    cx.bind_keys([KeyBinding::new(find, FindInChat, Some("Chat"))]);
    let mut bindings = vec![
        KeyBinding::new("up", OlderPrompt, Some("ChatComposer > Input")),
        KeyBinding::new("down", NewerPrompt, Some("ChatComposer > Input")),
        KeyBinding::new("escape", StopTurn, Some("ChatComposer > Input")),
        KeyBinding::new("tab", TakeSuggestion, Some("ChatComposer > Input")),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-s"
            } else {
                "ctrl-s"
            },
            StashPrompt,
            Some("ChatComposer"),
        ),
    ];
    for context in ["QuestionDock > Input", "QuestionDock"] {
        bindings.extend(
            ["1", "2", "3", "4", "5", "6", "7", "8", "9"]
                .into_iter()
                .enumerate()
                .map(|(choice, key)| KeyBinding::new(key, Choose(choice), Some(context))),
        );
        bindings.extend([
            KeyBinding::new("up", PreviousChoice, Some(context)),
            KeyBinding::new("down", NextChoice, Some(context)),
            KeyBinding::new("left", PreviousQuestion, Some(context)),
            KeyBinding::new("right", NextQuestion, Some(context)),
            KeyBinding::new("enter", Confirm, Some(context)),
        ]);
    }
    bindings.extend([KeyBinding::new(
        "escape",
        CancelEdit,
        Some("MessageEditor > Input"),
    )]);
    cx.bind_keys(bindings);
    crate::ui::list_picker::bind(
        "ComposerMenu > Input",
        crate::ui::list_picker::Tab::Chooses,
        cx,
    );
}

/// What a key asks of the question on show.
#[derive(Clone, Copy, PartialEq)]
pub enum Press {
    Choose(usize),
    Up,
    Down,
    Left,
    Right,
    Pick,
}

#[derive(Default)]
pub(super) struct RowIndex {
    subagent_cards: HashMap<String, (usize, usize)>,
    prev_ended_at: Vec<u64>,
    dirty: bool,
}

impl RowIndex {
    fn sync(&mut self, rows: &[ChatRow]) {
        if !self.dirty && self.prev_ended_at.len() == rows.len() {
            return;
        }
        self.dirty = false;
        self.subagent_cards.clear();
        self.prev_ended_at.clear();
        self.prev_ended_at.reserve(rows.len());
        let mut prev_ended = 0u64;
        for (row_ix, row) in rows.iter().enumerate() {
            self.prev_ended_at.push(prev_ended);
            if let Some(end) = row.message.ended_at {
                prev_ended = end;
            }
            for (part_ix, part) in row.message.parts.iter().enumerate() {
                if let ChatPart::Subagent { subagent, .. } = part {
                    if !self
                        .subagent_cards
                        .get(&subagent.session_id)
                        .is_some_and(|&(prev_row, _)| prev_row == row_ix)
                    {
                        self.subagent_cards
                            .insert(subagent.session_id.clone(), (row_ix, part_ix));
                    }
                }
            }
        }
    }

    pub(super) fn subagent_card(&self, session: &str) -> Option<(usize, usize)> {
        self.subagent_cards.get(session).copied()
    }

    pub(super) fn prev_ended_at(&self) -> &[u64] {
        &self.prev_ended_at
    }
}

/// What the rows of a chat are drawn with beside their own content: what the reader
/// opened, each subagent's rows, and whether a turn is running.
#[derive(Default)]
struct Reading {
    /// The finished turns and subagents the reader opened, by their first row or session.
    opened: HashSet<String>,
    tools: tools::Opened,
    /// Each subagent's rows, by its session.
    subagents: HashMap<String, Vec<ChatRow>>,
    /// A turn is running, so the last row's run of calls stays open. Shared with the chat's
    /// diagrams, which read it while the rows are being drawn.
    running: Rc<Cell<bool>>,
    /// The chat takes a sent message written again.
    editable: bool,
    editing: Option<edit::Editing>,
    /// The host no longer keeps the turns before the first row.
    earlier_lost: bool,
    /// Rows whose text streamed in while the chat was open, which never fold.
    streamed: HashSet<String>,
    /// Long texts the reader asked to see the rest of, by row and part.
    unfolded: HashSet<SharedString>,
    /// The find bar is looking for something, so every long text shows all of itself.
    finding: bool,
    /// The runs of messages between agents the reader opened, and whether all of each shows,
    /// by the run.
    teams: HashMap<String, bool>,
    /// The pages the chat's turns changed, as the core took them, kept ordered by turn.
    shown: Vec<sikemux_view::shown::TurnShown>,
    row_index: RowIndex,
    /// The whole briefs fresh sessions started from that the reader asked to read, by when
    /// each started, or why it could not be read.
    briefs: HashMap<u64, Result<sikemux_view::chat::RotationBrief, String>>,
    /// The paragraph or list item the pointer is over, by its text and its place in the text.
    quoting: Option<(SharedString, usize)>,
    /// The reply button the pointer is over, by its text and its place in the text.
    quoting_button: Option<(SharedString, usize)>,
}

impl Reading {
    fn folds(&self, row: &str, part: &SharedString) -> bool {
        !self.finding && !self.streamed.contains(row) && !self.unfolded.contains(part)
    }

    fn toggle(&mut self, id: &str) {
        if !self.opened.remove(id) {
            self.opened.insert(id.to_owned());
        }
    }

    fn toggle_team(&mut self, id: &str) {
        if self.teams.remove(id).is_none() {
            self.teams.insert(id.to_owned(), false);
        }
    }

    fn team_open(&self, id: &str) -> bool {
        self.teams.contains_key(id)
    }

    fn team_all(&self, id: &str) -> bool {
        self.teams.get(id).copied().unwrap_or(false)
    }
}

/// What the transcript draws after its last row.
struct Footer {
    bench: WeakEntity<Workbench>,
    agent: String,
    calls: Entity<crate::calls::InChat>,
    activity: AnyView,
    _calls: Subscription,
    _vault: Subscription,
}

impl Footer {
    fn new(
        bench: WeakEntity<Workbench>,
        agent: String,
        calls: Entity<crate::calls::InChat>,
        activity: AnyView,
        vault: &Entity<()>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _calls = cx.observe(&calls, |_, _, cx| cx.notify());
        let _vault = cx.observe(vault, |_, _, cx| cx.notify());
        Self {
            bench,
            agent,
            calls,
            activity,
            _calls,
            _vault,
        }
    }
}

impl Render for Footer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (settled, open) = {
            let calls = self.calls.read(cx);
            (calls.settled(cx), calls.open(self.calls.downgrade(), cx))
        };
        let vault = self.bench.upgrade().and_then(|bench| {
            let cards = vault_cards::cards_for(bench.read(cx), &self.agent, bench.downgrade(), cx);
            (!cards.is_empty()).then(|| {
                div()
                    .w_full()
                    .pt(crate::theme::SPACE_3)
                    .flex()
                    .flex_col()
                    .gap(crate::theme::SPACE_3)
                    .children(cards)
            })
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .pb(px(status::END_SPACE))
            .children(settled)
            .child(self.activity.clone())
            .children(open)
            .children(vault)
    }
}

/// How much news of a new chat is kept while its tab has not come. A chat with more is attached
/// to again once it has a tab.
const MOST_ARRIVING: usize = 64;

/// The chats the window holds and what waits on them.
#[derive(Default)]
pub struct Chats {
    /// The chats of the agents with a tab open, by agent id.
    pub open: HashMap<String, Chat>,
    /// A new chat whose tab has not come yet, and what the core has said of it since it was
    /// attached to.
    pub(crate) arriving: Option<(String, Vec<ChatNews>)>,
    /// The chat in front and whether its session was ready when its draft last took the keys.
    pub(crate) focused: Option<(String, bool)>,
    /// The chat that was in front when the window last settled, so one coming forward takes
    /// the keys even from the rail, a terminal or a closing picker.
    pub(crate) front: Option<String>,
    /// Text handed to agents whose composer is not made yet, put in once it is.
    pub(crate) deliveries: HashMap<String, String>,
    /// What to find in chats opened from a search of what was said, once each one shows.
    pub(crate) finds: HashMap<String, String>,
    /// Files and the notes about them handed to agents whose composer is not made yet.
    pub(crate) held_files: HashMap<String, (Vec<PathBuf>, Vec<ChatContext>)>,
    /// The composers the open calls are answered with on their page, by what names each.
    pub(crate) replies: HashMap<String, Composing>,
    /// Pictures made in the app while the chat they go to starts.
    pub(crate) pictures_for_new_chat: Option<Vec<attach::Made>>,
    /// Lets go of the chats out of sight once they have been for a while, counted from when
    /// the chat now in front came there.
    pub(crate) resting: Option<(Option<String>, gpui_kit::Task<()>)>,
}

/// A chat the window shows: its rows in a transcript, how it stands, its
/// subagents' rows, and where in the core's changes it has got to.
pub struct Chat {
    pub transcript: Entity<Transcript<ChatRow>>,
    /// Swapped for new looks when the theme changes, which the transcript's rows draw with.
    looks: Rc<RefCell<Rc<Looks>>>,
    /// The chat's text size, as a share of its designed size.
    scale: f32,
    _theming: Subscription,
    /// The stage draws the welcome in an empty chat's place, and the activity line reads the
    /// last row, so both hear when the rows change.
    _rows: [Subscription; 2],
    /// The stage draws the find bar's count and the way back to the latest rows, so it hears
    /// when what was found changes and when the reader scrolls away from the end.
    _found: [Subscription; 2],
    /// The find bar over the transcript, while it is open.
    pub finding: Option<find::Finding>,
    plan_open: bool,
    /// The line under the last row saying what the agent is doing.
    activity_line: Entity<status::Activity>,
    /// What a screen reader hears of the turn as it runs.
    announcer: Entity<announce::Announcer>,
    /// The calls the agent asks: settled notices above the activity line, open calls below it.
    calls: Entity<crate::calls::InChat>,
    /// The core of the host the agent runs on, which every ask of the chat goes to.
    pub target: Target,
    /// The head as last changed.
    pub(crate) state: Option<ChatHead>,
    /// The head changed since the window last drew what stands around the rows.
    head_moved: bool,
    reader: Entity<Reading>,
    /// Opened calls whose detail is older than the call, to ask the core for again.
    wanted: Vec<String>,
    pub mark: Option<ChatMark>,
    older_before: Option<u64>,
    asked_earlier: bool,
    /// The rows after `newer_after` were dropped while the reader was scrolled up, so only the
    /// head follows the live chat and `mark` stays where it was then; the chat attaches again
    /// from it once the reader pages back down to the live rows.
    detached: bool,
    newer_after: Option<u64>,
    asked_later: bool,
    /// What the person writes to the agent, made once the window can make it.
    pub composer: Option<Composing>,
    /// The answers picked for the agent's open questions, sent once each has one.
    picks: HashMap<String, Pick>,
    /// What the person typed for each open question and left unsent, put back when it shows again.
    typed: HashMap<String, String>,
    /// The question the composer's draft belongs to.
    drafted_for: Option<String>,
    /// The open question on show, once the person chose one.
    shown: Option<String>,
    /// The first open question when the person folded them away; another coming first unfolds them.
    folded: Option<String>,
    /// The groups of live work over the composer the reader folded away, by kind.
    groups_folded: HashSet<String>,
    /// The cards the agent waits on as last drawn, to bring new ones in and fold answered ones away.
    waiting_seen: RefCell<motion::ListMemory<Waiting>>,
    /// The choice of the open question on show the arrow keys moved to.
    cursor: Option<(String, usize)>,
    /// The sent prompt the arrows brought back into the draft, and what was typed before.
    recalled: Option<(usize, String)>,
    /// The permission request a reply went to, until the core took it.
    replying: Option<String>,
    /// The background tasks asked to stop, until the core took each ask.
    stopping: HashSet<String>,
    /// The questions whose answers went to the core, until it took them.
    answering: HashSet<String>,
    /// A message went while the agent was not ready, so the chat says it is on its way; until
    /// then it warms up unseen.
    pub awaits_agent: bool,
    /// The menu of a file a message names, while it is open.
    file_menu: Option<files::FileMenu>,
    /// Out of sight long enough to stop following the core, which it attaches to again from
    /// its mark once it shows.
    pub resting: bool,
    /// When the person sent the first message of this new chat, so its welcome leaves rather
    /// than vanishing; a chat filled by its own history never has one.
    first_sent: Cell<Option<std::time::Instant>>,
    /// Its agent's record names the session a turn ran in, so until the core first answers
    /// the chat is drawn as one with messages, never as a new one.
    pub(crate) said: bool,
    /// The person's ask the chat shows alone, while it shows one.
    pub(crate) narrowed: Option<narrowed::Narrowed>,
    /// Rows of other asks came while it showed one alone.
    pub(crate) outside: bool,
    /// The rows of the ask shown alone it has been given since it began showing it.
    ask_rows: usize,
}

impl Chat {
    /// The core's latest pictures of the page at `page`, as this chat's turns took it.
    pub(crate) fn pictures_of(&self, page: &str) -> Option<sikemux_view::shown::PageShown> {
        let turns = &self.state.as_ref()?.shown;
        (turns.iter().rev())
            .flat_map(|turn| turn.pages.iter())
            .find(|shown| shown.page == page)
            .cloned()
    }

    pub fn new(
        agent: String,
        provider: &str,
        bench: WeakEntity<Workbench>,
        target: Target,
        cards: Entity<crate::calls::Cards>,
        vault_signal: &Entity<()>,
        cx: &mut App,
    ) -> Chat {
        let reader = cx.new(|_| Reading::default());
        let running = reader.read(cx).running.clone();
        let stage = bench.clone();
        let calls = cx
            .new(|cx| crate::calls::InChat::new(bench.clone(), cards, target.clone(), &agent, cx));
        let chat = agent.clone();
        let looks = Rc::new(RefCell::new(Rc::new(Looks::new(
            Tokens::get(cx),
            provider,
            (reader.clone(), running),
            (bench.clone(), target.asks().clone()),
            agent.clone(),
            Rc::default(),
        ))));
        let (kept_looks, text) = (looks.clone(), looks.borrow().styles.borrow().text.clone());
        let transcript = cx.new(|cx| {
            cx.observe(&reader, |_, _, cx| cx.notify()).detach();
            Transcript::new(
                Vec::new(),
                text,
                move |rows, ix, pen, window, cx| {
                    let looks = looks.borrow().clone();
                    looks.reader.clone().update(cx, |reading, cx| {
                        reading.row_index.sync(rows);
                        row(
                            rows,
                            ix,
                            pen,
                            &Drawn {
                                looks: &looks,
                                reading,
                            },
                            window,
                            cx,
                        )
                    })
                },
                cx,
            )
            .on_reach_top({
                let (bench, agent) = (bench.clone(), agent.clone());
                move |_, cx| {
                    bench.update(cx, |bench, _| bench.ask_earlier(&agent)).ok();
                }
            })
            .on_reach_bottom(move |_, cx| {
                bench.update(cx, |bench, _| bench.ask_later(&agent)).ok();
            })
            .rise_in(crate::motion::ease_out())
        });
        let redraw = |stage: &WeakEntity<Workbench>, cx: &mut App| {
            stage
                .update(cx, |bench, cx| bench.parts.redraw_stage(cx))
                .ok();
        };
        let found = [
            {
                let stage = stage.clone();
                cx.subscribe(&transcript, move |_, _: &FoundChanged, cx| {
                    redraw(&stage, cx)
                })
            },
            {
                let stage = stage.clone();
                cx.subscribe(&transcript, move |_, _: &AwayChanged, cx| {
                    redraw(&stage, cx)
                })
            },
        ];
        let rows_changed = {
            let stage = stage.clone();
            let chat = chat.clone();
            let reader = reader.clone();
            cx.subscribe(&transcript, move |_, _: &RowsChanged, cx| {
                reader.update(cx, |reading, _| reading.row_index.dirty = true);
                stage
                    .update(cx, |bench, cx| {
                        if let Some(chat) = bench.chats.open.get_mut(&chat) {
                            chat.follow_activity(cx);
                            chat.trim(cx);
                        }
                    })
                    .ok();
            })
        };
        let emptied = {
            let stage = stage.clone();
            cx.subscribe(&transcript, move |_, _: &EmptyChanged, cx| {
                stage
                    .update(cx, |bench, cx| bench.parts.redraw_stage(cx))
                    .ok();
            })
        };
        let theming = cx.observe_global::<Tokens>({
            let (looks, transcript) = (kept_looks.clone(), transcript.downgrade());
            let (provider, asks) = (provider.to_owned(), target.asks().clone());
            move |cx| {
                let old = looks.borrow().clone();
                let mut new = Looks::new(
                    Tokens::get(cx),
                    &provider,
                    (old.reader.clone(), old.running.clone()),
                    (old.bench.clone(), asks.clone()),
                    old.agent.clone(),
                    old.files.clone(),
                );
                new.pictures = old.pictures.clone();
                let style = new.rescale(old.scale.get());
                *looks.borrow_mut() = Rc::new(new);
                transcript
                    .update(cx, |transcript, cx| transcript.restyle(style, cx))
                    .ok();
            }
        });
        let activity_line = cx.new(|_| status::Activity::new(provider, target.clone()));
        let footer = cx.new(|cx| {
            Footer::new(
                stage.clone(),
                chat.clone(),
                calls.clone(),
                activity_line.clone().into(),
                vault_signal,
                cx,
            )
        });
        transcript.update(cx, |transcript, cx| transcript.set_footer(footer, cx));
        Chat {
            transcript,
            looks: kept_looks,
            scale: 1.,
            _theming: theming,
            _found: found,
            finding: None,
            plan_open: false,
            first_sent: Cell::new(None),
            activity_line,
            announcer: cx.new(|_| announce::Announcer::default()),
            calls,
            target,
            _rows: [emptied, rows_changed],
            state: None,
            head_moved: false,
            reader,
            wanted: Vec::new(),
            mark: None,
            older_before: None,
            asked_earlier: false,
            detached: false,
            newer_after: None,
            asked_later: false,
            composer: None,
            picks: HashMap::new(),
            typed: HashMap::new(),
            drafted_for: None,
            shown: None,
            folded: None,
            groups_folded: HashSet::new(),
            waiting_seen: RefCell::default(),
            cursor: None,
            recalled: None,
            replying: None,
            stopping: HashSet::new(),
            answering: HashSet::new(),
            awaits_agent: false,
            file_menu: None,
            resting: false,
            said: false,
            narrowed: None,
            outside: false,
            ask_rows: 0,
        }
    }

    pub(crate) fn resume_mark(&self) -> Option<ChatMark> {
        (!self.detached).then(|| self.mark.clone()).flatten()
    }

    /// What the core answered an attach with. A chat that can't be attached to while it holds
    /// rows from its middle, such as one asleep, asks for its latest rows instead.
    fn attached(
        &mut self,
        agent: &str,
        attachment: ChatAttachment,
        cx: &mut App,
    ) -> Option<ChatAsk> {
        if let ChatAttachment::Missing = attachment {
            let feed = self.mark.as_ref().filter(|_| self.detached)?.feed.clone();
            return Some(ChatAsk::Latest {
                agent: agent.to_owned(),
                feed,
            });
        }
        (self.detached, self.newer_after, self.asked_later) = (false, None, false);
        match attachment {
            ChatAttachment::Live { view, mark } => {
                match serde_json::from_value::<ChatView>(view) {
                    Ok(view) => self.show(view, cx),
                    Err(error) => eprintln!("sikemux: the core's chat view does not read: {error}"),
                }
                self.mark = Some(mark);
            }
            ChatAttachment::Resumed { changes, mark } => match changes::read(changes) {
                Ok(changes) => {
                    self.apply_all(changes, cx);
                    self.mark = Some(mark);
                }
                Err(error) => {
                    eprintln!("sikemux: the core's chat changes do not read: {error}");
                    self.mark = None;
                    return Some(ChatAsk::Attach {
                        agent: agent.to_owned(),
                        since: None,
                    });
                }
            },
            ChatAttachment::Missing => {}
        }
        None
    }

    /// Applies the changes numbered `seq`, and says whether the chat must attach again from
    /// its mark: some came before them, or they did not read.
    fn changed(&mut self, seq: u64, changes: Result<Vec<Changed>, String>, cx: &mut App) -> bool {
        let changes = match changes {
            Ok(changes) => changes,
            Err(error) => {
                eprintln!("sikemux: the core's chat changes do not read: {error}");
                return self.mark.is_some() && !self.detached;
            }
        };
        if self.detached {
            let changes = changes
                .into_iter()
                .filter(|change| matches!(change, Changed::Head { .. } | Changed::View { .. }));
            self.apply_all(changes.collect(), cx);
            return false;
        }
        let Some(mark) = self.mark.as_mut() else {
            return false;
        };
        if seq <= mark.seq {
            return false;
        }
        let follows = changes.first().and_then(Changed::follows);
        if seq != mark.seq + 1 && follows != Some(mark.seq) {
            return true;
        }
        mark.seq = seq;
        self.apply_all(changes, cx);
        false
    }

    fn show(&mut self, view: ChatView, cx: &mut App) {
        let subagents = rows_by_session(view.subagents);
        self.reader.update(cx, |reading, cx| {
            reading.subagents = subagents;
            cx.notify();
        });
        self.state = Some(view.head);
        self.head_moved = true;
        self.follow_head(cx);
        self.older_before = view.older_before;
        self.asked_earlier = false;
        (self.detached, self.newer_after, self.asked_later) = (false, None, false);
        let rows = self.of_ask(view.rows);
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(Change::Reset(rows), cx)
        });
    }

    /// What the core sent of a tool call the reader opened.
    fn detail(&mut self, tool: String, detail: ToolDetail, cx: &mut App) {
        self.reader.update(cx, |reading, cx| {
            reading.tools.held(tool, detail);
            cx.notify();
        });
    }

    /// What the core sent of a message whose left-out sentences the reader asked to see.
    fn left_out(&mut self, message: String, parts: Vec<RestoredPart>, cx: &mut App) {
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(
                Change::Update(
                    message.into(),
                    Box::new(move |row| row.set_restored(&parts)),
                ),
                cx,
            );
            transcript.list().remeasure();
        });
    }

    /// Open left-out rows whose restored text has not been fetched from the core yet.
    fn wanted_left_out(&self, cx: &App) -> Vec<String> {
        let opened = &self.reader.read(cx).opened;
        if opened.is_empty() {
            return Vec::new();
        }
        self.transcript
            .read(cx)
            .rows()
            .iter()
            .filter(|row| {
                !row.message.left_out.is_empty()
                    && row.restored.is_empty()
                    && opened.contains(&rows::left_out_key(row))
            })
            .map(|row| row.id().to_owned())
            .collect()
    }

    /// Takes what the core sent about this chat, other than what a find found, and asks it
    /// for what that leaves missing.
    pub fn hear(&mut self, agent: &str, news: ChatNews, cx: &mut App) {
        let ask = |chat: &Self, ask: ChatAsk| chat.target.ask(Ask::Chat(ask));
        match news {
            ChatNews::Attached(attachment) | ChatNews::Arrived(attachment) => {
                if let Some(next) = self.attached(agent, attachment, cx) {
                    ask(self, next);
                }
            }
            ChatNews::Taken(attachment) => {
                if let Some(composing) = self.composer.as_mut() {
                    if matches!(composing.stage, ComposeStage::Sent(_)) {
                        composing.stage = ComposeStage::Writing;
                    }
                }
                if let Some(next) = attachment.and_then(|it| self.attached(agent, it, cx)) {
                    ask(self, next);
                }
            }
            ChatNews::Changes { seq, changes } => {
                if self.changed(seq, changes, cx) {
                    let since = self.mark.clone();
                    ask(
                        self,
                        ChatAsk::Attach {
                            agent: agent.to_owned(),
                            since,
                        },
                    );
                }
                for tool in self.wanted() {
                    ask(
                        self,
                        ChatAsk::Detail {
                            agent: agent.to_owned(),
                            tool,
                        },
                    );
                }
                for message in self.wanted_left_out(cx) {
                    ask(
                        self,
                        ChatAsk::LeftOut {
                            agent: agent.to_owned(),
                            message,
                        },
                    );
                }
            }
            ChatNews::Page(page) => {
                self.page(page, cx);
                if let Some(next) = self.more_of_ask(agent) {
                    ask(self, next);
                }
            }
            ChatNews::Later(page) => {
                if let Some(next) = self.later_page(agent, page, cx) {
                    ask(self, next);
                }
            }
            ChatNews::Around(page) => self.around_page(page, cx),
            ChatNews::Latest(page) => {
                self.latest_page(page, cx);
                if let Some(next) = self.more_of_ask(agent) {
                    ask(self, next);
                }
            }
            ChatNews::Found { .. } => {}
            ChatNews::Detail { tool, detail } => self.detail(tool, detail, cx),
            ChatNews::LeftOut { message, parts } => self.left_out(message, parts, cx),
            ChatNews::Replied { request, error } => self.replied(&request, error),
            ChatNews::TaskStopped { task, error } => self.task_stopped(&task, error),
            ChatNews::Refused { error, text } => {
                if let Some(composing) = self.composer.as_mut() {
                    composing.refusal = Some(error.into());
                    let held = match std::mem::take(&mut composing.stage) {
                        ComposeStage::Sent(sent) if sent.content.text().trim() == text => {
                            Some(sent)
                        }
                        _ => None,
                    };
                    composing.stage = ComposeStage::Returned(held.unwrap_or_else(|| Sent {
                        content: text.into(),
                        attachments: Vec::new(),
                        context: Vec::new(),
                        tracked_context: HashMap::new(),
                    }));
                }
                self.head_moved = true;
            }
        }
    }

    /// The tool calls whose detail to ask the core for again.
    fn wanted(&mut self) -> Vec<String> {
        std::mem::take(&mut self.wanted)
    }

    /// Keeps what the rows draw of how the chat stands in step with its head.
    fn follow_head(&mut self, cx: &mut App) {
        if self.ready() {
            self.awaits_agent = false;
        }
        let running = self.running();
        let editable = self.state.as_ref().is_some_and(|head| {
            head.capabilities.editing && head.connection == ChatConnection::Ready && !head.running
        });
        let earlier_lost = self.state.as_ref().is_some_and(|head| head.earlier_lost);
        let mut shown = (self.state.as_ref()).map_or_else(Vec::new, |head| head.shown.clone());
        shown.sort_by_key(|turn| turn.turn);
        self.reader.update(cx, |reading, cx| {
            if reading.shown != shown {
                reading.shown = shown;
                cx.notify();
            }
            let now = (running, editable, earlier_lost);
            let was = (
                reading.running.get(),
                reading.editable,
                reading.earlier_lost,
            );
            if was != now {
                reading.running.set(running);
                (reading.editable, reading.earlier_lost) = (editable, earlier_lost);
                cx.notify();
            }
        });
        self.follow_activity(cx);
    }

    /// Says on the line under the last row what the agent is doing, from the head and the
    /// rows as they stand; the rows land only when the transcript draws, so this runs again then.
    fn follow_activity(&self, cx: &mut App) {
        let doing = self.activity().map(|doing| {
            if self.live_run_shown(cx) {
                doing.without_what()
            } else {
                doing
            }
        });
        let turn = (self.state.as_ref())
            .and_then(|head| head.turn.as_ref())
            .filter(|_| !self.is_new(cx));
        let step = doing.as_ref().map(status::Doing::whole);
        self.activity_line.update(cx, |activity, cx| {
            activity.set_turn(turn, cx);
            activity.set(doing, cx)
        });
        let transcript = self.transcript.clone();
        self.announcer.update(cx, |announcer, cx| {
            if announcer.follow(turn, transcript.read(cx).rows(), step) {
                cx.notify();
            }
        });
    }

    /// Whether the run holding the running call is open, so its line already says what runs.
    fn live_run_shown(&self, cx: &App) -> bool {
        let Some(active) = self
            .state
            .as_ref()
            .and_then(|head| head.active_tool.as_deref())
        else {
            return false;
        };
        let transcript = self.transcript.read(cx);
        let Some(row) = transcript.rows().last() else {
            return false;
        };
        let parts = &row.message.parts;
        let Some(at) = parts.iter().position(|part| part.id() == active) else {
            return false;
        };
        let head = (parts.iter().take(at + 1))
            .rev()
            .take_while(|part| {
                matches!(
                    part,
                    ChatPart::Tool {
                        page: None,
                        gif: None,
                        ..
                    }
                )
            })
            .last();
        head.is_some_and(|head| {
            self.reader
                .read(cx)
                .tools
                .run_open(head.id())
                .unwrap_or(true)
        })
    }

    /// Keeps what the reader sees where it is while a fold opens or closes below its top.
    pub(crate) fn hold_place(&self, cx: &mut App) {
        self.transcript
            .update(cx, |transcript, cx| transcript.hold_place(cx));
    }

    /// While the find bar looks for something, long texts show all of themselves so every
    /// place it finds can be seen.
    pub fn unfold_for_find(&self, on: bool, cx: &mut App) {
        if self.reader.read(cx).finding == on {
            return;
        }
        self.reader.update(cx, |reading, cx| {
            reading.finding = on;
            cx.notify();
        });
        self.transcript.read(cx).list().remeasure();
    }

    /// The core took the reply to `request`, or says why not; a request that went
    /// meanwhile needs no telling.
    fn replied(&mut self, request: &str, error: Option<String>) {
        if self.replying.as_deref() == Some(request) {
            self.replying = None;
        }
        self.failed(error);
    }

    /// Whether nothing the person did waits on the core's answer, so the chat can stop
    /// following it while out of sight.
    pub fn can_rest(&self) -> bool {
        self.answering.is_empty()
            && self.stopping.is_empty()
            && self.replying.is_none()
            && !self.awaits_agent
            && self
                .composer
                .as_ref()
                .is_none_or(|composing| !composing.stage.waits())
    }

    /// The core took the ask to stop `task`, or says why not.
    fn task_stopped(&mut self, task: &str, error: Option<String>) {
        self.stopping.remove(task);
        self.failed(error);
    }

    fn failed(&mut self, error: Option<String>) {
        if let (Some(error), Some(composing)) = (error, self.composer.as_mut()) {
            composing.refusal = Some(error.into());
        }
        self.head_moved = true;
    }

    fn forget_choices(&mut self) {
        if let Some(state) = self.state.as_mut() {
            state.model = None;
            state.effort = None;
            state.speed = None;
        }
        self.head_moved = true;
    }

    /// Whether the head changed since this was last asked.
    pub fn take_head_moved(&mut self) -> bool {
        std::mem::take(&mut self.head_moved)
    }

    /// When the newest row that says when it was written was, which a call answered after
    /// stays under as a line saying so.
    fn last_said(&self, cx: &App) -> u64 {
        (self.transcript.read(cx).rows().iter().rev())
            .find_map(|row| row.message.ended_at.or(row.message.sent_at))
            .unwrap_or(0)
    }

    /// Draws the chat's text at `scale` times its designed size.
    pub fn rescale(&mut self, scale: f32, cx: &mut App) {
        if scale == self.scale {
            return;
        }
        self.scale = scale;
        let style = self.looks.borrow().rescale(scale);
        self.transcript
            .update(cx, |transcript, cx| transcript.restyle(style, cx));
    }

    /// Lays its rows out again at the column width the person set.
    pub fn widen(&self, cx: &mut App) {
        self.transcript
            .update(cx, |transcript, cx| transcript.remeasure(cx));
    }

    /// What the messages waiting behind the running turn say.
    pub fn waiting(&self) -> Vec<String> {
        self.state.as_ref().map_or(Vec::new(), |head| {
            head.queued
                .iter()
                .map(|queued| queued.text.trim().to_owned())
                .filter(|text| !text.is_empty())
                .collect()
        })
    }

    /// The agent's session is up and takes messages.
    pub fn ready(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|head| head.connection == ChatConnection::Ready)
    }

    pub fn running(&self) -> bool {
        self.state.as_ref().is_some_and(|head| head.running)
    }

    /// When the chat sends its stopped message again, as its usage limit resets then.
    pub fn resumes_at(&self) -> Option<u64> {
        let failure = self.state.as_ref()?.failure.as_ref()?;
        failure
            .resumes_at
            .filter(|at| *at > crate::ui::time::now_ms())
    }

    /// Notes that the person is sending this new chat its first message, which starts its
    /// welcome leaving.
    pub(crate) fn sending_first(&self, cx: &App) {
        if self.is_new(cx) && self.first_sent.get().is_none() {
            self.first_sent.set(Some(std::time::Instant::now()));
        }
    }

    /// How far the welcome has gone, from 0 while the chat is new to 1 as it finishes leaving
    /// after the person's first message; none once it has left, or when the chat is not new.
    pub fn welcome_gone(&self, cx: &App) -> Option<f32> {
        let Some(sent) = self.first_sent.get() else {
            return self.is_new(cx).then_some(0.);
        };
        let leaves = crate::motion::WELCOME_LEAVES;
        let through = sent.elapsed().as_secs_f32() / leaves.duration.as_secs_f32();
        (through < 1. && !cx.reduce_motion()).then(|| leaves.at(through))
    }

    /// Nothing has been said in it.
    pub fn is_new(&self, cx: &App) -> bool {
        if self.narrowed.is_some() {
            return false;
        }
        (self.state.is_some() || !self.said) && self.transcript.read(cx).rows().is_empty()
    }

    /// The account smart accounts started the chat on, and why.
    pub fn placed(&self) -> Option<&sikemux_view::chat::AccountMove> {
        self.state.as_ref()?.placed.as_ref()
    }

    /// The earlier turns to ask for, when there are more and none are on their way.
    pub fn earlier(&mut self, agent: &str) -> Option<ChatAsk> {
        let (before, mark) = (self.older_before?, self.mark.as_ref()?);
        if self.asked_earlier {
            return None;
        }
        self.asked_earlier = true;
        Some(ChatAsk::History {
            agent: agent.to_owned(),
            feed: mark.feed.clone(),
            before,
            turns: PAGE_TURNS,
        })
    }

    fn page(&mut self, page: Option<ChatPage>, cx: &mut App) {
        self.asked_earlier = false;
        let Some(page) = page else {
            return;
        };
        self.older_before = page.older_before.filter(|_| !self.before_ask(&page.rows));
        self.reader.update(cx, |reading, cx| {
            for (session, rows) in rows_by_session(page.subagents) {
                reading.subagents.entry(session).or_insert(rows);
            }
            cx.notify();
        });
        let rows = self.of_ask(page.rows);
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(Change::Prepend(rows), cx)
        });
    }

    /// Brings the latest rows into view: those held, or, after rows below were dropped, the
    /// chat as it stands, attached afresh.
    pub fn show_latest(&mut self, agent: &str, cx: &mut App) -> Option<ChatAsk> {
        if self.detached {
            return Some(ChatAsk::Attach {
                agent: agent.to_owned(),
                since: None,
            });
        }
        self.transcript
            .update(cx, |transcript, cx| transcript.to_latest(cx));
        None
    }

    /// The rows after the last one held, when the reader is near it and they were dropped.
    pub fn later(&mut self, agent: &str) -> Option<ChatAsk> {
        if !self.detached || self.asked_later {
            return None;
        }
        self.asked_later = true;
        Some(match (self.newer_after, self.mark.as_ref()) {
            (Some(after), Some(mark)) => ChatAsk::Later {
                agent: agent.to_owned(),
                feed: mark.feed.clone(),
                after,
            },
            _ => ChatAsk::Attach {
                agent: agent.to_owned(),
                since: self.mark.clone(),
            },
        })
    }

    /// A later page, whose `newer_after` is none once it reached the live
    /// rows; the chat then attaches again from its mark, which it answers.
    fn later_page(&mut self, agent: &str, page: ChatPage, cx: &mut App) -> Option<ChatAsk> {
        self.asked_later = false;
        let newer_after = page.newer_after;
        self.newer_after = newer_after;
        let rows = self.of_ask(page.rows);
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(Change::Append(rows), cx)
        });
        newer_after.is_none().then(|| ChatAsk::Attach {
            agent: agent.to_owned(),
            since: self.mark.clone(),
        })
    }

    /// The rows around a place found, which take the place of those held; the chat follows only
    /// its head until the reader pages back down to its live rows.
    fn around_page(&mut self, page: ChatPage, cx: &mut App) {
        self.older_before = page.older_before;
        self.newer_after = page.newer_after;
        (self.detached, self.asked_earlier, self.asked_later) = (true, false, false);
        let rows = self.of_ask(page.rows);
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(Change::Place(rows), cx)
        });
    }

    /// The chat's latest rows, which take the place of those held.
    fn latest_page(&mut self, page: ChatPage, cx: &mut App) {
        self.older_before = page.older_before.filter(|_| !self.before_ask(&page.rows));
        (self.detached, self.newer_after) = (false, None);
        (self.asked_earlier, self.asked_later) = (false, false);
        let rows = self.of_ask(page.rows);
        self.transcript.update(cx, |transcript, cx| {
            transcript.push(Change::Reset(rows), cx);
            transcript.to_latest(cx);
        });
    }

    /// Drops the rows far from what the reader sees, so a chat holds about the same however long
    /// it grows: while it follows its latest rows, all but its last turns; while the reader is
    /// scrolled up, those well above and below the view, which pages bring back.
    pub fn trim(&mut self, cx: &mut App) {
        let transcript = self.transcript.read(cx);
        let rows = transcript.rows();
        let mut drops = Vec::new();
        let mut kept = 0..rows.len();
        if transcript.away() {
            let top = transcript.list().logical_scroll_top().item_ix;
            let from = (top > HELD_AROUND + SLACK_ROWS)
                .then(|| rows.get(top - HELD_AROUND))
                .flatten();
            if let Some(from) = from {
                if let Some(event) = from.first_event() {
                    self.older_before = Some(event);
                    drops.push(Change::DropBefore(from.id().to_owned().into()));
                    kept.start = top - HELD_AROUND;
                }
            }
            let edge = (rows.len() > top + 2 * HELD_AROUND + SLACK_ROWS)
                .then(|| rows.get(top + 2 * HELD_AROUND - 1..=top + 2 * HELD_AROUND))
                .flatten();
            if let Some([last, cut]) = edge {
                if let Some(event) = last.first_event() {
                    (self.newer_after, self.detached) = (Some(event), true);
                    drops.push(Change::DropFrom(cut.id().to_owned().into()));
                    kept.end = top + 2 * HELD_AROUND;
                }
            }
        } else {
            let turns: Vec<usize> = (rows.iter().enumerate())
                .filter(|(_, row)| row.opens_turn())
                .map(|(ix, _)| ix)
                .collect();
            let by_turns = (turns.len() > HELD_TURNS + SLACK_TURNS)
                .then(|| turns.get(turns.len() - HELD_TURNS).copied())
                .flatten();
            let by_rows = (rows.len() > HELD_ROWS + SLACK_ROWS).then(|| rows.len() - HELD_ROWS);
            let cut = by_turns
                .max(by_rows)
                .and_then(|at| Some((at, rows.get(at)?)));
            if let Some((at, row)) = cut {
                if let Some(event) = row.first_event() {
                    self.older_before = Some(event);
                    drops.push(Change::DropBefore(row.id().to_owned().into()));
                    kept.start = at;
                }
            }
        }
        if drops.is_empty() {
            return;
        }
        #[cfg(feature = "counts")]
        gpui_transcript::counts::add(&gpui_transcript::counts::TRIMS, 1);
        let held: HashSet<&str> = (rows.get(kept).unwrap_or_default().iter())
            .map(|row| row.id())
            .collect();
        self.looks.borrow().pictures.borrow_mut().retain_rows(&held);
        let streamed: Vec<String> = (self.reader.read(cx).streamed.iter())
            .filter(|row| held.contains(row.as_str()))
            .cloned()
            .collect();
        self.reader.update(cx, |reading, _| {
            reading.streamed = streamed.into_iter().collect();
        });
        self.transcript
            .update(cx, |transcript, cx| transcript.extend(drops, cx));
    }

    fn apply_all(&mut self, changes: Vec<Changed>, cx: &mut App) {
        let mut rows = Vec::new();
        for change in changes {
            match change {
                Changed::Head { set, .. } => {
                    let head = self.state.get_or_insert_with(ChatHead::default);
                    for field in set {
                        field(head);
                    }
                    self.head_moved = true;
                    self.follow_head(cx);
                }
                Changed::View { view } => {
                    self.transcript
                        .update(cx, |transcript, cx| transcript.extend(rows.drain(..), cx));
                    self.show(*view, cx);
                }
                Changed::Row {
                    row,
                    within: Some(session),
                } => {
                    self.reader.update(cx, |reading, cx| {
                        let held = reading.subagents.entry(session).or_default();
                        match held.iter_mut().find(|held| held.message.id == row.id) {
                            Some(held) => *held = ChatRow::new(row),
                            None => held.push(ChatRow::new(row)),
                        }
                        if held.len() > SUBAGENT_ROWS + SLACK_ROWS {
                            held.drain(..held.len() - SUBAGENT_ROWS);
                        }
                        cx.notify();
                    });
                }
                Changed::Row { row, within: None } => match self.shows(&row) {
                    true => rows.extend(self.of_ask(vec![row]).into_iter().map(Change::Put)),
                    false => self.outside = true,
                },
                Changed::Part { row, part, within } => {
                    self.wanted.extend(self.reader.read(cx).tools.stale(&part));
                    self.update(&mut rows, row, within, move |held| held.put_part(part), cx)
                }
                Changed::Text {
                    row,
                    part,
                    text,
                    md,
                    within,
                } => {
                    if within.is_none() && !self.reader.read(cx).streamed.contains(&row) {
                        self.reader.update(cx, |reading, _| {
                            reading.streamed.insert(row.clone());
                        });
                    }
                    self.update(
                        &mut rows,
                        row,
                        within,
                        move |held| held.write(&part, &text, md.as_ref()),
                        cx,
                    )
                }
                Changed::Set {
                    row,
                    set,
                    docs,
                    within,
                } => self.update(&mut rows, row, within, move |held| held.set(set, docs), cx),
                Changed::Keep { rows: kept } => rows.push(Change::Keep(
                    kept.into_iter().map(SharedString::from).collect(),
                )),
                Changed::Drop { from } => rows.push(Change::DropFrom(from.into())),
            }
        }
        self.transcript
            .update(cx, |transcript, cx| transcript.extend(rows, cx));
    }

    /// Changes a row of the chat, or of one of its subagents.
    fn update(
        &mut self,
        rows: &mut Vec<Change<ChatRow>>,
        row: String,
        within: Option<String>,
        change: impl FnOnce(&mut ChatRow) + 'static,
        cx: &mut App,
    ) {
        match within {
            Some(session) => self.reader.update(cx, |reading, cx| {
                let held = reading
                    .subagents
                    .get_mut(&session)
                    .and_then(|held| held.iter_mut().find(|held| held.message.id == row));
                if let Some(held) = held {
                    change(held);
                    cx.notify();
                }
            }),
            None => rows.push(Change::Update(row.into(), Box::new(change))),
        }
    }
}

fn rows_by_session(
    subagents: impl IntoIterator<Item = (String, Vec<ChatMessage>)>,
) -> HashMap<String, Vec<ChatRow>> {
    subagents
        .into_iter()
        .map(|(session, rows)| (session, rows.into_iter().map(ChatRow::new).collect()))
        .collect()
}

/// How deep the transcript fades out as rows scroll up under the pane's header.
const TOP_FADE: f32 = 16.;

/// The chat in the stage: its rows, with a scrollbar over their right edge, or before its
/// first message `welcome`; under them what waits on the person, then the composer.
/// Lays `rows` out at the width they will have once sliding rails land, centred in the room
/// they have now, so their text wraps once as a rail starts to move rather than every frame.
fn at_landing_width(rows: impl IntoElement, lands_wider: f32) -> AnyElement {
    if lands_wider.abs() < 0.5 {
        return div().size_full().child(rows).into_any_element();
    }
    let reach = px(-lands_wider / 2.);
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(reach)
                .right(reach)
                .child(rows),
        )
        .into_any_element()
}

pub fn pane(
    bench: &Workbench,
    agent: &AgentRow,
    chat: &Chat,
    welcome: Option<AnyElement>,
    lands_wider: f32,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    if let Some(saved) = bench.view_at(&agent.place).and_then(|view| {
        view.workspace
            .agents
            .iter()
            .find(|saved| saved.id == agent.id)
    }) {
        let cwd = saved.cwd.to_string_lossy();
        let home = bench.home_at(chat.target.place());
        (chat.looks.borrow().files.borrow_mut()).place(&cwd, &chat.target, home, &chat.reader);
    }
    let file_menu = chat.file_menu.as_ref().map(|open| {
        gpui_kit::deferred(
            gpui_kit::anchored()
                .position(open.at)
                .snap_to_window_with_margin(px(8.))
                .child(open.menu.clone()),
        )
        .with_priority(1)
    });
    let list = chat.transcript.read(cx).list().clone();
    // The scrollbar shows whenever its list moves, and a list following the latest rows moves
    // with every streamed line; only a reader who scrolled up has a thumb, as on the Mac, unless
    // the person keeps scroll bars always shown.
    let shown = chat.transcript.read(cx).away() || crate::theme::scrollbars_always(cx);
    let scrollbar = shown.then(|| {
        div()
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .child(Scrollbar::vertical(&list))
    });
    let rows = div()
        .flex_1()
        .min_h_0()
        .relative()
        .child(
            div()
                .size_full()
                .fade_edges(px(TOP_FADE), px(0.))
                .child(at_landing_width(
                    chat.transcript
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                    lands_wider,
                )),
        )
        .children(scrollbar)
        .children(chat.finding.as_ref().map(|finding| {
            let transcript = chat.transcript.read(cx);
            let (found, local) = (transcript.found(), transcript.found_at());
            let local = local.map(|(row, part, nth)| (row.to_owned(), part.to_owned(), nth));
            let local = local
                .as_ref()
                .map(|(row, part, nth)| (row.as_str(), part.as_str(), *nth));
            find::bar(&agent.id, finding, found, local, cx)
        }))
        .child({
            let away = chat.transcript.read(cx).away();
            let latest = cx.listener({
                let agent = agent.id.clone();
                move |bench, _, _, cx| bench.show_latest(&agent, cx)
            });
            let t = Tokens::get(cx);
            let (line, ground) = (t.line, crate::see_through::overlay(t.surface_composer, t));
            motion::animated(
                "chat-latest-shown",
                if away { 1. } else { 0. },
                motion::POP_UP,
                move |shown| {
                    if shown <= 0. {
                        return div().into_any_element();
                    }
                    div()
                        .absolute()
                        .bottom(px(8. - LATEST_RISE * (1. - shown)))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .opacity(shown)
                        .child(
                            div()
                                .block_mouse_except_scroll()
                                .rounded(theme::radius_2())
                                .border(crate::theme::border())
                                .border_color(line)
                                .bg(ground)
                                .shadow(theme::shadow_medium())
                                .child(
                                    IconButton::new(
                                        "chat-latest",
                                        Icon::ArrowDown,
                                        t!("Jump to latest message"),
                                    )
                                    .glyph(14.)
                                    .on_click(latest),
                                ),
                        )
                        .into_any_element()
                },
            )
        })
        .children(welcome.map(|welcome| crate::home::over_composer(welcome).absolute().inset_0()))
        .children(app::expanded(&agent.id, cx))
        .children(app::scrolls(cx));
    let open: Vec<&Question> = bench
        .feeds
        .questions_outside_calls()
        .filter(|question| question.asks(&agent.id))
        .collect();
    let permissions = chat
        .state
        .as_ref()
        .map_or(&[][..], |head| head.permissions.as_slice());
    let mut waiting: Vec<(String, Waiting)> = permissions
        .iter()
        .map(|ask| {
            let key = format!("permission:{}", ask.request_id);
            (key, Waiting::Permission(Box::new(ask.clone())))
        })
        .collect();
    if chat.current(&open).is_some() {
        let asked = open.iter().map(|question| (*question).clone()).collect();
        waiting.push(("questions".into(), Waiting::Questions(asked)));
    }
    let answered: Vec<&Question> = bench
        .feeds
        .questions_outside_calls()
        .filter(|question| question.of(&agent.id, QuestionState::Answered))
        .collect();
    if !answered.is_empty() {
        let sent = answered
            .iter()
            .map(|question| (*question).clone())
            .collect();
        waiting.push(("answered".into(), Waiting::Answered(sent)));
    }
    let lasting = motion::CARD_ARRIVAL
        .lasts()
        .max(motion::CARD_DEPARTURE.close.duration);
    let mut seen = chat.waiting_seen.borrow_mut();
    let (arrived, left) = seen.update(agent.id.clone(), waiting, usize::MAX, lasting);
    let comes_in = |key: &str, card: AnyElement| match arrived.iter().any(|at| at == key) {
        true => {
            let id = SharedString::from(format!("arrive:{key}"));
            motion::arriving(id, motion::CARD_ARRIVAL, card).into_any_element()
        }
        false => card,
    };
    let mut permissions: Vec<AnyElement> = permissions
        .iter()
        .map(|ask| {
            let card = permission(&agent.id, ask, chat.replying.is_some(), cx).into_any_element();
            comes_in(&format!("permission:{}", ask.request_id), card)
        })
        .collect();
    let mut asking = questions(&agent.id, chat, &open, cx).map(|card| comes_in("questions", card));
    let mut sending =
        waiting_answers(&agent.id, &answered, cx).map(|card| comes_in("answered", card));
    for gone in left {
        let card = match &gone.item {
            Waiting::Permission(ask) => permission(&agent.id, ask, true, cx).into_any_element(),
            Waiting::Questions(asked) => {
                let asked: Vec<&Question> = asked.iter().collect();
                match questions(&agent.id, chat, &asked, cx) {
                    Some(card) => card,
                    None => continue,
                }
            }
            Waiting::Answered(sent) => {
                let sent: Vec<&Question> = sent.iter().collect();
                match waiting_answers(&agent.id, &sent, cx) {
                    Some(card) => card,
                    None => continue,
                }
            }
        };
        let id = SharedString::from(format!("depart:{}", gone.id));
        let card =
            motion::departing(id, gone.since, motion::CARD_DEPARTURE, card).into_any_element();
        match gone.item {
            Waiting::Permission(_) => permissions.insert(gone.at.min(permissions.len()), card),
            Waiting::Questions(_) => asking = asking.or(Some(card)),
            Waiting::Answered(_) => sending = sending.or(Some(card)),
        }
    }
    drop(seen);
    let asks: Vec<AnyElement> = asking.into_iter().chain(sending).collect();
    let dock = live::dock(bench, agent, chat, asks, cx);
    let notice = composing::notice(bench, &agent.id, cx).map(|notice| {
        div()
            .w_full()
            .px(theme::SPACE_4)
            .flex()
            .justify_center()
            .child(composer::notice_line(notice, cx))
    });
    let empty = chat
        .composer
        .as_ref()
        .is_some_and(|composing| composing.draft.read(cx).value().is_empty());
    let asking = empty && chat.current(&open).is_some() && !chat.is_folded(&open);
    let id = &agent.id;
    let composing = chat.composer.is_some();
    let pane = div()
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .when(composing, |pane| {
            let bench = cx.weak_entity();
            crate::stash::takes_drops(attach::takes_drops(pane, id, bench.clone()), id, bench)
        })
        .when(asking, |pane| {
            question_keys(
                pane.key_context("QuestionDock"),
                id,
                true,
                &cx.weak_entity(),
            )
        })
        .child(rows)
        .children(file_menu)
        .children(status::plan(agent, chat, cx))
        .children(status::trouble(bench, agent, chat, cx))
        .children(permissions)
        .children(notice)
        .children(dock)
        .children(
            chat.composer
                .as_ref()
                .map(|composing| composing.view.clone().into_element().isolated()),
        )
        .child({
            let gone = chat.welcome_gone(cx);
            crate::motion::replay(
                SharedString::from(format!("composer-rise:{id}")),
                chat.first_sent.get(),
                crate::motion::WELCOME_LEAVES,
                move |_| {
                    let mut room = div();
                    room.style().flex_grow = Some(gone.map_or(0., |gone| 1. - gone));
                    room.into_any_element()
                },
            )
        })
        .when(composing && cx.has_active_drag(), |pane| {
            let hint =
                attach::drop_hint(t!("Drop files or folders into this session"), id, bench, cx);
            pane.child(gpui_kit::deferred(hint))
        });
    let this = cx.weak_entity();
    let agent = id.to_owned();
    div()
        .size_full()
        .key_context("Chat")
        .on_action({
            let this = this.clone();
            move |_: &FindInChat, window, cx| {
                this.update(cx, |bench, cx| bench.open_find(&agent, window, cx))
                    .ok();
            }
        })
        .on_pinch({
            let this = this.clone();
            move |event, _, cx| {
                this.update(cx, |bench, _| {
                    crate::text_size::resize(bench, crate::text_size::Surface::Chat, event)
                })
                .ok();
            }
        })
        .on_action(text_size::<TextSizeIncrease>(&this, Some(true)))
        .on_action(text_size::<TextSizeDecrease>(&this, Some(false)))
        .on_action(text_size::<TextSizeReset>(&this, None))
        .relative()
        .child(pane)
        .child(chat.announcer.clone())
}

/// Makes the chat's text bigger or smaller by `step`, or back to its designed size without
/// one, for every chat.
fn text_size<A: gpui_kit::Action>(
    this: &WeakEntity<Workbench>,
    grow: Option<bool>,
) -> impl Fn(&A, &mut Window, &mut App) + use<A> {
    let this = this.clone();
    move |_, _, cx| {
        this.update(cx, |bench, _| {
            crate::text_size::Surface::Chat.step(bench, grow)
        })
        .ok();
    }
}

fn pressed<A: gpui::Action, F: Fn(&A) -> Press + 'static>(
    agent: &str,
    press: F,
    bench: &WeakEntity<Workbench>,
) -> impl Fn(&A, &mut Window, &mut App) + use<A, F> {
    let (agent, this) = (agent.to_owned(), bench.clone());
    move |action: &A, _window: &mut Window, cx: &mut App| {
        let taken = this.update(cx, |bench, cx| {
            let open: Vec<&Question> = bench
                .feeds
                .questions_outside_calls()
                .filter(|question| question.asks(&agent))
                .collect();
            if open.is_empty() {
                return None;
            }
            let chat = bench.chats.open.get_mut(&agent)?;
            let (taken, ask) = chat.press(press(action), &open);
            if let Some(ask) = ask {
                bench.ask_answering(&agent, ask, cx);
            }
            taken.then(|| {
                bench.redraw_composer(&agent, cx);
                bench.parts.redraw(&bench.parts.stage, cx);
            })
        });
        if !matches!(taken, Ok(Some(()))) {
            cx.propagate();
        }
    }
}

/// Centred on the transcript's column.
fn column() -> gpui_kit::Div {
    div().w_full().px(px(22.)).flex().justify_center()
}

impl Workbench {
    /// How many tool calls of the chat in front have their detail held, and how many are open.
    pub fn tool_details(&self, cx: &App) -> Option<(usize, usize)> {
        let chat = self.chats.open.get(&self.agent()?.id)?;
        Some(chat.reader.read(cx).tools.counts())
    }

    /// Opens the first tool call of the chat in front, as a click on its row does.
    pub fn open_first_tool(&mut self, cx: &mut App) {
        let Some(agent) = self.agent().map(|agent| agent.id) else {
            return;
        };
        let Some(chat) = self.chats.open.get(&agent) else {
            return;
        };
        let first = chat.transcript.read(cx).rows().iter().find_map(|row| {
            row.message.parts.iter().find_map(|part| match part {
                ChatPart::Tool { tool, ended_at, .. } => {
                    Some((tool.tool_call_id.clone(), *ended_at))
                }
                _ => None,
            })
        });
        let Some((tool, ended)) = first else {
            return;
        };
        let ask = chat.reader.update(cx, |reading, cx| {
            cx.notify();
            reading.tools.toggle(&tool, ended)
        });
        if ask {
            self.ask_chat(ChatAsk::Detail { agent, tool });
        }
    }

    /// Opens `menu` for a file the chat of `agent` names, at `at`, until it is dismissed.
    pub fn show_file_menu(
        &mut self,
        agent: &str,
        at: gpui_kit::Point<gpui_kit::Pixels>,
        menu: Entity<gpui_kit::component::menu::PopupMenu>,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chats.open.get_mut(agent) else {
            return;
        };
        let agent = agent.to_owned();
        let dismissed = cx.subscribe(&menu, move |bench, _, _: &gpui_kit::DismissEvent, cx| {
            if let Some(chat) = bench.chats.open.get_mut(&agent) {
                chat.file_menu = None;
            }
            bench.parts.redraw_stage(cx);
        });
        chat.file_menu = Some(files::FileMenu {
            at,
            menu,
            _dismissed: dismissed,
        });
        self.parts.redraw_stage(cx);
    }
}

impl Workbench {
    pub fn ask_chat(&self, ask: ChatAsk) {
        self.chat_target(ask.agent()).ask(Ask::Chat(ask));
    }

    /// Where `agent`'s chat asks: the core of the host the agent runs on. A call's reply asks
    /// the core that holds the call.
    pub fn chat_target(&self, agent: &str) -> Target {
        if let Some(chat) = self.chats.open.get(agent) {
            return chat.target.clone();
        }
        let place = match About::of(agent) {
            Some(About::Page { agent, .. }) => return self.chat_target(agent),
            Some(About::Call(call)) => self.call_at(call).map(|(place, _)| place),
            None => None,
        };
        let place = place.unwrap_or_else(|| self.place());
        Target::new(&self.asks, place)
    }

    /// Holds the chat of the agent the tab in front shows, attaching to it the first time.
    pub(crate) fn sync_chat_view(&self, agent_id: &str, cx: &mut Context<Self>) {
        let Some(chat) = self.chats.open.get(agent_id) else {
            return;
        };
        let Some(agent) = self.agent_by_id(agent_id) else {
            return;
        };
        let bench_handle = cx.weak_entity();
        chat.activity_line
            .update(cx, |line, cx| line.wear(&agent, bench_handle, cx));
        let level = self.preferences().screen_reader;
        chat.announcer.update(cx, |announcer, _| {
            announcer.wear(level, agent.name.as_deref())
        });
        let calls = self.calls_of(chat.target.place(), &agent.id, chat.last_said(cx));
        chat.calls.update(cx, |shown, cx| shown.show(calls, cx));
        if let Some(composing) = &chat.composer {
            composing.view.update(cx, |view, cx| {
                if view.agent.as_ref() != Some(&agent) {
                    view.agent = Some(agent);
                    cx.notify();
                }
            });
        }
    }

    pub(crate) fn sync_chat_views(&self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.chats.open.keys().cloned().collect();
        for id in ids {
            self.sync_chat_view(&id, cx);
        }
    }

    pub(crate) fn open_chat(&mut self, cx: &mut Context<Self>) {
        let Some(AgentRow {
            id: agent,
            provider,
            ..
        }) = self.agent()
        else {
            return;
        };
        if let Some(chat) = self.chats.open.get_mut(&agent) {
            if std::mem::take(&mut chat.resting) {
                let since = chat.resume_mark();
                self.ask_chat(ChatAsk::Attach { agent, since });
            }
            return;
        }
        let mut chat = Chat::new(
            agent.clone(),
            &provider,
            cx.weak_entity(),
            Target::new(&self.asks, self.place()),
            self.calls.clone(),
            self.vault_cards.signal(),
            cx,
        );
        chat.rescale(self.preferences().chat_text_scale as f32, cx);
        chat.said = self.shown().is_some_and(|view| {
            (view.workspace.agents.iter())
                .any(|saved| saved.id == agent && saved.resume_id.is_some())
        });
        match self.chats.arriving.take_if(|(new, _)| *new == agent) {
            Some((_, said)) => {
                for news in said {
                    chat.hear(&agent, news, cx);
                }
                self.chats.open.insert(agent, chat);
            }
            None => {
                self.chats.open.insert(agent.clone(), chat);
                self.ask_chat(ChatAsk::Attach { agent, since: None });
            }
        }
    }

    /// Keeps what the core says of a new chat until its tab comes.
    pub(crate) fn chat_arrives(&mut self, agent: String, news: ChatNews) {
        match (&mut self.chats.arriving, news) {
            (arriving, news @ ChatNews::Arrived(ChatAttachment::Live { .. })) => {
                *arriving = Some((agent, vec![news]));
            }
            (Some((new, said)), news @ ChatNews::Changes { .. }) if *new == agent => {
                said.push(news);
                if said.len() > MOST_ARRIVING {
                    self.chats.arriving = None;
                    self.ask_chat(ChatAsk::Detach { agent });
                }
            }
            _ => {}
        }
    }

    /// Lets go of the chats out of sight once they have stayed so for `CHAT_RESTS_AFTER`.
    pub(crate) fn rest_chats_later(&mut self, cx: &mut Context<Self>) {
        let front = self.agent().map(|agent| agent.id);
        let anyone = self
            .chats
            .open
            .iter()
            .any(|(agent, chat)| !chat.resting && Some(agent) != front.as_ref());
        if !anyone {
            self.chats.resting = None;
            return;
        }
        if self
            .chats
            .resting
            .as_ref()
            .is_some_and(|(counted_from, _)| *counted_from == front)
        {
            return;
        }
        let task = cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(CHAT_RESTS_AFTER).await;
            let _ = bench.update(cx, |bench, cx| {
                bench.rest_chats();
                bench.rest_chats_later(cx);
            });
        });
        self.chats.resting = Some((front, task));
    }

    pub(crate) fn rest_chats(&mut self) {
        self.chats.resting = None;
        let front = self.agent().map(|agent| agent.id);
        let resting: Vec<String> = self
            .chats
            .open
            .iter_mut()
            .filter(|(agent, chat)| {
                Some(*agent) != front.as_ref() && !chat.resting && chat.can_rest()
            })
            .map(|(agent, chat)| {
                chat.resting = true;
                agent.clone()
            })
            .collect();
        for agent in resting {
            self.ask_chat(ChatAsk::Detach { agent });
        }
    }

    /// Lets go of the chats whose agents no longer have a tab. A draft let go of gives the
    /// keyboard back to the workbench, and the chat takes it again if it comes back.
    pub(crate) fn close_chats(&mut self, cx: &mut Context<Self>) {
        let gone: Vec<String> = self
            .chats
            .open
            .iter()
            .filter(|(agent, chat)| {
                let Some(view) = self.view_at(chat.target.place()) else {
                    return false;
                };
                !view
                    .layout
                    .projects
                    .values()
                    .flat_map(|layout| &layout.tabs)
                    .any(|tab| shows(tab, PaneKind::Agent).is_some_and(|shown| shown == *agent))
            })
            .map(|(agent, _)| agent.clone())
            .collect();
        let closed = !gone.is_empty();
        for agent in gone {
            if let Some(composing) = self
                .chats
                .open
                .remove(&agent)
                .and_then(|chat| chat.composer)
            {
                self.release_keys(composing.draft.read(cx).focus_handle(cx), cx);
            }
            self.chats.focused.take_if(|(shown, _)| *shown == agent);
            self.chats.front.take_if(|shown| *shown == agent);
            self.ask_chat(ChatAsk::Detach { agent });
        }
        if closed {
            self.watch_drafts();
        }
    }

    /// Asks for the rows after the last the chat holds, when those were dropped.
    pub fn ask_later(&mut self, agent: &str) {
        if let Some(ask) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.later(agent))
        {
            self.ask_chat(ask);
        }
    }

    pub fn show_latest(&mut self, agent: &str, cx: &mut Context<Self>) {
        if let Some(ask) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.show_latest(agent, cx))
        {
            self.ask_chat(ask);
        }
    }

    /// Asks for the turns before the earliest the chat holds.
    pub fn ask_earlier(&mut self, agent: &str) {
        if let Some(ask) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.earlier(agent))
        {
            self.ask_chat(ask);
        }
    }
}
