//! Agent chat transcript and workbench lifecycle; rows update only from core changes.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::f32::consts::FRAC_PI_2;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use composing::*;
use gpui_kit::base::{Button as BaseButton, Scrollbar};
use gpui_kit::component::WindowExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, div, px, relative, AnyElement, App, AppContext, Context, Div, Entity, Focusable,
    FontWeight, HighlightStyle, Hsla, InteractiveElement, IntoElement, KeyBinding, ParentElement,
    Radians, SharedString, StatefulInteractiveElement, Styled, Subscription, Transformation,
    WeakEntity, Window,
};
#[cfg(test)]
use gpui_transcript::Row;
use gpui_transcript::{
    AwayChanged, CodeColours, EmptyChanged, FoundChanged, Pen, RowsChanged, Style, Transcript,
};
use looks::*;
use pane::{column, pressed};
use questions::*;
use reading::{Footer, Reading, RowIndex};
use row_state::{letter_doc, question_doc, request_doc, text_of};
use rows::*;
use sikemux_view::catalog::ChatDriver;
use sikemux_view::chat::{
    AgentLetter, AgentNotice, ChatConnection, ChatFailure, ChatHead, ChatPart, ChatRole,
    FailureKind, FiredRequest, LetterKind, MoveReason, NoticeSeverity, NoticeState, PermissionAsk,
    SubagentCard, TeamLine, WorkFold, WorkStretch,
};
use sikemux_view::layout::PaneKind;
use sikemux_view::questions::{AgentQuestion, QuestionState};
use sikemux_view::workspace::{ConfigPicker, WorkspaceAgent};
use sikemux_wire::protocol::{AgentStatus, ChatContext, ChatMark, PermissionMode};

use crate::agents::rows::AgentRow;
use crate::agents::setup::Installing;
use crate::chat::composer::{Act, Composer, Notice, Strip};
use crate::core::{Ask, ChatAsk, ChatNews, Target};
use crate::icons::Icon;
use crate::picture::Picture;
use crate::theme::Tokens;
use crate::ui::{Button, IconButton, Variant};
use crate::workbench::Workbench;
use crate::{motion, syntax, theme, ui};

mod announce;
mod app;
mod attach;
mod cards;
pub mod changes;
pub(crate) mod clip;
pub mod column;
pub mod composer;
mod composing;
mod content;
pub(crate) mod deliverable;
pub mod detail;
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
mod live_window;
mod looks;
mod math;
mod mention;
mod mermaid;
mod moving;
mod pane;
mod passage;
mod path_chip;
mod pills;
mod reading;
mod rotation;
mod row_state;
pub(crate) mod sync;
pub(crate) use attach::{
    agent_pill, agent_pill_of, artifact_pill, named, named_agents, pill, site_icon,
    unknown_agent_pill, with_agent_chips, Made, Mention, PillFace, SNIP_NAME,
};
pub(crate) use composing::{append, StashState};
pub(crate) use mention::find_mention_ranges;
pub use mention::Tray;
mod meta;
pub mod model_picker;
pub(crate) mod narrowed;
pub(crate) mod page;
mod questions;
mod rows;
mod schema;
mod shown;
pub(crate) mod sign_in_card;
mod stretch;
mod subagent;
mod switching;
mod trace;
pub(crate) use shown::{turn_picture, turn_picture_held};
pub(crate) mod bug_cards;
pub(crate) mod status;
mod team;
pub(crate) mod team_thread;
pub(crate) mod terminal_card;
mod tools;
pub(crate) mod vault_cards;
mod working;
pub(crate) use installing::installs_moved;

mod workbench;
mod worktree;

pub use attach::lasting;
pub(crate) use attach::{carried_files, drop_hint, takes_drops};
pub use composing::{dictate, ComposeStage, ComposerView, Composing, Sent};
pub(crate) use composing::{drafting, mounted};
use live_window::LiveWindow;
pub(crate) use mention::{AGENT, FILE, TRACKED};
pub(crate) use meta::clock;
pub use pane::pane;
pub(crate) use questions::radio;
pub use questions::{question_keys, Answering, Question};
pub use row_state::ChatRow;
pub(crate) use rows::ROW_SIDE;

