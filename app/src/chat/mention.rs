//! The menu the draft opens over itself while a word starts with `@`, `+`, `/` or `&`: the
//! agents to name, the project's files and folders to hand over, the session's commands,
//! or what waits in the Stash, which goes into the draft as an attachment. A named agent, earlier chat or file goes into the draft as a token, which
//! is what the message sends: the agent or chat for the core to describe (an earlier
//! chat the core opens again first), the file as a path.

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::input::{InlineToken, InlineTokenSpan};
use gpui_kit::component::input::TextareaState;
use gpui_kit::{
    px, App, AppContext, Context, Focusable, IntoElement, ScrollHandle, SharedString, Styled, Task,
    Window,
};
use sikemux_calls::call;
use sikemux_calls::codehost::CodeHostProjectParams;
use sikemux_calls::codehost::TrackedContextParams;
use sikemux_calls::names::ClosedAgentsParams;
use sikemux_calls::plugins::PluginOutcome;
use sikemux_calls::saved::SessionSearchParams;
use sikemux_calls::stash::ShownStashItem;
use sikemux_plugin_api::codehost::{TrackedItem, TrackedKind};
use sikemux_plugin_api::FailureCategory;
use sikemux_view::skills::Skill;
use sikemux_view::workspace::ProjectInfo;
use sikemux_wire::protocol::{ChatContext, PermissionMode};

use super::Composing;
use crate::agents::rows::AgentRow;
use crate::agents::terminal_pages::{self, Readable};
use crate::drag::DraggedChat;
use crate::icons::Icon;
use crate::pages::find::{self, FoundPage, Searches};
use crate::ui::{self, DockMenu, DockRow, DockScope};
use crate::workbench::Workbench;
use sikemux_view::chat::{SentSpan, AGENT_URI, ARTIFACT_URI, EARLIER_URI, SKILL_URI, TERMINAL_URI};
use sikemux_view::sent::SentNames;

const SHOWN: usize = 8;
const MATES_SHOWN: usize = 200;
const COMMANDS_SHOWN: usize = 10;
const STASH_SHOWN: usize = 8;
pub(crate) const AGENT: &str = "agent:";
pub(crate) const FILE: &str = "file:";
pub(crate) const FOLDER: &str = "folder:";
pub(crate) const EARLIER: &str = "earlier:";
pub(crate) const TRACKED: &str = "tracked:";
pub(crate) const COMMAND: &str = "command:";
pub(crate) const SKILL: &str = "skill:";
pub(crate) const TERMINAL: &str = "terminal:";
/// Earlier chats the core is asked for, and how long it may read transcripts for them.
const EARLIER_SHOWN: usize = 4;
const EARLIER_BUDGET_MS: u64 = 600;
/// How long the person's typing must settle before the core searches earlier chats.
const SETTLE: Duration = Duration::from_millis(150);

/// A command Sikemux answers itself rather than sending to the agent; an agent's command of
/// the same name is left out of the menu.
#[derive(Clone, Copy, PartialEq)]
enum Own {
    Side,
    Model,
    Clear,
    Fork,
    Yolo,
}

impl Own {
    const ALL: [Own; 5] = [Own::Side, Own::Model, Own::Clear, Own::Fork, Own::Yolo];

    fn name(self) -> &'static str {
        match self {
            Own::Side => "side",
            Own::Model => "model",
            Own::Clear => "clear",
            Own::Fork => "fork",
            Own::Yolo => "yolo",
        }
    }
}

/// A word the caret is at the end of that starts with one of the menu's triggers.
#[derive(Clone, Debug, PartialEq)]
struct Typed {
    trigger: char,
    /// Where the word starts, in bytes.
    start: usize,
    needle: String,
}

fn typed(text: &str, caret: usize) -> Option<Typed> {
    let before = text.get(..caret)?;
    let word_start = before
        .char_indices()
        .rfind(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(at, ch)| at + ch.len_utf8());
    let word = before.get(word_start..)?;
    let offset = word
        .char_indices()
        .find(|(_, ch)| !matches!(ch, '(' | '[' | '{' | '"' | '\'' | '*' | '_'))
        .map(|(at, _)| at)?;
    let mut start = word_start + offset;
    let mut slice = before.get(start..)?;
    if let Some((slash_at, _)) = slice.char_indices().rfind(|(_, ch)| *ch == '/') {
        let after_slash = slice.get(slash_at + 1..)?;
        if after_slash.starts_with('@') && slice.starts_with('@') {
            start += slash_at + 1;
            slice = after_slash;
        }
    }
    let (head, rest) = before.split_at_checked(start)?;
    debug_assert_eq!(rest, slice);
    let mut chars = rest.chars();
    let trigger = chars
        .next()
        .filter(|first| matches!(first, '@' | '+' | '/' | '#' | '!' | '&' | '$'))
        .filter(|&first| first != '/' || head.trim().is_empty())?;
    Some(Typed {
        trigger,
        start,
        needle: chars.as_str().to_owned(),
    })
}

/// Whether `name` matches a typed `@` query by full prefix or any word-start prefix.
pub(crate) fn matches_mention_query(name: &str, needle: &str) -> bool {
    let query = needle.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let lower = name.to_lowercase();
    lower.starts_with(&query)
        || lower
            .split_whitespace()
            .any(|word| word.starts_with(&query))
}

/// Canonical context URI carried by a draft agent, earlier chat, skill or terminal token.
fn context_uri(id: &str) -> Option<String> {
    if let Some(agent) = id.strip_prefix(AGENT) {
        return Some(format!("{AGENT_URI}{agent}"));
    }
    if let Some(chat) = id.strip_prefix(EARLIER) {
        return Some(format!("{EARLIER_URI}{chat}"));
    }
    if let Some(skill) = id.strip_prefix(SKILL) {
        return Some(format!("{SKILL_URI}{skill}"));
    }
    if let Some(terminal) = id.strip_prefix(TERMINAL) {
        return Some(format!("{TERMINAL_URI}{terminal}"));
    }
    None
}

pub(crate) fn contains_mention(text: &str, written: &str) -> bool {
    sikemux_view::sent::contains_token(text, written)
}

pub(crate) fn find_mention_ranges(text: &str, written: &str) -> Vec<Range<usize>> {
    sikemux_view::sent::find_token_ranges(text, written)
}

pub(crate) fn resolve_sent_spans(text: &str, names: SentNames<'_>) -> Vec<SentSpan> {
    sikemux_view::sent::sent_spans(text, names)
}

/// The word the person is writing in `draft`; a pill's own words are not one.
fn writing(draft: &TextareaState) -> Option<Typed> {
    typed(&draft.value(), draft.cursor())
        .filter(|typed| !(draft.tokens().iter()).any(|span| span.range().contains(&typed.start)))
}

/// What the menu offers.
#[derive(Clone)]
enum Choice {
    Mate {
        id: String,
        name: String,
        title: Option<String>,
        project: String,
        /// The project is the one this chat is in.
        provider: String,
    },
    Entry {
        path: String,
        folder: bool,
    },
    /// An artifact of the project's Library.
    Page(FoundPage),
    Command {
        name: String,
        description: String,
        hint: Option<String>,
    },
    Skill {
        name: String,
        description: String,
    },
    Own(Own, String),
    /// A terminal the message lets the agent read.
    Terminal(Arc<Readable>),
    /// A saved chat no agent holds, which the core opens again for the message: one
    /// the person named and closed, or one found by what was said in it.
    Earlier {
        cli: String,
        session: String,
        name: Option<String>,
        title: String,
        /// When the chat last moved on, in Unix milliseconds, for one found by search.
        active_at: Option<u64>,
    },
    Tracked(TrackedItem),
    /// An item of the Stash, as the core lists it.
    Stashed(Box<ShownStashItem>),
}

/// The code host's open issues and pull requests, as `codeHostTracked` answers.
pub enum Tracked {
    Reading,
    Failed(SharedString),
    Listed(Rc<[TrackedItem]>),
}

/// What `#` lists issues and `!` pull requests by: the start of the number when the
/// needle is all digits, else every word of it in the title.
fn tracked_choices(tracked: Option<&Tracked>, trigger: char, needle: &str) -> Vec<Choice> {
    let Some(Tracked::Listed(items)) = tracked else {
        return Vec::new();
    };
    let kind = if trigger == '!' {
        TrackedKind::Pull
    } else {
        TrackedKind::Issue
    };
    let query = needle.trim().to_lowercase();
    let digits = !query.is_empty() && query.bytes().all(|byte| byte.is_ascii_digit());
    let words: Vec<&str> = query.split_whitespace().collect();
    items
        .iter()
        .filter(|item| item.kind == kind)
        .filter(|item| match digits {
            true => item.number.to_string().starts_with(&query),
            false => {
                let title = item.title.to_lowercase();
                words.iter().all(|word| title.contains(word))
            }
        })
        .take(SHOWN)
        .cloned()
        .map(Choice::Tracked)
        .collect()
}

/// What `#` or `!` says while it lists nothing, or none while the list is on its way.
fn tracked_empty(
    project: Option<&ProjectInfo>,
    tracked: Option<&Tracked>,
    trigger: char,
) -> Option<String> {
    let (pick, matches) = match trigger {
        '!' => (
            t!("Open a project to pick its pull requests"),
            t!("No open pull request matches"),
        ),
        _ => (
            t!("Open a project to pick its issues"),
            t!("No open issue matches"),
        ),
    };
    let Some(project) = project else {
        return Some(pick.to_owned());
    };
    if project.code_host.is_none() {
        return Some(t!("This project has no remote on a code host").into());
    }
    match tracked {
        Some(Tracked::Failed(why)) => Some(why.to_string()),
        Some(Tracked::Listed(_)) => Some(matches.into()),
        _ => None,
    }
}

/// The menu on show: the word it answers, what it offers for it, and the one picked.
pub struct Menu {
    typed: Typed,
    choices: Rc<[Choice]>,
    /// Total matching items behind `choices` (may exceed `STASH_SHOWN` for Stash).
    total: usize,
    selected: usize,
    /// What the menu says while it has no choices, where that depends on more than the trigger.
    empty: Option<SharedString>,
    /// The Stash's tray, opened by its button rather than by a word typed in the draft.
    pinned: bool,
    /// The stash items that were new when the tray opened.
    fresh: Rc<[String]>,
    /// Where the menu's rows are scrolled, so the keys keep the picked one in sight.
    scroll: ScrollHandle,
    _ranking: Option<Task<()>>,
}

/// The Stash's tray as the menu holds it: its items, total matching count, the one picked,
/// those new when it opened, and what was typed after `&`.
pub struct Tray<'a> {
    pub items: Vec<&'a ShownStashItem>,
    pub total: usize,
    pub selected: usize,
    pub fresh: &'a [String],
    pub needle: &'a str,
    pub scroll: ScrollHandle,
}

impl Menu {
    /// Whether the caret is still at the end of the word the menu was made for.
    pub fn answers(&self, draft: &TextareaState) -> bool {
        self.pinned || writing(draft).as_ref() == Some(&self.typed)
    }

    /// Updates an open Stash menu's choices, total count, fresh badges, and selection clamp.
    fn refresh_stash(&mut self, choices: Rc<[Choice]>, total: usize, live_ids: &HashSet<String>) {
        self.choices = choices;
        self.total = total;
        self.selected = self.selected.min(self.choices.len().saturating_sub(1));
        self.fresh = self
            .fresh
            .iter()
            .filter(|id| live_ids.contains(*id))
            .cloned()
            .collect::<Vec<_>>()
            .into();
    }

    /// The Stash's tray, when the menu is it.
    pub fn tray(&self) -> Option<Tray<'_>> {
        (self.typed.trigger == '&').then(|| Tray {
            items: self
                .choices
                .iter()
                .filter_map(|choice| match choice {
                    Choice::Stashed(item) => Some(&**item),
                    _ => None,
                })
                .collect(),
            total: self.total,
            selected: self.selected,
            fresh: &self.fresh,
            needle: &self.typed.needle,
            scroll: self.scroll.clone(),
        })
    }
}

impl Composing {
    /// What the message sends besides its text: its attachments and the files it names,
    /// and the agents it names, for the core to describe.
    pub fn outgoing(&self, cx: &App) -> (Vec<String>, Vec<ChatContext>) {
        let mut paths: Vec<String> = self
            .attachments
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let mut context = Vec::new();
        for span in self.draft.read(cx).tokens() {
            let token = span.token();
            if let Some(item) = self.tracked_context.get(token.id().as_ref()) {
                if !context
                    .iter()
                    .any(|held: &ChatContext| held.uri == item.uri)
                {
                    context.push(item.clone());
                }
            } else if let Some(path) = token
                .id()
                .strip_prefix(FILE)
                .or_else(|| token.id().strip_prefix(FOLDER))
            {
                if !paths.iter().any(|held| held == path) {
                    paths.push(path.to_owned());
                }
            } else if let Some(uri) = context_uri(token.id().as_ref()) {
                if !context.iter().any(|item: &ChatContext| item.uri == uri) {
                    context.push(ChatContext {
                        uri,
                        title: token.text().to_string(),
                        text: String::new(),
                    });
                }
            }
        }
        for item in &self.context {
            if !context
                .iter()
                .any(|held: &ChatContext| held.uri == item.uri)
            {
                context.push(item.clone());
            }
        }
        paths.truncate(sikemux_calls::chat::MAX_ATTACHMENTS);
        (paths, context)
    }
}

impl Workbench {
    /// Opens, changes or closes the menu of `agent`'s draft after the person changed it.
    pub fn offer(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(composing) = self.composing(agent) else {
            return;
        };
        let draft = composing.draft.read(cx);
        let typed = writing(draft).filter(|typed| names(agent, typed.trigger));
        let kept = composing.menu.as_ref().map(|menu| &menu.typed);
        let pinned = composing.menu.as_ref().is_some_and(|menu| menu.pinned);
        if typed.as_ref() == kept && !pinned {
            return;
        }
        let menu = typed.map(|typed| self.menu(agent, typed, cx));
        if let Some(composing) = self.composing_mut(agent) {
            composing.menu = menu;
        }
        self.redraw_composer(agent, cx);
    }

    fn stash_choices(&self, needle: &str) -> (Rc<[Choice]>, usize) {
        let stash = crate::stash::Stash::of(self);
        let fresh = stash.new_items();
        let (mut new, old): (Vec<&ShownStashItem>, Vec<&ShownStashItem>) = stash
            .items
            .iter()
            .filter(|shown| crate::stash::matches(&shown.item, needle))
            .partition(|item| fresh.contains(item));
        new.extend(old);
        let total = new.len();
        let choices = new
            .into_iter()
            .take(STASH_SHOWN)
            .map(|item| Choice::Stashed(Box::new(item.clone())))
            .collect::<Vec<_>>()
            .into();
        (choices, total)
    }

    /// Refreshes any open `&` Stash popover/tray whenever the stash list changes so rows and the
    /// `STASH N` count reflect takes, removals, optimistic additions, and `Read::Stash` live.
    pub fn refresh_stash_trays(&mut self, cx: &mut Context<Self>) {
        let open: Vec<(String, String)> = self
            .composers()
            .filter_map(|(owner, composing)| {
                let typed = &composing.menu.as_ref()?.typed;
                (typed.trigger == '&').then(|| (owner.to_owned(), typed.needle.clone()))
            })
            .collect();
        if !open.is_empty() {
            let live_ids: HashSet<String> = crate::stash::Stash::of(self)
                .items
                .iter()
                .map(|shown| shown.item.id.clone())
                .collect();
            for (agent, needle) in open {
                let (choices, total) = self.stash_choices(&needle);
                if let Some(menu) = self
                    .composing_mut(&agent)
                    .and_then(|composing| composing.menu.as_mut())
                {
                    menu.refresh_stash(choices, total, &live_ids);
                    self.redraw_composer(&agent, cx);
                }
            }
        }
        self.redraw_composers(cx);
        self.parts.redraw(&self.parts.stage, cx);
    }

    fn menu(&mut self, agent: &str, typed: Typed, cx: &mut Context<Self>) -> Menu {
        let needle = typed.needle.to_lowercase();
        let (choices, total): (Rc<[Choice]>, usize) = match typed.trigger {
            '@' => {
                let c: Rc<[Choice]> = (self.mates(agent, &needle).into_iter())
                    .chain(self.terminal_choices(agent, &needle))
                    .collect();
                let n = c.len();
                (c, n)
            }
            '$' => {
                let c: Rc<[Choice]> = self.skill_choices(agent, &typed.needle).into();
                let n = c.len();
                (c, n)
            }
            '/' => {
                let c: Rc<[Choice]> = self.commands(agent, &needle).into();
                let n = c.len();
                (c, n)
            }
            '#' | '!' => {
                let tracked = self.tracked_of(agent);
                let c: Rc<[Choice]> = tracked_choices(tracked, typed.trigger, &typed.needle).into();
                let n = c.len();
                (c, n)
            }
            '&' => self.stash_choices(&typed.needle),
            _ => (Rc::from(Vec::new()), 0),
        };
        let ranking = match typed.trigger {
            '+' => Some(self.rank_entries(agent, typed.needle.clone(), cx)),
            '@' => self.look_back(agent, typed.needle.clone(), cx),
            '#' | '!' => self.read_tracked(agent, cx),
            _ => None,
        };
        let empty = matches!(typed.trigger, '#' | '!')
            .then(|| tracked_empty(self.project(), self.tracked_of(agent), typed.trigger))
            .flatten()
            .map(SharedString::from);
        let fresh: Rc<[String]> = match typed.trigger {
            '&' => {
                let fresh = crate::stash::Stash::of(self)
                    .new_items()
                    .iter()
                    .map(|shown| shown.item.id.clone())
                    .collect();
                self.see_stash();
                fresh
            }
            _ => Rc::from(Vec::new()),
        };
        Menu {
            typed,
            choices,
            total,
            selected: 0,
            empty,
            pinned: false,
            fresh,
            scroll: ScrollHandle::new(),
            _ranking: ranking,
        }
    }