const LONG_TEXT: usize = 20_000;
const CHAT_RESTS_AFTER: Duration = Duration::from_secs(60);
const WARM_CHAT_LIMIT: usize = 16;
const MOST_ARRIVING: usize = 64;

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

#[derive(Clone, PartialEq, gpui::Action)]
#[action(name = "questions.choose", no_json)]
pub struct Choose(pub usize);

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

#[derive(Clone, Copy, PartialEq)]
pub enum Press {
    Choose(usize),
    Up,
    Down,
    Left,
    Right,
    Pick,
}

static NEXT_MODE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) fn next_mode_generation() -> u64 {
    NEXT_MODE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OptimisticMode {
    pub(crate) mode: PermissionMode,
    pub(crate) generation: u64,
    pub(crate) in_flight: bool,
    pub(crate) settled_at: Option<std::time::Instant>,
}

#[derive(Default)]
pub struct Chats {
    pub open: HashMap<String, Chat>,
    pub(crate) arriving: Option<(String, Vec<ChatNews>)>,
    pub(crate) focused: Option<(String, bool)>,
    pub(crate) front: Option<String>,
    pub(crate) deliveries: HashMap<String, String>,
    pub(crate) finds: HashMap<String, String>,
    pub(crate) held_files: HashMap<String, (Vec<PathBuf>, Vec<ChatContext>)>,
    pub(crate) replies: HashMap<String, Composing>,
    pub(crate) pictures_for_new_chat: Option<Vec<attach::Made>>,
    pub(crate) resting: Option<(Vec<String>, gpui_kit::Task<()>)>,
    /// Recently visited chats ordered oldest-to-newest; the newest `WARM_CHAT_LIMIT` stay
    /// attached across project switches instead of detaching after `CHAT_RESTS_AFTER`.
    pub(crate) warm_lru: Vec<String>,
    /// Team threads open on a desk, by thread id.
    pub(crate) team: HashMap<String, team_thread::Open>,
    pub(crate) optimistic_modes: HashMap<String, OptimisticMode>,
}

impl Chats {
    /// Whether an open team thread holds session chat `agent`.
    pub(crate) fn held_by_team(&self, agent: &str) -> bool {
        (self.team.values()).any(|open| open.session() == Some(agent))
    }

    /// Whether what `agent`'s chat streams belongs in this window.
    pub(crate) fn hears(&self, agent: &str) -> bool {
        (self.open.get(agent)).is_some_and(|chat| !chat.resting)
            || (self.arriving.as_ref()).is_some_and(|(arriving, _)| arriving == agent)
    }

    pub(crate) fn touch(&mut self, agent: &str) {
        if self.warm_lru.last().map(String::as_str) == Some(agent) {
            return;
        }
        self.warm_lru.retain(|id| id != agent);
        self.warm_lru.push(agent.to_owned());
    }

    pub(crate) fn forget(&mut self, agent: &str) {
        self.warm_lru.retain(|id| id != agent);
        self.optimistic_modes.remove(agent);
    }

    /// Up to `WARM_CHAT_LIMIT` most recently visited open chats that stay attached off-stage.
    pub(crate) fn warm_set(&self) -> HashSet<&str> {
        self.warm_lru
            .iter()
            .rev()
            .filter(|id| self.open.contains_key(id.as_str()))
            .take(WARM_CHAT_LIMIT)
            .map(String::as_str)
            .collect()
    }
}

pub struct Chat {
    pub transcript: Entity<Transcript<ChatRow>>,
    looks: Rc<RefCell<Rc<Looks>>>,
    scale: f32,
    _theming: Subscription,
    _rows: [Subscription; 2],
    _found: [Subscription; 2],
    pub finding: Option<find::Finding>,
    plan_open: bool,
    activity_line: Entity<status::Activity>,
    /// The line that heads the running turn's work in the rows.
    working: Entity<working::Working>,
    /// The subagent whose own chat is open over this one's pane.
    subagent: Option<subagent::Opened>,
    announcer: Entity<announce::Announcer>,
    calls: Entity<crate::calls::InChat>,
    pub target: Target,
    /// Host whose layout strip holds this chat's tab (may differ from `target.place()` for
    /// a linked-host worker opened in its lead's project strip).
    pub tab_place: crate::hosts::Place,
    pub(crate) state: Option<ChatHead>,
    head_moved: bool,
    reader: Entity<Reading>,
    wanted: Vec<String>,
    pub mark: Option<ChatMark>,
    older_before: Option<u64>,
    asked_earlier: bool,
    /// True once tail rows were trimmed while scrolled up; only the head stays live until paging back.
    detached: bool,
    newer_after: Option<u64>,
    asked_later: bool,
    pub composer: Option<Composing>,
    picks: HashMap<String, Pick>,
    typed: HashMap<String, String>,
    drafted_for: Option<String>,
    shown: Option<String>,
    folded: Option<String>,
    groups_folded: HashSet<String>,
    waiting_seen: RefCell<motion::ListMemory<Waiting>>,
    /// How high the chat was last drawn while it asked for a permission.
    tall: Rc<Cell<Option<gpui_kit::Pixels>>>,
    cursor: Option<(String, usize)>,
    recalled: Option<(usize, String)>,
    replying: Option<String>,
    stopping: HashSet<String>,
    answering: HashSet<String>,
    pub awaits_agent: bool,
    file_menu: Option<files::FileMenu>,
    pub resting: bool,
    first_sent: Cell<Option<std::time::Instant>>,
    pub(crate) said: bool,
    pub(crate) narrowed: Option<narrowed::Narrowed>,
    pub(crate) outside: bool,
    ask_rows: usize,
    pub(crate) move_failed: bool,
    pub(crate) switching: Option<switching::Switching>,
    /// A sign-in just sent the chat's failed turn again, until its core says how that went.
    pub(crate) resuming: bool,
}

impl Chat {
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
        let arrivals = reader.clone();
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
                                window: None,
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
            .rise_in(crate::motion::ease_out(), move |rows, ix, cx| {
                let held = arrivals.read(cx).held_window.as_ref();
                held.is_some_and(|held| held.gives_room(rows, ix))
            })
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
        let working = cx.new(|_| working::Working::new(kept_looks.clone()));
        reader.update(cx, |reading, _| {
            reading.live_head = Some(working.clone().into());
        });
        let footer = cx.new(|cx| {
            Footer::new(
                stage.clone(),
                chat.clone(),
                calls.clone(),
                activity_line.clone(),
                vault_signal,
                cx,
            )
        });
        transcript.update(cx, |transcript, cx| transcript.set_footer(footer, cx));
        let tab_place = target.place().clone();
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
            working,
            subagent: None,
            announcer: cx.new(|_| announce::Announcer::default()),
            calls,
            target,
            tab_place,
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
            tall: Rc::default(),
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
            move_failed: false,
            switching: None,
            resuming: false,
        }
    }

    pub(crate) fn resume_mark(&self) -> Option<ChatMark> {
        (!self.detached).then(|| self.mark.clone()).flatten()
    }

    fn wanted(&mut self) -> Vec<String> {
        std::mem::take(&mut self.wanted)
    }

    fn follow_head(&mut self, cx: &mut App) {
        if self.ready() {
            self.awaits_agent = false;
        }
        self.follow_switch();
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

    fn follow_activity(&self, cx: &mut App) {
        let held = self.live_rows();
        let live = self.live_work(held.as_ref(), cx);
        let turn = (self.state.as_ref())
            .and_then(|head| head.turn.as_ref())
            .filter(|_| !self.is_new(cx) && self.switching.is_none());
        let starts = self.starts_after_move(cx);
        let doing = match starts {
            true => Some(status::Doing::said(t!("Starting agent"))),
            false => self.activity(),
        };
        let steady = !starts && self.just_works();
        // Work the reader opened folds again once it is over or another message takes over.
        let from = live.as_ref().map(|live| live.from.clone());
        let (was_work, was_open) = {
            let reading = self.reader.read(cx);
            (reading.live_work.clone(), reading.live_open)
        };
        let open = was_open && self.same_work(was_work.as_deref(), from.as_deref(), cx);
        if self.reader.read(cx).live_rows != held {
            self.reader.update(cx, |reading, cx| {
                reading.live_rows = held;
                cx.notify();
            });
        }
        if (&from, &open) != (&was_work, &was_open) {
            let same = self.same_work(was_work.as_deref(), from.as_deref(), cx);
            let (looks, transcript) = (&self.looks, &self.transcript);
            self.reader.update(cx, |reading, cx| {
                if !same {
                    reading.pass_window(was_open);
                }
                if let Some(live) = &live {
                    reading.open_window(live, || {
                        let window = LiveWindow::new(looks.clone(), transcript.downgrade());
                        cx.new(|_| window)
                    });
                }
                (reading.live_work, reading.live_open) = (from.clone(), open);
                cx.notify();
            });
        }
        let named = turn.is_some_and(|turn| turn.on.is_some());
        let waits = turn
            .filter(|turn| turn.state == sikemux_view::turn::TurnPhase::NeedsYou)
            .map(|turn| turn.since)
            // The permission can come before the turn says since when it waits.
            .or_else(|| {
                let head = self.state.as_ref()?;
                (!head.permissions.is_empty()).then_some(0)
            });
        let headed = live.is_some();
        self.working.update(cx, |working, cx| {
            working.set(live, doing.clone().filter(|_| !named && !steady), waits, cx)
        });
        let doing =
            doing.map(
                |doing| match self.switching.is_none() && self.shows_running_call(cx) {
                    true => doing.without_what(),
                    false => doing,
                },
            );
        let step = doing.as_ref().map(status::Doing::whole);
        let foot = self.activity_line.update(cx, |activity, cx| {
            activity.set_turn(turn, cx);
            activity.set_headed(headed, cx);
            activity.set(doing, cx);
            activity.foot()
        });
        if self.reader.read(cx).foot != foot {
            self.reader.update(cx, |reading, cx| {
                reading.foot = foot;
                cx.notify();
            });
        }
        let transcript = self.transcript.clone();
        self.announcer.update(cx, |announcer, cx| {
            if announcer.follow(turn, transcript.read(cx).rows(), step) {
                cx.notify();
            }
        });
    }

    /// Whether the work that starts at row `now` is what started at row `was`. Older rows loaded
    /// or let go move where the rows held of it start.
    fn same_work(&self, was: Option<&str>, now: Option<&str>, cx: &App) -> bool {
        let (Some(was), Some(now)) = (was, now) else {
            return false;
        };
        let rows = self.transcript.read(cx).rows();
        let at = |id: &str| rows.iter().position(|row| row.message.id == id);
        was == now || at(was).is_none_or(|was| at(now).is_some_and(|now| now < was))
    }

    /// The rows the core says are running work, unless the rows held stop short of the latest.
    fn live_rows(&self) -> Option<reading::LiveRows> {
        if self.detached || self.newer_after.is_some() {
            return None;
        }
        let work = self.state.as_ref()?.live_work.as_ref()?;
        Some(reading::LiveRows {
            from: work.from.clone(),
            last: self.narrowed.is_some().then(|| work.last.clone()),
            more_above: self.older_before.is_some(),
        })
    }

    /// The work `Quiet` folds away while the turn runs, when the core says it has any.
    fn live_work(&self, held: Option<&reading::LiveRows>, cx: &App) -> Option<working::Live> {
        if detail::current(cx) != sikemux_view::prefs::ChatDetail::Quiet {
            return None;
        }
        let work = self.state.as_ref()?.live_work.as_ref()?;
        let rows = self.transcript.read(cx).rows();
        let first = rows.get(rows::live_from(rows, held?)?)?;
        Some(working::Live {
            from: first.message.id.clone(),
            began: work.began,
        })
    }

    /// Whether the call that runs shows as its own line right over the line under the last
    /// row, which then need not say again what the call is on.
    fn shows_running_call(&self, cx: &App) -> bool {
        if detail::current(cx) == sikemux_view::prefs::ChatDetail::Quiet {
            return false;
        }
        let Some(active) = (self.state.as_ref()).and_then(|head| head.active_tool.as_deref())
        else {
            return false;
        };
        (self.transcript.read(cx).rows().last())
            .is_some_and(|row| row.message.parts.iter().any(|part| part.id() == active))
    }

    pub(crate) fn hold_place(&self, cx: &mut App) {
        self.transcript
            .update(cx, |transcript, cx| transcript.hold_place(cx));
    }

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

    fn replied(&mut self, request: &str, error: Option<String>, transient: bool) {
        if self.replying.as_deref() == Some(request) {
            self.replying = None;
        }
        self.failed(error, transient);
    }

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

    fn task_stopped(&mut self, task: &str, error: Option<String>, transient: bool) {
        self.stopping.remove(task);
        self.failed(error, transient);
    }

    fn failed(&mut self, error: Option<String>, transient: bool) {
        if let (Some(error), Some(composing)) = (error, self.composer.as_mut()) {
            composing.set_refusal(error, transient);
        }
        self.head_moved = true;
    }

    pub(crate) fn clear_transient_refusal(&mut self) -> bool {
        let cleared = self
            .composer
            .as_mut()
            .is_some_and(Composing::clear_transient_refusal);
        if cleared {
            self.head_moved = true;
        }
        cleared
    }

    fn forget_choices(&mut self) {
        self.move_failed = false;
        if let Some(state) = self.state.as_mut() {
            state.model = None;
            state.effort = None;
            state.speed = None;
            state.models_unread = None;
        }
        self.head_moved = true;
    }

    fn move_failed(&mut self, error: String) {
        self.move_failed = true;
        let head = self.state.get_or_insert_with(ChatHead::default);
        head.models_unread = Some(ChatFailure {
            kind: FailureKind::Other,
            details: Some(error),
            account: None,
            resumes_at: None,
            carry_on_with: None,
            verify_at: None,
        });
        self.head_moved = true;
    }

    pub fn take_head_moved(&mut self) -> bool {
        std::mem::take(&mut self.head_moved)
    }

    pub(crate) fn last_said(&self, cx: &App) -> u64 {
        said_at(self.transcript.read(cx).rows())
    }

    /// As `last_said`, counting the rows heard since the last frame drawn.
    fn said_now(&self, cx: &mut App) -> u64 {
        (self.transcript).update(cx, |transcript, cx| said_at(transcript.settled(cx)))
    }

    pub fn rescale(&mut self, scale: f32, cx: &mut App) {
        if scale == self.scale {
            return;
        }
        self.scale = scale;
        let style = self.looks.borrow().rescale(scale);
        self.transcript
            .update(cx, |transcript, cx| transcript.restyle(style, cx));
    }

    pub fn widen(&self, cx: &mut App) {
        self.transcript
            .update(cx, |transcript, cx| transcript.remeasure(cx));
    }

    pub fn set_detail(&self, cx: &mut App) {
        self.reader.update(cx, |reading, cx| {
            reading.clear_detail_overrides();
            cx.notify();
        });
        self.follow_activity(cx);
        self.transcript
            .update(cx, |transcript, cx| transcript.remeasure(cx));
    }

    pub fn waiting(&self) -> Vec<String> {
        self.state.as_ref().map_or(Vec::new(), |head| {
            head.queued
                .iter()
                .map(|queued| queued.text.trim().to_owned())
                .filter(|text| !text.is_empty())
                .collect()
        })
    }

    pub fn ready(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|head| head.connection == ChatConnection::Ready)
    }

    pub fn running(&self) -> bool {
        self.state.as_ref().is_some_and(|head| head.running)
    }

    pub fn resumes_at(&self) -> Option<u64> {
        let failure = self.state.as_ref()?.failure.as_ref()?;
        failure
            .resumes_at
            .filter(|at| *at > crate::ui::time::now_ms())
    }

    pub(crate) fn sending_first(&self, cx: &App) {
        if self.is_new(cx) && self.first_sent.get().is_none() {
            self.first_sent.set(Some(std::time::Instant::now()));
        }
    }

    pub fn welcome_gone(&self, cx: &App) -> Option<f32> {
        let Some(sent) = self.first_sent.get() else {
            return self.is_new(cx).then_some(0.);
        };
        let leaves = crate::motion::WELCOME_LEAVES;
        let through = sent.elapsed().as_secs_f32() / leaves.duration.as_secs_f32();
        (through < 1. && !cx.reduce_motion()).then(|| leaves.at(through))
    }

    pub fn is_new(&self, cx: &App) -> bool {
        if self.narrowed.is_some() {
            return false;
        }
        (self.state.is_some() || !self.said) && self.transcript.read(cx).rows().is_empty()
    }

    pub fn placed(&self) -> Option<&sikemux_view::chat::AccountMove> {
        self.state.as_ref()?.placed.as_ref()
    }

    pub fn has_snapshot(&self) -> bool {
        self.state.is_some()
    }

    pub fn activity_step(&self) -> Option<String> {
        self.activity().map(|doing| doing.whole().to_string())
    }

    pub fn latest_assistant_reply(&self, cx: &App) -> Option<(String, String)> {
        latest_assistant_reply(self.transcript.read(cx).rows())
    }

    pub fn latest_user_text(&self, cx: &App) -> Option<String> {
        latest_user_text(self.transcript.read(cx).rows())
    }
}

/// Text of the most recent user message in `rows`, if any.
pub(crate) fn latest_user_text(rows: &[ChatRow]) -> Option<String> {
    let row = rows
        .iter()
        .rev()
        .find(|row| row.message.role == ChatRole::User)?;
    let texts: Vec<&str> = row
        .message
        .parts
        .iter()
        .filter_map(|part| match part {
            ChatPart::Text { text, .. } => {
                let trimmed = text.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            }
            _ => None,
        })
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n\n"))
}

/// Latest assistant text reply after the most recent user message, keyed by its last row/part
/// and length so live calls only speak genuinely new finished replies once.
pub(crate) fn latest_assistant_reply(rows: &[ChatRow]) -> Option<(String, String)> {
    let start = rows
        .iter()
        .rposition(|row| row.message.role == ChatRole::User)
        .map_or(0, |at| at + 1);
    let mut texts = Vec::new();
    let mut last_key = None;
    for row in rows.iter().skip(start) {
        if row.message.role != ChatRole::Assistant
            || row.message.fold.is_some()
            || row.message.team.is_some()
        {
            continue;
        }
        for part in &row.message.parts {
            if let ChatPart::Text { id, text, .. } = part {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    texts.push(trimmed);
                    last_key = Some((row.message.id.as_str(), id.as_str()));
                }
            }
        }
    }
    let (row_id, part_id) = last_key?;
    let joined = texts.join("\n\n");
    Some((format!("{row_id}:{part_id}:{}", joined.len()), joined))
}