    /// Opens the Stash's tray over the draft of `agent`'s chat, with the keys in the draft so the
    /// arrows, Return and Escape work in it, or closes it.
    pub fn toggle_stash_tray(&mut self, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composing) = self.composing_mut(agent) else {
            return;
        };
        composing.draft.read(cx).focus_handle(cx).focus(window, cx);
        if composing.menu.as_ref().is_some_and(|menu| menu.pinned) {
            composing.menu = None;
            return self.redraw_composer(agent, cx);
        }
        let start = composing.draft.read(cx).cursor();
        let typed = Typed {
            trigger: '&',
            start,
            needle: String::new(),
        };
        let mut menu = self.menu(agent, typed, cx);
        menu.pinned = true;
        if let Some(composing) = self.composing_mut(agent) {
            composing.menu = Some(menu);
        }
        self.redraw_composer(agent, cx);
    }

    fn tracked_of(&self, agent: &str) -> Option<&Tracked> {
        self.composing(agent)?.tracked.as_ref()
    }

    /// Asks the chat's core for its project's open issues and pull requests, the first time
    /// `#` or `!` is typed, and lists them in the menu once they are in.
    fn read_tracked(&mut self, agent: &str, cx: &mut Context<Self>) -> Option<Task<()>> {
        if self.tracked_of(agent).is_some() {
            return None;
        }
        let project = self.project()?;
        let host = project.code_host.as_ref()?.label.clone();
        let path = project.path.to_string_lossy().into_owned();
        let answer = (self.chat_target(agent))
            .request_typed::<call::CodeHostTracked>(CodeHostProjectParams { project: path });
        let composing = self.composing_mut(agent)?;
        composing.tracked = Some(Tracked::Reading);
        let agent = agent.to_owned();
        Some(cx.spawn(async move |this, cx| {
            let tracked = match answer.await {
                Ok(PluginOutcome::Failed(failed)) if failed.category == FailureCategory::Auth => {
                    Tracked::Failed(
                        t!(
                            "Sign in to {host} in the Git pane to pick from its issues",
                            host = host
                        )
                        .into(),
                    )
                }
                Ok(PluginOutcome::Failed(failed)) => Tracked::Failed(failed.message.into()),
                Ok(PluginOutcome::Value(items)) => Tracked::Listed(
                    serde_json::from_value::<Vec<TrackedItem>>(items)
                        .unwrap_or_default()
                        .into(),
                ),
                Err(error) => Tracked::Failed(error.into()),
            };
            this.update(cx, |bench, cx| {
                let project = bench.project().cloned();
                let Some(composing) = bench.composing_mut(&agent) else {
                    return;
                };
                if let Some(menu) = composing
                    .menu
                    .as_mut()
                    .filter(|menu| matches!(menu.typed.trigger, '#' | '!'))
                {
                    let trigger = menu.typed.trigger;
                    menu.choices =
                        tracked_choices(Some(&tracked), trigger, &menu.typed.needle).into();
                    menu.empty =
                        tracked_empty(project.as_ref(), Some(&tracked), trigger).map(Into::into);
                    menu.selected = 0;
                }
                composing.tracked = Some(tracked);
                bench.redraw_composer(&agent, cx);
            })
            .ok();
        }))
    }

    fn skills_for(&self, agent: &str) -> &[Skill] {
        let place = self.chat_target(agent).place().clone();
        self.feeds
            .at(&place)
            .map_or(&[][..], |feed| feed.skills.as_slice())
    }

    fn skill_choices(&self, agent: &str, needle: &str) -> Vec<Choice> {
        let query = needle.trim().to_lowercase();
        let mut matched: Vec<(u8, &Skill)> = self
            .skills_for(agent)
            .iter()
            .filter_map(|skill| Some((skill_rank(skill, &query)?, skill)))
            .collect();
        matched.sort_by(|(rank_a, a), (rank_b, b)| {
            rank_a.cmp(rank_b).then_with(|| a.name.cmp(&b.name))
        });
        matched
            .into_iter()
            .take(SHOWN)
            .map(|(_, skill)| Choice::Skill {
                name: skill.name.clone(),
                description: skill.description.clone(),
            })
            .collect()
    }

    /// Refreshes any open `$` or `/` menu once a core's skills list changes.
    pub fn skills_listed(&mut self, cx: &mut Context<Self>) {
        let open: Vec<(String, char, String)> = self
            .composers()
            .filter_map(|(owner, composing)| {
                let typed = &composing.menu.as_ref()?.typed;
                matches!(typed.trigger, '$' | '/')
                    .then(|| (owner.to_owned(), typed.trigger, typed.needle.clone()))
            })
            .collect();
        for (agent, trigger, needle) in open {
            let choices: Rc<[Choice]> = match trigger {
                '$' => self.skill_choices(&agent, &needle).into(),
                '/' => self.commands(&agent, &needle.to_lowercase()).into(),
                _ => continue,
            };
            if let Some(menu) = self
                .composing_mut(&agent)
                .and_then(|composing| composing.menu.as_mut())
            {
                menu.choices = choices;
                menu.selected = menu.selected.min(menu.choices.len().saturating_sub(1));
                self.redraw_composer(&agent, cx);
            }
        }
    }

    fn commands(&self, agent: &str, needle: &str) -> Vec<Choice> {
        let head = self
            .chats
            .open
            .get(agent)
            .and_then(|chat| chat.state.as_ref());
        let saved = self.saved_agent(agent);
        let yolo = saved.filter(|saved| {
            (self.reads.catalog.kind(&saved.provider))
                .is_some_and(|kind| kind.can_skip_asking(self.in_terminal(agent)))
        });
        let own = Own::ALL.into_iter().filter_map(|own| {
            let description = match own {
                Own::Side => saved
                    .filter(|saved| !saved.terminal)
                    .map(|_| t!("Ask aside, with this chat's context").to_owned()),
                Own::Model => head
                    .and_then(|head| head.model.as_ref())
                    .map(|_| t!("Pick the model").to_owned()),
                Own::Clear => saved.map(|_| t!("Start a fresh chat with this agent").to_owned()),
                Own::Fork => (saved.is_some() && head.is_some_and(|head| head.turned)).then(|| {
                    t!("Go on in a new chat that takes this one's words along").to_owned()
                }),
                Own::Yolo => yolo.map(|saved| {
                    match self
                        .effective_permission_mode(agent)
                        .unwrap_or(saved.permission_mode)
                    {
                        PermissionMode::Bypass => t!("Ask before acting again").to_owned(),
                        PermissionMode::WorkspaceWrite | PermissionMode::Auto => {
                            t!("Act without asking").to_owned()
                        }
                    }
                }),
            }?;
            Some((own, description))
        });
        let own: Vec<(Own, String)> = own.collect();
        let taken: Vec<&str> = own.iter().map(|(own, _)| own.name()).collect();
        let library = self.skills_for(agent);
        let theirs: Vec<Choice> = head
            .into_iter()
            .flat_map(|head| head.commands.iter())
            .filter(|command| {
                !taken.contains(&command.name.as_str()) && !duplicates_skill(&command.name, library)
            })
            .map(|command| Choice::Command {
                name: command.name.clone(),
                description: command.description.clone(),
                hint: command.hint.clone(),
            })
            .collect();
        let needle = needle.trim();
        if needle.is_empty() {
            let own_choices: Vec<Choice> = own
                .into_iter()
                .map(|(own, description)| Choice::Own(own, description))
                .collect();
            let skill_choices: Vec<Choice> = library
                .iter()
                .map(|skill| Choice::Skill {
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                })
                .collect();
            let skill_room = if theirs.is_empty() {
                COMMANDS_SHOWN.saturating_sub(own_choices.len())
            } else {
                3.min(COMMANDS_SHOWN.saturating_sub(own_choices.len()))
            };
            let mut shown = own_choices;
            let mut rest_skills = skill_choices.into_iter();
            shown.extend(rest_skills.by_ref().take(skill_room));
            let room = COMMANDS_SHOWN.saturating_sub(shown.len());
            shown.extend(theirs.into_iter().take(room));
            let room = COMMANDS_SHOWN.saturating_sub(shown.len());
            shown.extend(rest_skills.take(room));
            return shown;
        }
        let skill_query = needle.strip_prefix("sikemux:").unwrap_or(needle);
        let mut ranked: Vec<((u8, u8, usize), Choice)> = Vec::new();
        for (index, (own, description)) in own.into_iter().enumerate() {
            if let Some(rank) = name_rank(own.name(), needle) {
                ranked.push(((rank, 0, index), Choice::Own(own, description)));
            }
        }
        for (index, skill) in library.iter().enumerate() {
            if let Some(rank) = skill_rank(skill, skill_query) {
                ranked.push((
                    (rank, 1, index),
                    Choice::Skill {
                        name: skill.name.clone(),
                        description: skill.description.clone(),
                    },
                ));
            }
        }
        for (index, command) in theirs.into_iter().enumerate() {
            let Choice::Command { ref name, .. } = command else {
                continue;
            };
            if let Some(rank) = name_rank(&name.to_lowercase(), needle) {
                ranked.push(((rank, 2, index), command));
            }
        }
        ranked.sort_by_key(|(key, _)| *key);
        ranked
            .into_iter()
            .take(COMMANDS_SHOWN)
            .map(|(_, choice)| choice)
            .collect()
    }

    fn mates(&self, agent: &str, needle: &str) -> Vec<Choice> {
        let agent = self.written_to(agent);
        ranked_mates(agent, needle, self.nameable_by(agent))
    }

    /// The terminals `needle` names; `@terminal` lists them all.
    fn terminal_choices(&self, agent: &str, needle: &str) -> Vec<Choice> {
        let all = "terminal".starts_with(needle);
        (terminal_pages::readable(self, self.written_to(agent)).into_iter())
            .filter(|terminal| all || matches_mention_query(&terminal.name, needle))
            .take(SHOWN)
            .map(|terminal| Choice::Terminal(Arc::new(terminal)))
            .collect()
    }

    /// Asks the core for the closed agents the person named and the earlier chats that
    /// match `needle`, in the chat's own project, and offers them after the agents open now.
    fn look_back(
        &mut self,
        agent: &str,
        needle: String,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        let view = self.shown()?;
        let own = view
            .workspace
            .agents
            .iter()
            .find(|saved| saved.id == agent)?;
        let cwd = self
            .projects()
            .iter()
            .find(|project| project.id == own.project)?
            .path
            .clone();
        let open: Vec<(String, String)> = view
            .workspace
            .agents
            .iter()
            .filter_map(|saved| Some((saved.provider.clone(), saved.resume_id.clone()?)))
            .collect();
        let offered: Vec<String> = self
            .reads
            .catalog
            .agents()
            .map(|kind| kind.kind.clone())
            .collect();
        let target = self.chat_target(agent);
        let closed = target.request_typed::<call::ClosedAgents>(ClosedAgentsParams {
            cwd: PathBuf::from(&cwd),
        });
        let raw_needle = needle.clone();
        let wanted = needle.trim().to_lowercase();
        let search = (!wanted.is_empty()).then(|| {
            let params = SessionSearchParams {
                query: wanted.clone(),
                projects: Some(vec![PathBuf::from(&cwd)]),
                limit: Some(EARLIER_SHOWN),
                budget_ms: Some(EARLIER_BUDGET_MS),
            };
            (target, params)
        });
        let agent = agent.to_owned();
        Some(cx.spawn(async move |this, cx| {
            let offer = |choices: Vec<Choice>, cx: &mut gpui_kit::AsyncApp| {
                this.update(cx, |bench: &mut Workbench, cx| {
                    let menu = bench
                        .composing_mut(&agent)
                        .and_then(|composing| composing.menu.as_mut())
                        .filter(|menu| {
                            menu.typed.trigger == '@' && menu.typed.needle == raw_needle
                        });
                    if let Some(menu) = menu.filter(|_| !choices.is_empty()) {
                        menu.choices = menu.choices.iter().cloned().chain(choices).collect();
                        bench.redraw_composer(&agent, cx);
                    }
                })
                .ok();
            };
            let closed = closed.await.unwrap_or_default();
            let named: Vec<Choice> = closed
                .into_iter()
                .filter(|closed| matches_mention_query(&closed.name, &wanted))
                .take(SHOWN)
                .map(|closed| Choice::Earlier {
                    cli: closed.provider,
                    session: closed.session_id,
                    title: closed.title.unwrap_or_default(),
                    name: Some(closed.name),
                    active_at: None,
                })
                .collect();
            let sessions: Vec<String> = named
                .iter()
                .filter_map(|choice| match choice {
                    Choice::Earlier { session, .. } => Some(session.clone()),
                    _ => None,
                })
                .collect();
            offer(named, cx);
            let Some((target, params)) = search else {
                return;
            };
            cx.background_executor().timer(SETTLE).await;
            let found =
                (target.request_typed::<call::AgentSessions>(params).await).unwrap_or_default();
            let found = found
                .into_iter()
                .filter(|found| offered.iter().any(|kind| *kind == found.cli))
                .filter(|found| !open.contains(&(found.cli.to_string(), found.session_id.clone())))
                .filter(|found| !sessions.contains(&found.session_id))
                .map(|found| Choice::Earlier {
                    cli: found.cli.into_owned(),
                    session: found.session_id,
                    name: None,
                    title: found.title,
                    active_at: Some(found.active_at),
                })
                .collect();
            offer(found, cx);
        }))
    }

    /// Ranks the project's files and their folders for `needle` off the main thread, and
    /// shows the ranking in `agent`'s menu once it is in.
    fn rank_entries(&mut self, agent: &str, needle: String, cx: &mut Context<Self>) -> Task<()> {
        let project = self
            .project()
            .map(|project| project.path.to_string_lossy().into_owned());
        let searches = self.searches();
        let pages = match searches {
            Searches::Files => None,
            _ => self.found_pages(),
        };
        if searches != Searches::Library
            && (self.project_files.project != project || !self.project_files.listed())
        {
            self.project_files
                .read(project.as_deref(), &self.chat_target(agent));
        }
        if searches != Searches::Files && pages.is_none() && !self.reads_library() {
            self.refresh_front_pages(cx);
        }
        let files = self.project_files.files.clone();
        let pages = pages.unwrap_or_default();
        let ranking = cx.background_spawn(async move {
            let found = find::rank_pages(&needle, &pages, searches, SHOWN);
            let found = (found.into_iter())
                .filter_map(|place| pages.get(place).cloned().map(Choice::Page))
                .collect();
            match searches {
                Searches::Library => found,
                _ => find::among(ranked_entries(&needle, &files), found, SHOWN),
            }
        });
        let agent = agent.to_owned();
        cx.spawn(async move |this, cx| {
            let entries = ranking.await;
            this.update(cx, |bench, cx| {
                if let Some(menu) = bench
                    .composing_mut(&agent)
                    .and_then(|composing| composing.menu.as_mut())
                {
                    menu.choices = entries.into();
                    menu.selected = 0;
                    bench.redraw_composer(&agent, cx);
                }
            })
            .ok();
        })
    }

    /// Ranks the menu of `agent`'s draft again, once the core has listed the project's files.
    pub fn files_listed(&mut self, cx: &mut Context<Self>) {
        let menus: Vec<(String, String)> = self
            .composers()
            .filter_map(|(owner, composing)| {
                let typed = &composing.menu.as_ref()?.typed;
                (typed.trigger == '+').then(|| (owner.to_owned(), typed.needle.clone()))
            })
            .collect();
        for (agent, needle) in menus {
            let ranking = self.rank_entries(&agent, needle, cx);
            if let Some(menu) = self
                .composing_mut(&agent)
                .and_then(|composing| composing.menu.as_mut())
            {
                menu._ranking = Some(ranking);
            }
        }
    }

    /// Puts a chat dragged from the agent rail into `agent`'s draft at the caret, as naming it
    /// with `@` does: its agent, for the core to describe, or a closed chat, which the core opens
    /// again for the message.
    pub fn mention_chat(
        &mut self,
        agent: &str,
        chat: &DraggedChat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(composing) = self.composing_mut(agent) else {
            return;
        };
        let token = match (&chat.agent, &chat.recent) {
            (Some((id, name)), _) => {
                Some(InlineToken::new(format!("{AGENT}{id}"), format!("@{name}")))
            }
            (None, Some(recent)) => {
                let uri = recent
                    .split_once(':')
                    .map(|(cli, session)| format!("{EARLIER_URI}{cli}/{session}"));
                if let Some(uri) =
                    uri.filter(|uri| !composing.context.iter().any(|held| held.uri == *uri))
                {
                    composing.context.push(ChatContext {
                        uri,
                        title: chat.label.to_string(),
                        text: String::new(),
                    });
                }
                None
            }
            (None, None) => None,
        };
        composing.draft.update(cx, |draft, cx| {
            if let Some(token) = token {
                if let Err(error) = draft.replace_with_token(token, window, cx) {
                    eprintln!("sikemux: a dropped chat did not go into the draft: {error}");
                }
                draft.replace(" ", window, cx);
            }
            draft.focus_handle(cx).focus(window, cx);
        });
        self.redraw_composer(agent, cx);
    }

    /// Moves the menu's pick by `by`, round its ends.
    pub fn pick_choice(&mut self, agent: &str, by: isize, cx: &mut Context<Self>) {
        if let Some(menu) = self
            .composing_mut(agent)
            .and_then(|composing| composing.menu.as_mut())
        {
            let count = menu.choices.len();
            if count > 0 {
                menu.selected = crate::ui::list_picker::stepped(menu.selected, by, count);
                menu.scroll.scroll_to_item(menu.selected);
                self.redraw_composer(agent, cx);
            }
        }
    }

    /// Makes the word the menu answers ask for another kind of thing, as a click on its
    /// heading does, keeping what was typed after its key.
    pub fn switch_scope(
        &mut self,
        agent: &str,
        trigger: char,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(composing) = self.composing_mut(agent) else {
            return;
        };
        let Some(start) = (composing.menu.as_ref())
            .filter(|menu| menu.typed.trigger != trigger)
            .map(|menu| menu.typed.start)
        else {
            return;
        };
        composing.draft.update(cx, |draft, cx| {
            let caret = draft.cursor();
            draft.set_selected_range(start..start + 1, cx);
            draft.replace(trigger.to_string(), window, cx);
            draft.set_selected_range(caret..caret, cx);
        });
        self.offer(agent, cx);
    }

    pub fn dismiss_menu(&mut self, agent: &str, cx: &mut Context<Self>) {
        if let Some(composing) = self.composing_mut(agent) {
            composing.menu = None;
            self.redraw_composer(agent, cx);
        }
    }

    /// Writes choice `index` of the menu over the word it answers.
    pub fn take_choice(
        &mut self,
        agent: &str,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self.project().map(|project| project.path.clone());
        let target = self.chat_target(agent);
        let entry_at = (self.composing(agent))
            .and_then(|composing| composing.menu.as_ref())
            .and_then(|menu| menu.choices.get(index.unwrap_or(menu.selected)))
            .and_then(|choice| match choice {
                Choice::Entry { path, .. } => self.project_files.path_in_root(path),
                _ => None,
            });
        let Some(composing) = self.composing_mut(agent) else {
            return;
        };
        let Some(menu) = composing.menu.take() else {
            return;
        };
        let Some(choice) = menu.choices.get(index.unwrap_or(menu.selected)).cloned() else {
            return;
        };
        if let Choice::Own(own, _) = choice {
            composing.draft.update(cx, |draft, cx| {
                let end = draft.cursor();
                draft.set_selected_range(menu.typed.start..end, cx);
                draft.replace("", window, cx);
            });
            if own == Own::Side {
                let text = composing.draft.read(cx).value().trim().to_owned();
                composing
                    .draft
                    .update(cx, |draft, cx| draft.set_value("", window, cx));
                self.side_chat(agent, text, cx);
                return self.redraw_composer(agent, cx);
            }
            match own {
                Own::Side => {}
                Own::Model => composing.model_open = true,
                Own::Clear => self.fresh_chat(agent, cx),
                Own::Fork => self.fork_chat(agent, cx),
                Own::Yolo => {
                    crate::keymap::count(crate::workbench::actions::ToggleYolo::ID.name(), cx);
                    self.toggle_yolo(agent, cx)
                }
            }
            return self.redraw_composer(agent, cx);
        }
        let stashed = match &choice {
            Choice::Stashed(shown) => Some(shown.item.id.clone()),
            _ => None,
        };
        if let Some(id) = stashed
            .as_deref()
            .filter(|id| crate::stash::is_pending_id(id))
        {
            let _ = id;
            if let Some(composing) = self.composing_mut(agent) {
                composing.menu = Some(menu);
            }
            return self.redraw_composer(agent, cx);
        }
        if let Some(id) = stashed.clone().filter(|_| menu.pinned) {
            self.add_from_stash(agent, vec![id], window, cx);
            return self.redraw_composer(agent, cx);
        }
        if let (Choice::Tracked(item), Some(project)) = (&choice, &project) {
            let id = tracked_id(item);
            let answer =
                target.request_typed::<call::CodeHostTrackedContext>(TrackedContextParams {
                    project: project.to_string_lossy().into_owned(),
                    kind: item.kind,
                    number: item.number,
                });
            let agent = agent.to_owned();
            cx.spawn(async move |this, cx| {
                let context = match answer.await {
                    Ok(PluginOutcome::Value(context)) => {
                        serde_json::from_value::<ChatContext>(context).ok()
                    }
                    _ => None,
                };
                let Some(context) = context else {
                    return;
                };
                this.update(cx, |bench, cx| {
                    if let Some(composing) = bench.composing_mut(&agent) {
                        composing.tracked_context.insert(id, context);
                        bench.typed_draft(&agent, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
        if let Choice::Earlier {
            cli,
            session,
            name: None,
            title,
            ..
        } = &choice
        {
            let uri = format!("{EARLIER_URI}{cli}/{session}");
            if !composing.context.iter().any(|held| held.uri == uri) {
                composing.context.push(ChatContext {
                    uri,
                    title: title.clone(),
                    text: String::new(),
                });
            }
        }
        if let Choice::Page(page) = &choice {
            let uri = format!("{ARTIFACT_URI}{}", page.id);
            if !composing.context.iter().any(|held| held.uri == uri) {
                composing.context.push(ChatContext {
                    uri,
                    title: page.title.clone(),
                    text: format!(
                        "The person attached the artifact \"{}\" (page id {}).",
                        page.title, page.id
                    ),
                });
            }
        }
        composing.draft.update(cx, |draft, cx| {
            let end = draft.cursor();
            draft.set_selected_range(menu.typed.start..end, cx);
            let token = match &choice {
                Choice::Mate { id, name, .. } => {
                    Some(InlineToken::new(format!("{AGENT}{id}"), format!("@{name}")))
                }
                Choice::Entry { path, folder } => {
                    let whole = entry_at.clone().unwrap_or_else(|| {
                        project.as_deref().map_or_else(
                            || Path::new(path).to_path_buf(),
                            |project| project.join(path),
                        )
                    });
                    let tag = super::pills::file_tag(
                        &whole.to_string_lossy(),
                        draft.tokens().iter().map(InlineTokenSpan::token),
                    );
                    let kind = if *folder { FOLDER } else { FILE };
                    Some(InlineToken::new(
                        format!("{kind}{}", whole.to_string_lossy()),
                        tag,
                    ))
                }
                Choice::Command { name, .. } => Some(InlineToken::new(
                    format!("{COMMAND}{name}"),
                    format!("/{name}"),
                )),
                Choice::Skill { name, .. } => Some(InlineToken::new(
                    format!("{SKILL}{name}"),
                    format!("${name}"),
                )),
                Choice::Terminal(terminal) => Some(InlineToken::new(
                    format!("{TERMINAL}{}", terminal.id),
                    format!("@{}", clipped(&terminal.name)),
                )),
                Choice::Earlier {
                    cli,
                    session,
                    name: Some(name),
                    ..
                } => Some(InlineToken::new(
                    format!("{EARLIER}{cli}/{session}"),
                    format!("@{name}"),
                )),
                Choice::Earlier { .. } | Choice::Page(_) | Choice::Stashed(_) | Choice::Own(..) => {
                    draft.replace("", window, cx);
                    None
                }
                Choice::Tracked(item) => {
                    let sign = if item.kind == TrackedKind::Pull {
                        '!'
                    } else {
                        '#'
                    };
                    Some(
                        InlineToken::new(tracked_id(item), format!("{sign}{}", item.number))
                            .with_label(format!("#{} {}", item.number, item.title)),
                    )
                }
            };
            if let Some(token) = token {
                if let Err(error) = draft.replace_with_token(token, window, cx) {
                    eprintln!("sikemux: a mention did not go into the draft: {error}");
                }
            }
            if stashed.is_none() {
                draft.replace(" ", window, cx);
            }
        });
        if let Some(id) = stashed {
            self.add_from_stash(agent, vec![id], window, cx);
        }
        self.redraw_composer(agent, cx);
    }
}

/// The draft's token for an issue or pull request, by which its context goes with the message.
fn tracked_id(item: &TrackedItem) -> String {
    let kind = match item.kind {
        TrackedKind::Issue => "issue",
        TrackedKind::Pull => "pull",
    };
    format!("{TRACKED}{kind}:{}:{}", item.number, item.url)
}

/// `title` cut to what a menu row has room for.
fn clipped(title: &str) -> String {
    const ROOM: usize = 56;
    match title.char_indices().nth(ROOM) {
        Some((at, _)) => format!("{}…", title.get(..at).unwrap_or(title).trim_end()),
        None => title.to_owned(),
    }
}

fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The best files and folders for `needle`, a file before a folder of the same name.
fn ranked_entries(needle: &str, files: &Arc<Vec<String>>) -> Vec<Choice> {
    crate::fuzzy::rank_entries(needle, files, SHOWN)
        .into_iter()
        .map(|entry| Choice::Entry {
            path: entry.path,
            folder: entry.folder,
        })
        .collect()
}

/// Matches an open agent against what was typed after `@`: exact/prefix agent name first,
/// then `<agent>:<project>` / `<agent>/<project>`, then project name exact/prefix/substring.
fn mate_rank(name: &str, project: &str, needle: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(0);
    }
    let name = name.to_lowercase();
    let project = project.to_lowercase();
    if name == needle {
        return Some(0);
    }
    if name.starts_with(needle) {
        return Some(1);
    }
    if let Some((agent_q, project_q)) = needle.split_once([':', '/']) {
        let agent_ok = agent_q.is_empty() || matches_mention_query(&name, agent_q);
        let project_ok = project_q.is_empty() || project.contains(project_q);
        if agent_ok && project_ok {
            let exact_agent = !agent_q.is_empty() && name == agent_q;
            let exact_project = !project_q.is_empty() && project == project_q;
            let prefix_project = !project_q.is_empty() && project.starts_with(project_q);
            return Some(match (exact_agent, exact_project, prefix_project) {
                (true, true, _) => 0,
                (false, true, _) => 1,
                (true, false, true) => 2,
                (false, false, true) => 3,
                (true, false, false) => 4,
                (false, false, false) => 5,
            });
        }
        return None;
    }
    if name.split_whitespace().any(|word| word.starts_with(needle)) {
        return Some(2);
    }
    if project == needle {
        return Some(3);
    }
    if project.starts_with(needle) {
        return Some(4);
    }
    if project.contains(needle) {
        return Some(5);
    }
    None
}

fn ranked_mates(agent: &str, needle: &str, nameable: Vec<(String, AgentRow)>) -> Vec<Choice> {
    let needle = needle.trim().to_lowercase();
    let mut seen = HashSet::new();
    let mut ranked: Vec<((u8, usize), Choice)> = nameable
        .into_iter()
        .enumerate()
        .filter_map(|(index, (project, row))| {
            if row.id == agent || !seen.insert(row.id.clone()) {
                return None;
            }
            let mate = row.name?;
            let rank = mate_rank(&mate, &project, &needle)?;
            Some((
                (rank, index),
                Choice::Mate {
                    id: row.id,
                    name: mate,
                    title: row.titled.then_some(row.title),
                    project,
                    provider: row.provider,
                },
            ))
        })
        .collect();
    ranked.sort_by_key(|(key, _)| *key);
    ranked
        .into_iter()
        .take(MATES_SHOWN)
        .map(|(_, choice)| choice)
        .collect()
}

fn name_rank(name: &str, needle: &str) -> Option<u8> {
    if name == needle {
        Some(0)
    } else if name.starts_with(needle) {
        Some(1)
    } else if name.contains(needle) {
        Some(2)
    } else {
        None
    }
}

fn skill_rank(skill: &Skill, needle: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(0);
    }
    let name = skill.name.to_lowercase();
    if let Some(rank) = name_rank(&name, needle) {
        return Some(rank);
    }
    let description = skill.description.to_lowercase();
    if description.contains(needle) {
        return Some(3);
    }
    let words: Vec<&str> = needle.split_whitespace().collect();
    (words.len() > 1
        && words
            .iter()
            .all(|word| name.contains(word) || description.contains(word)))
    .then_some(3)
}

fn duplicates_skill(command_name: &str, skills: &[Skill]) -> bool {
    let Some(bare) = command_name
        .strip_prefix("sikemux:")
        .or_else(|| command_name.strip_prefix("skill:"))
        .or_else(|| command_name.strip_prefix('$'))
    else {
        return false;
    };
    skills.iter().any(|skill| skill.name == bare)
}

/// The kinds of thing the menu names, in the order its heading lists them.
const SCOPES: [(char, Icon, &str); 6] = [
    ('@', Icon::Agent, n!("Agents")),
    ('$', Icon::Book, n!("Skills")),
    ('#', Icon::Issue, n!("Issues")),
    ('!', Icon::PullRequest, n!("Pull requests")),
    ('+', Icon::File, n!("Files")),
    ('&', Icon::Stash, n!("Stash")),
];

/// Whether `owner`'s draft names things with `trigger`. A composer outside a chat names
/// agents and files alone: a call's answer carries no issue, and a command acts on a chat.
fn names(owner: &str, trigger: char) -> bool {
    crate::calls::reply::About::of(owner).is_none() || matches!(trigger, '@' | '+')
}

/// The menu over the draft of `agent`'s chat, while it offers anything, under a heading of the
/// kinds of thing it names; `repo` is the project's on its code host. It reads `bench`, which
/// is drawing it, and never the workbench's entity, which is busy drawing.
pub fn dock(
    bench: &Workbench,
    agent: &str,
    menu: &Menu,
    repo: Option<&str>,
    cx: &mut Context<Workbench>,
) -> Option<DockMenu> {
    let files = &bench.project_files;
    let searches = bench.searches();
    let t = crate::theme::Tokens::get(cx).clone();
    let trigger = menu.typed.trigger;
    if trigger == '&' {
        return None;
    }
    let headed = |dock: DockMenu| {
        if trigger == '/' {
            let title = if bench.skills_for(agent).is_empty() {
                t!("Commands")
            } else {
                t!("Commands & skills")
            };
            return dock.titled(title, "");
        }
        let scopes = SCOPES
            .iter()
            .filter(|(key, ..)| names(agent, *key))
            .map(|&(key, icon, label)| {
                let (this, agent) = (cx.weak_entity(), agent.to_owned());
                DockScope {
                    icon,
                    label: crate::i18n::tr(label).into(),
                    on: key == trigger,
                    choose: Rc::new(move |window: &mut Window, cx: &mut App| {
                        this.update(cx, |bench, cx| bench.switch_scope(&agent, key, window, cx))
                            .ok();
                    }),
                }
            })
            .collect();
        let aside = match trigger {
            '#' | '!' => repo.unwrap_or_default(),
            _ => "",
        };
        dock.heading(scopes, aside.to_owned())
    };
    if menu.choices.is_empty() {
        let blank = menu.typed.needle.is_empty();
        let empty = match trigger {
            '@' if blank => Some(DockMenu::empty(t!("No other agent yet"))),
            '@' => Some(DockMenu::empty(t!(
                "No agent, terminal or earlier chat matches"
            ))),
            '$' if blank => Some(DockMenu::empty(t!("No skills in Sikemux yet"))),
            '$' => Some(DockMenu::empty(t!("No skill matches"))),
            '+' if bench.project().is_none() => {
                Some(DockMenu::empty(t!("Open a project to pick its files")))
            }
            '+' if searches == Searches::Library => Some(match bench.found_pages() {
                Some(pages) if pages.is_empty() => {
                    DockMenu::empty(t!("Nothing in the Library yet"))
                }
                Some(_) => DockMenu::empty(t!("Nothing in the Library matches")),
                None if bench.reads_library() => DockMenu::loading(),
                None => DockMenu::empty(t!("The Library didn't open")),
            }),
            '+' if !files.listed() => Some(DockMenu::loading()),
            '+' => Some(DockMenu::empty(t!("Nothing in the project matches"))),
            '#' | '!' => Some(
                menu.empty
                    .clone()
                    .map_or_else(DockMenu::loading, DockMenu::empty),
            ),
            _ => menu.empty.clone().map(DockMenu::empty),
        };
        return empty.map(headed);
    }
    let this = cx.weak_entity();
    let tint = crate::theme::Tokens::get(cx).text_tertiary;
    let mut shown_kind = None;
    let mut slash_group: Option<u8> = None;
    let grouped_slash = trigger == '/' && menu.typed.needle.trim().is_empty();
    let rows = menu.choices.iter().enumerate().map(|(index, choice)| {
        let (this, agent) = (this.clone(), agent.to_owned());
        let choose = Rc::new(move |window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| {
                bench.take_choice(&agent, Some(index), window, cx)
            })
            .ok();
        });
        match choice {
            Choice::Mate {
                id,
                name,
                title,
                project,
                provider,
            } => {
                let row = bench.agent_by_id(id);
                let shown = DockRow::new(format!("@{name}"), choose).mark(
                    row.as_ref()
                        .map_or_else(|| ui::mark(provider, 13., cx), |agent| agent.mark(13., cx)),
                );
                match title {
                    Some(title) => shown.detail(title.clone()),
                    None => shown,
                }
                .place(project.clone())
                .state(row.and_then(|agent| ui::turn_mark(&agent.id, agent.turn.as_ref())))
            }
            Choice::Page(page) => DockRow::new(clipped(&page.title), choose)
                .mark(ui::icon(page.icon, 13.).text_color(tint).into_any_element())
                .aside(Some(t!("Library").into())),
            Choice::Entry { path, folder } => {
                let root = files.root_of(path);
                let path = root.map_or(path.as_str(), |(root, inside)| match inside {
                    "" => root.name.as_str(),
                    inside => inside,
                });
                let top = if root.is_some() { "" } else { "." };
                let parent = path.rsplit_once('/').map_or(top, |(parent, _)| parent);
                let mark = if *folder {
                    ui::icon(Icon::Folder, 13.)
                        .text_color(tint)
                        .into_any_element()
                } else {
                    crate::file_icons::icon(leaf(path), cx).map_or_else(
                        || {
                            ui::icon(Icon::File, 13.)
                                .text_color(tint)
                                .into_any_element()
                        },
                        |icon| gpui_kit::img(icon).size(px(13.)).into_any_element(),
                    )
                };
                DockRow::new(leaf(path).to_owned(), choose)
                    .code()
                    .mark(mark)
                    .detail(parent.to_owned())
                    .aside(root.map(|(root, _)| root.name.clone().into()))
            }
            Choice::Command {
                name,
                description,
                hint,
            } => {
                let divided = grouped_slash && slash_group.is_some_and(|group| group != 2);
                slash_group = Some(2);
                let row = DockRow::new(format!("/{name}"), choose)
                    .code()
                    .divided(divided);
                match hint {
                    Some(hint) if description.is_empty() => row.detail(hint.clone()),
                    hint => row
                        .detail(description.clone())
                        .aside(hint.clone().map(SharedString::from)),
                }
            }
            Choice::Skill { name, description } => {
                let divided = grouped_slash && slash_group.is_some_and(|group| group != 1);
                slash_group = Some(1);
                let row = DockRow::new(format!("${name}"), choose)
                    .code()
                    .mark(
                        ui::icon(Icon::Book, 13.)
                            .text_color(tint)
                            .into_any_element(),
                    )
                    .detail(description.clone())
                    .divided(divided);
                match trigger == '/' {
                    true => row.aside(Some(t!("skill").into())),
                    false => row,
                }
            }
            Choice::Terminal(terminal) => {
                let (icon, ink) = match terminal.ssh {
                    true => (Icon::Server, t.ssh),
                    false => (Icon::Terminal, t.live),
                };
                let row = DockRow::new(format!("@{}", clipped(&terminal.name)), choose)
                    .mark(ui::icon(icon, 13.).text_color(ink).into_any_element())
                    .aside(Some(t!("terminal").into()));
                match &terminal.command {
                    Some(command) => row.detail(command.clone()),
                    None => row,
                }
            }
            Choice::Own(own, description) => {
                slash_group = Some(0);
                DockRow::new(format!("/{}", own.name()), choose)
                    .code()
                    .detail(description.clone())
            }
            Choice::Earlier {
                cli,
                name,
                title,
                active_at,
                ..
            } => {
                let divided = shown_kind != Some(name.is_some());
                shown_kind = Some(name.is_some());
                let row = match name {
                    Some(name) => DockRow::new(format!("@{name}"), choose)
                        .detail(title.clone())
                        .aside(Some(t!("closed").into())),
                    None => DockRow::new(title.clone(), choose)
                        .aside(active_at.map(|at| crate::ui::time::age(at).into())),
                };
                row.mark(ui::mark(cli, 13., cx)).divided(divided)
            }
            Choice::Tracked(item) => {
                let (sign, icon) = match item.kind {
                    TrackedKind::Pull => ('!', Icon::PullRequest),
                    TrackedKind::Issue => ('#', Icon::Issue),
                };
                DockRow::new(format!("{sign}{}", item.number), choose)
                    .mark(ui::icon(icon, 13.).text_color(tint).into_any_element())
                    .detail(item.title.clone())
            }
            Choice::Stashed(shown) => {
                DockRow::new(clipped(&crate::stash::title(&shown.item)), choose)
                    .mark(crate::stash::mark(bench, &shown.item, 15., cx))
                    .detail(crate::stash::place(&shown.item))
            }
        }
    });
    let rows: Vec<DockRow> = rows.collect();
    Some(headed(
        DockMenu::new(rows, menu.selected)
            .found(menu.typed.needle.clone())
            .scroll(menu.scroll.clone()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts::Place;
    use gpui_kit::base::input::InputContent;
    use sikemux_view::chat::{SentChipKind, SentContext, WOKEN_URI};
    use sikemux_view::sent::{is_token_boundary, SentSpanAnchor};
    use sikemux_wire::protocol::{AgentGroup, AgentStatus};

    fn fake_row(id: &str, name: Option<&str>, project: &str, chief: bool) -> (String, AgentRow) {
        (
            project.to_owned(),
            AgentRow {
                id: id.to_owned(),
                provider: "claude".to_owned(),
                title: name.unwrap_or("Untitled").to_owned(),
                name: name.map(str::to_owned),
                titled: false,
                status: AgentStatus::Idle,
                subagents: 0,
                tasks: 0,
                project: project.to_owned(),
                face: None,
                group: AgentGroup::Idle,
                busy: false,
                background: false,
                active_at: 0,
                started_at: None,
                next_trigger: None,
                triggers: 0,
                line: None,
                called_at: None,
                lead: None,
                place: Place::This,
                reachable: true,
                pressure_hint: None,
                snoozed_until: None,
                settled_at: None,
                turn: None,
                chief,
                tags: Vec::new(),
                urgency: 0,
                activity: 0,
            },
        )
    }

    fn mate_ids(choices: &[Choice]) -> Vec<(&str, &str, &str)> {
        choices
            .iter()
            .filter_map(|choice| match choice {
                Choice::Mate {
                    id, name, project, ..
                } => Some((id.as_str(), name.as_str(), project.as_str())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn all_chiefs_beyond_eight_projects_appear_for_prefix_and_empty_query() {
        let projects = [
            "sikemux",
            "alpha",
            "beta",
            "gamma",
            "delta",
            "epsilon",
            "zeta",
            "eta",
            "theta",
            "iota",
            "kappa",
            "moodboard-studio",
            "academy-mobile",
            "marketingiq",
            "fernhill",
        ];
        let mut nameable: Vec<(String, AgentRow)> = projects
            .iter()
            .enumerate()
            .map(|(i, project)| fake_row(&format!("chief-{i}"), Some("Chief"), project, true))
            .collect();
        nameable.push(fake_row("self-worker", Some("Worker"), "sikemux", false));

        let by_prefix = ranked_mates("self-worker", "chie", nameable.clone());
        let found = mate_ids(&by_prefix);
        assert_eq!(found.len(), 15);
        assert_eq!(found[0], ("chief-0", "Chief", "sikemux"));
        for expected in [
            "moodboard-studio",
            "academy-mobile",
            "marketingiq",
            "fernhill",
        ] {
            assert!(
                found
                    .iter()
                    .any(|&(_, name, project)| name == "Chief" && project == expected),
                "expected @Chief in {expected} to appear in mention menu"
            );
        }

        let all = ranked_mates("self-worker", "", nameable);
        assert_eq!(all.len(), 15);
    }

    #[test]
    fn project_name_and_qualified_queries_find_and_rank_cleanly() {
        let nameable = vec![
            fake_row("c-sike", Some("Chief"), "sikemux", true),
            fake_row("c-front", Some("Chief"), "sikemux-front", true),
            fake_row("w-moody", Some("Moody"), "other", false),
            fake_row("c-my-mood", Some("Chief"), "my-moodboard", true),
            fake_row("c-mood", Some("Chief"), "moodboard-studio", true),
            fake_row("w-mood", Some("Designer"), "moodboard-studio", false),
            fake_row("c-mood", Some("Chief"), "moodboard-studio", true),
        ];

        // @moodboard finds moodboard-studio agents before substring my-moodboard, with no duplicates.
        let moodboard = ranked_mates("self", "moodboard", nameable.clone());
        assert_eq!(
            mate_ids(&moodboard),
            vec![
                ("c-mood", "Chief", "moodboard-studio"),
                ("w-mood", "Designer", "moodboard-studio"),
                ("c-my-mood", "Chief", "my-moodboard"),
            ]
        );

        // Agent-name prefix (@Moody) outranks project-name prefix (moodboard-studio),
        // which outranks project-name substring (my-moodboard).
        let mood = ranked_mates("self", "mood", nameable.clone());
        assert_eq!(
            mate_ids(&mood),
            vec![
                ("w-moody", "Moody", "other"),
                ("c-mood", "Chief", "moodboard-studio"),
                ("w-mood", "Designer", "moodboard-studio"),
                ("c-my-mood", "Chief", "my-moodboard"),
            ]
        );

        // Qualified <agent>:<project> and <agent>/<project> filter both agent and project.
        let colon = ranked_mates("self", "chief:mood", nameable.clone());
        assert_eq!(
            mate_ids(&colon),
            vec![
                ("c-mood", "Chief", "moodboard-studio"),
                ("c-my-mood", "Chief", "my-moodboard"),
            ]
        );
        let slash = ranked_mates("self", "chief/mood", nameable.clone());
        assert_eq!(mate_ids(&slash), mate_ids(&colon));

        // Exact project name outranks project prefix.
        let exact_proj = ranked_mates("self", "sikemux", nameable);
        assert_eq!(
            mate_ids(&exact_proj),
            vec![
                ("c-sike", "Chief", "sikemux"),
                ("c-front", "Chief", "sikemux-front"),
            ]
        );
    }

    #[test]
    fn multi_word_display_names_are_not_truncated_in_sent_spans() {
        let context = [
            SentContext::new(format!("{AGENT_URI}chief-1"), "@Chief on throne".to_owned()),
            SentContext::new(
                format!("{WOKEN_URI}eng-2"),
                "@Platform Eng · Deploy train".to_owned(),
            ),
            SentContext::new(
                format!("{AGENT_URI}priya-3"),
                "@Priya Nair is an agent in another project, core, not the person.".to_owned(),
            ),
        ];
        let text = "Ask @Chief on throne, (@Platform Eng), and @Priya Nair.";
        let spans = resolve_sent_spans(
            text,
            SentNames {
                context: &context,
                ..Default::default()
            },
        );
        let chips: Vec<(&str, SentChipKind, Option<&str>)> = spans
            .iter()
            .filter_map(|span| {
                let chip = span.chip.as_ref()?;
                Some((span.text.as_str(), chip.kind, chip.carried.as_deref()))
            })
            .collect();
        assert_eq!(
            chips,
            vec![
                (
                    "@Chief on throne",
                    SentChipKind::Agent,
                    Some("sikemux://agent/chief-1"),
                ),
                (
                    "@Platform Eng",
                    SentChipKind::Agent,
                    Some("sikemux://woken/eng-2"),
                ),
                (
                    "@Priya Nair",
                    SentChipKind::Agent,
                    Some("sikemux://agent/priya-3"),
                ),
            ]
        );
    }

    #[test]
    fn trailing_punctuation_and_chained_mentions_keep_exact_boundaries() {
        let agents = [
            ("Chief on throne".to_owned(), "chief".to_owned()),
            ("Robin".to_owned(), "robin".to_owned()),
        ];
        let text =
            "(@Chief on throne), @Chief on throne's fix! _@Robin_? @Chief on throne/@Robin: done.";
        let spans = resolve_sent_spans(
            text,
            SentNames {
                agents: &agents,
                ..Default::default()
            },
        );
        let matched: Vec<&str> = spans
            .iter()
            .filter(|span| span.chip.is_some())
            .map(|span| span.text.as_str())
            .collect();
        assert_eq!(
            matched,
            vec![
                "@Chief on throne",
                "@Chief on throne",
                "@Robin",
                "@Chief on throne",
                "@Robin",
            ]
        );
        let rebuilt: String = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(rebuilt, text);
    }

    #[test]
    fn boundary_checks_reject_emails_domains_and_longer_identifiers() {
        let text = "email@Robin.com @Robin.com @Robinson @Robin2 @Robin_2 @Robin-bot user_@Robin foo-@Robin @Robin/pkg node_modules/@Robin @Platform Engineer";
        assert!(!contains_mention(text, "@Robin"));
        assert!(!contains_mention(text, "@Platform Eng"));
        assert!(find_mention_ranges(text, "@Robin").is_empty());

        let mixed = "email@Robin.com and @Robinson, but ping @Robin and (@Robin).";
        let ranges = find_mention_ranges(mixed, "@Robin");
        let hits: Vec<Option<&str>> = ranges
            .iter()
            .map(|range| mixed.get(range.clone()))
            .collect();
        assert_eq!(hits, vec![Some("@Robin"), Some("@Robin")]);
        assert_eq!(ranges, vec![40..46, 52..58]);
        assert!(is_token_boundary(mixed, 40, 46));
        assert!(!is_token_boundary(mixed, 5, 11));
        assert!(!is_token_boundary(mixed, 20, 26));
    }

    #[test]
    fn anchored_spans_from_draft_tokens_disambiguate_nature_worker_collisions() {
        let raw = "  🚀 Ask @Robin and @Chief on throne!  ";
        let robin_at = raw.find("@Robin").expect("@Robin");
        let chief_at = raw.find("@Chief on throne").expect("@Chief on throne");
        let content = InputContent::new(raw)
            .with_token(
                robin_at..robin_at + "@Robin".len(),
                InlineToken::new(format!("{AGENT}explicit-robin"), "@Robin"),
            )
            .expect("robin token")
            .with_token(
                chief_at..chief_at + "@Chief on throne".len(),
                InlineToken::new(format!("{AGENT}chief-1"), "@Chief on throne"),
            )
            .expect("chief token");

        let leading = raw.len() - raw.trim_start().len();
        let trimmed = raw.trim();
        let anchors: Vec<SentSpanAnchor> = content
            .tokens()
            .iter()
            .filter_map(|span| {
                let uri = context_uri(span.token().id().as_ref())?;
                Some(SentSpanAnchor {
                    start: span.range().start - leading,
                    end: span.range().end - leading,
                    uri,
                })
            })
            .collect();
        assert_eq!(anchors.len(), 2);
        assert_eq!(
            trimmed.get(anchors[0].start..anchors[0].end),
            Some("@Robin")
        );
        assert_eq!(anchors[0].uri, "sikemux://agent/explicit-robin");
        assert_eq!(
            trimmed.get(anchors[1].start..anchors[1].end),
            Some("@Chief on throne")
        );
        assert_eq!(anchors[1].uri, "sikemux://agent/chief-1");

        // Even with a colliding ambient NATURE worker named Robin and a shorter Chief,
        // the anchored byte ranges bind directly to the explicit URIs.
        let spans = resolve_sent_spans(
            trimmed,
            SentNames {
                context: &[
                    SentContext::new(format!("{AGENT_URI}explicit-robin"), "@Robin".to_owned()),
                    SentContext::new(format!("{AGENT_URI}chief-1"), "@Chief on throne".to_owned()),
                ],
                agents: &[
                    ("Robin".to_owned(), "nature-robin".to_owned()),
                    ("Chief".to_owned(), "ambient-chief".to_owned()),
                ],
                anchors: &anchors,
                ..Default::default()
            },
        );
        let carried: Vec<(&str, &str)> = spans
            .iter()
            .filter_map(|span| {
                let uri = span.chip.as_ref()?.carried.as_deref()?;
                Some((span.text.as_str(), uri))
            })
            .collect();
        assert_eq!(
            carried,
            vec![
                ("@Robin", "sikemux://agent/explicit-robin"),
                ("@Chief on throne", "sikemux://agent/chief-1"),
            ]
        );
    }

    #[test]
    fn current_project_stays_first_and_self_is_excluded() {
        // `nameable_by` always delivers the current project's rows first.
        let nameable = vec![
            fake_row("own-chief", Some("Chief"), "sikemux", true),
            fake_row("own-self", Some("Suzi"), "sikemux", false),
            fake_row("own-peer", Some("Naobito"), "sikemux", false),
            fake_row("other-chief", Some("Chief"), "moodboard-studio", true),
            fake_row("other-suzi", Some("Suzi"), "moodboard-studio", false),
            fake_row("unnamed", None, "sikemux", false),
        ];

        let chiefs = ranked_mates("own-self", "chief", nameable.clone());
        assert_eq!(
            mate_ids(&chiefs),
            vec![
                ("own-chief", "Chief", "sikemux"),
                ("other-chief", "Chief", "moodboard-studio"),
            ]
        );

        let all = ranked_mates("own-self", "", nameable.clone());
        assert_eq!(
            mate_ids(&all),
            vec![
                ("own-chief", "Chief", "sikemux"),
                ("own-peer", "Naobito", "sikemux"),
                ("other-chief", "Chief", "moodboard-studio"),
                ("other-suzi", "Suzi", "moodboard-studio"),
            ]
        );

        let by_own_project = ranked_mates("own-self", "sikemux", nameable.clone());
        assert_eq!(
            mate_ids(&by_own_project),
            vec![
                ("own-chief", "Chief", "sikemux"),
                ("own-peer", "Naobito", "sikemux"),
            ]
        );

        let self_name = ranked_mates("own-self", "suzi", nameable);
        assert_eq!(
            mate_ids(&self_name),
            vec![("other-suzi", "Suzi", "moodboard-studio")]
        );
    }

    #[test]
    fn typed_trigger_handles_opening_punctuation_and_rejects_emails_or_midline_slash() {
        assert_eq!(
            typed("(@Chi", 5),
            Some(Typed {
                trigger: '@',
                start: 1,
                needle: "Chi".to_owned(),
            })
        );
        assert_eq!(
            typed("(_@Plat", 7),
            Some(Typed {
                trigger: '@',
                start: 2,
                needle: "Plat".to_owned(),
            })
        );
        assert_eq!(
            typed("@Azuma/@Swe", 11),
            Some(Typed {
                trigger: '@',
                start: 7,
                needle: "Swe".to_owned(),
            })
        );
        assert_eq!(typed("email@Robin", 11), None);
        assert_eq!(typed("node_modules/@scope", 19), None);
        assert_eq!(typed("(/side", 6), None);
        assert_eq!(
            typed("  /side", 7),
            Some(Typed {
                trigger: '/',
                start: 2,
                needle: "side".to_owned(),
            })
        );
    }

    #[test]
    fn mention_query_matches_multi_word_names_on_word_boundaries() {
        assert!(matches_mention_query("Chief on throne", "chief"));
        assert!(matches_mention_query("Chief on throne", "throne"));
        assert!(matches_mention_query("Platform Eng", "eng"));
        assert!(!matches_mention_query("Robin", "bin"));

        let nameable = vec![
            fake_row("chief-1", Some("Chief on throne"), "sikemux", true),
            fake_row("eng-2", Some("Platform Eng"), "core", false),
        ];
        assert_eq!(
            mate_ids(&ranked_mates("self", "throne", nameable.clone())),
            vec![("chief-1", "Chief on throne", "sikemux")]
        );
        assert_eq!(
            mate_ids(&ranked_mates("self", "throne:sike", nameable)),
            vec![("chief-1", "Chief on throne", "sikemux")]
        );
    }
}

#[cfg(test)]
mod stash_tray_tests {
    use super::*;
    use sikemux_accounts::protocol::{StashItem, StashKind};

    fn stash_choice(id: &str) -> Choice {
        Choice::Stashed(Box::new(ShownStashItem {
            item: StashItem {
                id: id.to_owned(),
                kind: StashKind::Prompt,
                url: None,
                text: Some(format!("prompt {id}")),
                note: None,
                name: None,
                mime: None,
                size: None,
                preview: None,
                links: None,
                attachments: None,
                target: None,
                from_device: None,
                created_at: "2026-12-16T02:00:00Z".to_owned(),
                taken_at: None,
            },
            title: format!("prompt {id}"),
            fresh: true,
            links: None,
            words: Some(format!("prompt {id}")),
        }))
    }

    #[test]
    fn open_stash_tray_refreshes_rows_total_count_selection_and_fresh_live() {
        let mut menu = Menu {
            typed: Typed {
                trigger: '&',
                start: 0,
                needle: String::new(),
            },
            choices: vec![stash_choice("s1"), stash_choice("s2"), stash_choice("s3")].into(),
            total: 10,
            selected: 2,
            empty: None,
            pinned: true,
            fresh: vec!["s1".to_owned(), "s2".to_owned()].into(),
            scroll: ScrollHandle::new(),
            _ranking: None,
        };

        // Taking s1 removes it immediately from the open tray, decrements total (10 -> 9),
        // clamps selection (2 -> 1), and drops s1 from fresh badges.
        let live: HashSet<String> = ["s2", "s3"].into_iter().map(str::to_owned).collect();
        menu.refresh_stash(
            vec![stash_choice("s2"), stash_choice("s3")].into(),
            9,
            &live,
        );

        let tray = menu.tray().expect("stash tray");
        let ids: Vec<&str> = tray.items.iter().map(|i| i.item.id.as_str()).collect();
        assert_eq!(ids, vec!["s2", "s3"]);
        assert_eq!(tray.total, 9);
        assert_eq!(tray.selected, 1);
        assert_eq!(tray.fresh, &["s2".to_owned()]);
    }
}