/// When the last of `rows` was said.
fn said_at(rows: &[ChatRow]) -> u64 {
    (rows.iter().rev())
        .find_map(|row| row.message.ended_at.or(row.message.sent_at))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use sikemux_view::chat::ChatMessage;

    use super::*;

    fn row_from_json(value: serde_json::Value) -> ChatRow {
        let message: ChatMessage = serde_json::from_value(value).expect("chat message");
        ChatRow::new(message)
    }

    #[test]
    fn latest_assistant_reply_ignores_pre_user_folds_and_thoughts() {
        let rows = [
            row_from_json(serde_json::json!({
                "id": "m1",
                "role": "assistant",
                "parts": [{ "kind": "text", "id": "p1", "text": "Old greeting" }],
            })),
            row_from_json(serde_json::json!({
                "id": "m2",
                "role": "user",
                "parts": [{ "kind": "text", "id": "p2", "text": "Check CI status" }],
            })),
            row_from_json(serde_json::json!({
                "id": "m3",
                "role": "assistant",
                "fold": {
                    "id": "m3",
                    "last": "m3",
                    "from": 0,
                    "shown": [],
                    "calls": 2,
                    "thought": false,
                },
                "parts": [{ "kind": "text", "id": "p3", "text": "Folded summary" }],
            })),
            row_from_json(serde_json::json!({
                "id": "m4",
                "role": "assistant",
                "parts": [
                    { "kind": "thought", "id": "p4a", "text": "internal thinking" },
                    { "kind": "text", "id": "p4b", "text": "All green." },
                ],
            })),
        ];

        assert_eq!(latest_user_text(&rows).as_deref(), Some("Check CI status"));
        let (key, text) = latest_assistant_reply(&rows).expect("latest reply");
        assert_eq!(text, "All green.");
        assert_eq!(key, "m4:p4b:10");
    }
}
