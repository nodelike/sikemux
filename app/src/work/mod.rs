//! The desk's Work page: one feed of every Work, what needs the person first and finished Work
//! last, and a tab-free one-column memo for any one Work.

mod list;
mod memo;
pub(crate) mod model;
mod parts;
mod search;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use chrono::{Local, TimeZone};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, App, AppContext, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, ListAlignment,
    ListState, Render, ScrollHandle, Styled, Subscription, WeakEntity, Window,
};
use sikemux_calls::board::BoardUpdateParams;
use sikemux_calls::call;
use sikemux_calls::params::AskParams;
use sikemux_calls::work::{
    WorkCheckExternalParams, WorkDetailParams, WorkPromoteRunParams, WorkRunNowParams,
    WorkRunsParams, WorkSetLifecycleParams, WorkSetPausedParams,
};
use sikemux_view::calls::PersonCall;
use sikemux_view::now::AskSaid;
use sikemux_view::work::{WorkLifecycle, WorkRun};

use crate::calls::reply;
use crate::workbench::Workbench;
use model::{Holder, Lifecycle, Sources, WorkBoard, WorkItem, WorkState};

pub(crate) use parts::external_tag;

/// Activity lines shown before the earlier ones fold away.
const EVENTS: usize = 5;
/// Files and links shown before View all.
const FILES: usize = 4;
/// Recent runs a standing Work's ledger reads.
const RUNS: usize = 6;
/// Pane widths below this use the compact 2-line split-pane layout.
pub(super) const NARROW: f32 = 640.;
/// Pane widths below this have no room for a search field beside the page's name.
const TIGHT: f32 = 300.;

/// How much room the pane has, as last measured.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Room {
    Tight,
    Narrow,
    Wide,
}

impl Room {
    fn of(width: f32) -> Self {
        match width {
            // Not measured yet.
            width if width <= 1. => Self::Narrow,
            width if width < TIGHT => Self::Tight,
            width if width < NARROW => Self::Narrow,
            _ => Self::Wide,
        }
    }
}

/// Where the one button on a Work's memo leads.
enum Source {
    /// The ask waiting on the person, by call id.
    Ask(String),
    /// The chat of the agent that has it.
    Chat(String),
    Link(String),
}

pub(crate) fn install(cx: &mut App) {
    search::install(cx);
}

pub struct Page {
    bench: WeakEntity<Workbench>,
    agent: String,
    /// The Work whose memo is open.
    open: Option<String>,
    /// What the list is narrowed to.
    filter: Option<list::Filter>,
    search: Entity<search::Search>,
    /// Work whose outside wait is being checked right now.
    checking: HashSet<String>,
    snoozed_open: bool,
    dropped_open: bool,
    /// The memo's Activity shows only changes of hands.
    activity_handoffs: bool,
    activity_all: bool,
    files_all: bool,
    /// The memo's Triggers and Playbook strips, unfolded.
    triggers_open: bool,
    rules_open: bool,
    /// Each standing Work's recent runs, with the last run they were read after.
    runs: HashMap<String, (Option<u64>, Vec<WorkRun>)>,
    reading_runs: HashSet<String>,
    /// What was asked for in each Work read so far, with when the Work last moved before that.
    requests: HashMap<String, (u64, Rc<[AskSaid]>)>,
    reading_requests: HashSet<String>,
    /// The memo's request shows whole, with everything said under it.
    request_open: bool,
    /// Where Activity sits among the memo's blocks, for the hand-off count to jump to.
    activity_at: usize,
    /// Last measured pane width in logical pixels, for responsive narrow/wide layout.
    pane_width: Rc<Cell<f32>>,
    /// The list's lines as last drawn, and where it is scrolled to.
    lines: Vec<list::Line>,
    list: ListState,
    /// What the list shows was just narrowed or widened, so it starts from its top again.
    to_top: bool,
    memo_scroll: ScrollHandle,
    /// The words of the ask on the open memo.
    ask: crate::calls::AskProse,
    /// The ask picked from those open on the Work, over the one it waits on.
    asked: Option<String>,
    focus: FocusHandle,
    _cards: Subscription,
}

impl Page {
    pub(crate) fn new(
        agent: &str,
        cards: Entity<crate::calls::Cards>,
        cx: &mut Context<Workbench>,
    ) -> Entity<Self> {
        let bench = cx.entity().downgrade();
        let agent = agent.to_owned();
        cx.new(|cx| {
            let page = cx.weak_entity();
            let search = cx.new(|_| search::Search::new(page));
            Self {
                bench,
                agent,
                open: None,
                filter: None,
                search,
                checking: HashSet::new(),
                snoozed_open: false,
                dropped_open: false,
                activity_handoffs: false,
                activity_all: false,
                files_all: false,
                triggers_open: false,
                rules_open: false,
                runs: HashMap::new(),
                reading_runs: HashSet::new(),
                requests: HashMap::new(),
                reading_requests: HashSet::new(),
                request_open: false,
                activity_at: 0,
                pane_width: Rc::new(Cell::new(0.)),
                lines: Vec::new(),
                list: ListState::new(0, ListAlignment::Top, gpui_kit::px(800.)),
                to_top: false,
                memo_scroll: ScrollHandle::new(),
                ask: crate::calls::AskProse::new(cx),
                asked: None,
                focus: cx.focus_handle(),
                _cards: cx.observe(&cards, |_, _, cx| cx.notify()),
            }
        })
    }

    fn board(&self, cx: &App) -> WorkBoard {
        (self.bench.upgrade()).map_or_else(WorkBoard::default, |bench| {
            board_of(bench.read(cx), &self.agent, cx)
        })
    }

    /// Sends one of the standing Work calls for task `work_id`, then rereads the board and says
    /// `done` (or `failed` with the core's reason).
    fn send<T: 'static, F>(
        &self,
        ask: impl FnOnce(crate::core::Target, String) -> F,
        failed: &'static str,
        done: String,
        cx: &mut App,
    ) where
        F: std::future::Future<Output = Result<T, String>> + 'static,
    {
        let agent = self.agent.clone();
        self.with_bench(cx, |bench, cx| {
            let Some(project) = crate::calls::project_of(bench, &agent) else {
                return;
            };
            let asked = ask(bench.target(), project);
            bench.report(
                asked,
                failed,
                move |bench, _, cx| {
                    crate::task_list::reread(bench);
                    bench.notify(crate::toast::success(done), cx);
                    bench.parts.redraw_stage(cx);
                },
                cx,
            );
        });
    }

    /// Switches a Work between finite and standing, for everyone.
    fn set_lifecycle(&mut self, work_id: u64, lifecycle: Lifecycle, cx: &mut Context<Self>) {
        let (lifecycle, done) = match lifecycle {
            Lifecycle::Standing => (WorkLifecycle::Standing, t!("Made standing")),
            Lifecycle::Finite => (WorkLifecycle::Finite, t!("Made finite")),
        };
        self.send(
            |at, project| {
                at.request_typed::<call::WorkSetLifecycle>(WorkSetLifecycleParams {
                    project,
                    work_id,
                    lifecycle,
                    reason: None,
                })
            },
            t!("The lifecycle did not change"),
            done.to_owned(),
            cx,
        );
    }

    /// Holds or releases a standing Work's triggers.
    fn set_paused(&mut self, work_id: u64, paused: bool, cx: &mut Context<Self>) {
        let done = match paused {
            true => t!("Paused. Nothing runs until you resume."),
            false => t!("Watching again"),
        };
        self.send(
            |at, project| {
                at.request_typed::<call::WorkSetPaused>(WorkSetPausedParams {
                    project,
                    work_id,
                    paused,
                    reason: None,
                })
            },
            t!("It did not change"),
            done.to_owned(),
            cx,
        );
    }

    /// Runs a standing Work once now, outside its triggers.
    fn run_now(&mut self, work_id: u64, cx: &mut Context<Self>) {
        self.send(
            |at, project| {
                at.request_typed::<call::WorkRunNow>(WorkRunNowParams {
                    project,
                    work_id,
                    prompt: None,
                })
            },
            t!("It did not run"),
            t!("Running now").to_owned(),
            cx,
        );
    }

    /// Turns one run into its own finite Work, a child of this one.
    fn promote_run(&mut self, work_id: u64, run_id: String, key: String, cx: &mut Context<Self>) {
        self.runs.remove(&key);
        self.send(
            |at, project| {
                at.request_typed::<call::WorkPromoteRun>(WorkPromoteRunParams {
                    project,
                    work_id,
                    run_id,
                    title: None,
                    details: None,
                })
            },
            t!("It was not promoted"),
            t!("Promoted to its own work").to_owned(),
            cx,
        );
        cx.notify();
    }

    /// The runs read for `item`, reading them again once a newer run has finished.
    fn runs_of(&mut self, item: &WorkItem, cx: &mut Context<Self>) -> Vec<WorkRun> {
        let (Some(work_id), Lifecycle::Standing) = (item.task, item.lifecycle) else {
            return Vec::new();
        };
        let last = item
            .standing
            .as_ref()
            .and_then(|standing| standing.last_run_at);
        let held = self.runs.get(&item.key);
        if held.is_none_or(|(read_after, _)| *read_after != last)
            && self.reading_runs.insert(item.key.clone())
        {
            let (key, this, agent) = (
                item.key.clone(),
                cx.entity().downgrade(),
                self.agent.clone(),
            );
            self.with_bench(cx, |bench, cx| {
                let Some(project) = crate::calls::project_of(bench, &agent) else {
                    return;
                };
                let asked = (bench.target()).request_typed::<call::WorkRuns>(WorkRunsParams {
                    project,
                    work_id,
                    limit: Some(RUNS),
                    before: None,
                    filter: None,
                });
                cx.spawn(async move |_, cx| {
                    let answer = asked.await;
                    let _ = this.update(cx, |page, cx| {
                        page.reading_runs.remove(&key);
                        let runs = answer.map(|answer| answer.runs).unwrap_or_default();
                        page.runs.insert(key, (last, runs));
                        cx.notify();
                    });
                })
                .detach();
            });
        }
        (self.runs.get(&item.key)).map_or_else(Vec::new, |(_, runs)| runs.clone())
    }

    /// What was asked for in `item`, first message first, reading it again once the Work moves;
    /// none until the core has answered.
    fn request_of(&mut self, item: &WorkItem, cx: &mut Context<Self>) -> Option<Rc<[AskSaid]>> {
        let id = item.task?;
        let since = item.since;
        let held = self.requests.get(&item.key);
        if held.is_none_or(|(read_at, _)| *read_at != since)
            && self.reading_requests.insert(item.key.clone())
        {
            let (key, this, agent) = (
                item.key.clone(),
                cx.entity().downgrade(),
                self.agent.clone(),
            );
            let asked_by_person = item.requester == Holder::You;
            self.with_bench(cx, |bench, cx| {
                let Some(project) = crate::calls::project_of(bench, &agent) else {
                    return;
                };
                let at = bench.target();
                cx.spawn(async move |_, cx| {
                    let said = match asked_by_person {
                        true => (at.request_typed::<call::AskSaid>(AskParams { project, id }))
                            .await
                            .unwrap_or_default(),
                        false => (at.request_typed::<call::WorkDetail>(WorkDetailParams {
                            project,
                            work_id: id,
                            run_limit: Some(1),
                        }))
                        .await
                        .ok()
                        .and_then(|detail| detail.item.details)
                        .map(|text| AskSaid {
                            at: since,
                            text,
                            images: Vec::new(),
                            call: None,
                        })
                        .into_iter()
                        .collect(),
                    };
                    let _ = this.update(cx, |page, cx| {
                        page.reading_requests.remove(&key);
                        page.requests.insert(key, (since, said.into()));
                        cx.notify();
                    });
                })
                .detach();
            });
        }
        (self.requests.get(&item.key)).map(|(_, said)| said.clone())
    }

    fn room(&self) -> Room {
        Room::of(self.pane_width.get())
    }

    fn is_narrow(&self) -> bool {
        self.room() != Room::Wide
    }

    fn me(&self, cx: &App) -> parts::Me {
        (self.bench.upgrade()).and_then(|bench| bench.read(cx).picture())
    }

    /// Everyone the memo can draw by their own face.
    fn faces(&self, cx: &App) -> parts::Faces {
        let Some(bench) = self.bench.upgrade() else {
            return parts::Faces::default();
        };
        let bench = bench.read(cx);
        parts::Faces {
            me: bench.picture(),
            agents: (bench.agent_by_id(&self.agent))
                .map(|row| bench.agents_at(&row.place, &row.project))
                .unwrap_or_default(),
        }
    }

    /// Whether the agent that has `item` is in the middle of a turn.
    fn is_live(&self, item: &WorkItem, cx: &App) -> bool {
        (self.bench.upgrade().zip(item.agent.as_deref()))
            .and_then(|(bench, agent)| bench.read(cx).agent_by_id(agent))
            .is_some_and(|agent| agent.busy && agent.reachable)
    }

    fn show(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let finished = (self.board(cx).find(&key))
            .filter(|item| item.state == WorkState::Done && item.dropped.is_none())
            .and_then(|item| item.task);
        if let Some(id) = finished {
            let agent = self.agent.clone();
            self.with_bench(cx, |bench, _| {
                crate::task_list::seen_finished(bench, &agent, id)
            });
        }
        let waiting = (self.board(cx).find(&key)).is_some_and(|item| {
            item.state == WorkState::NeedsYou && item.snoozed_until.is_none() && item.call.is_some()
        });
        self.open = Some(key);
        self.asked = None;
        self.request_open = false;
        self.activity_handoffs = false;
        self.activity_all = false;
        self.files_all = false;
        self.triggers_open = false;
        self.rules_open = false;
        self.memo_scroll
            .set_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)));
        match waiting {
            true => self.ask.focus(window, cx),
            false => self.focus.focus(window, cx),
        }
        self.read_outputs(cx);
        self.with_bench(cx, |bench, cx| bench.parts.redraw_stage(cx));
        cx.notify();
    }

    /// Reads the titles and makers of the open Work's artifacts that no list holds yet.
    fn read_outputs(&self, cx: &mut App) {
        let pages: Vec<String> = (self.open.as_deref())
            .and_then(|key| Some(self.board(cx).find(key)?.outputs.clone()))
            .unwrap_or_default()
            .into_iter()
            .map(|output| output.page)
            .collect();
        if pages.is_empty() {
            return;
        }
        let agent = self.agent.clone();
        self.with_bench(cx, |bench, cx| {
            if let Some(folder) = crate::calls::project_of(bench, &agent) {
                let target = bench.target();
                bench.want_pages(&folder, target, cx);
            }
            for page in pages {
                if bench.pages.page(&page).is_none() {
                    bench.read_page_standing(&agent, &page, cx);
                }
            }
        });
    }

    /// Shows only the hand-offs in Activity, and brings Activity into view.
    fn show_handoffs(&mut self, cx: &mut Context<Self>) {
        self.activity_handoffs = true;
        self.memo_scroll.scroll_to_top_of_item(self.activity_at);
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        self.with_bench(cx, |bench, cx| bench.parts.redraw_stage(cx));
        cx.notify();
    }

    /// Draws the list again from its top, for a new filter or search.
    fn narrowed(&mut self, cx: &mut Context<Self>) {
        self.to_top = true;
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // What is typed in the composer is words, never the ask's keys.
        if (self.focus.is_focused(window) || self.ask.has_keys(window, cx))
            && self.ask_key(event, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "escape" && self.open.is_some() {
            self.back(cx);
            cx.stop_propagation();
        }
    }

    /// Gives the ask on the open Work the key `event`: ⌘⏎ settles it with what is chosen and
    /// written, and a digit or an arrow moves its choice. Return alone never settles it.
    fn ask_key(&self, event: &KeyDownEvent, window: &mut Window, cx: &mut App) -> bool {
        let board = self.board(cx);
        let Some(item) = (self.open.as_deref()).and_then(|key| board.find(key)) else {
            return false;
        };
        let Some(ask) = self.shown_ask(item) else {
            return false;
        };
        let settles = crate::calls::goes(event, cx);
        let taken = self.bench.update(cx, |bench, cx| {
            if !settles {
                return bench.choice_key(ask, event, window, cx);
            }
            if let Some((owner, _)) = self.writes_to(bench, item, cx) {
                bench.settle_from(&owner, window, cx);
            }
            true
        });
        taken.unwrap_or_default()
    }

    fn with_bench(&self, cx: &mut App, act: impl FnOnce(&mut Workbench, &mut Context<Workbench>)) {
        let _ = self.bench.update(cx, act);
    }

    fn wake(&self, id: &str, cx: &mut App) {
        let id = id.to_owned();
        self.with_bench(cx, |bench, cx| {
            bench.snooze_call(&id, None, cx);
            bench.notify(crate::toast::info(t!("Back in Needs you")), cx);
        });
    }

    /// Has the core look at `item`'s outside wait now, the button saying so until it answers.
    fn check_now(&mut self, item: &WorkItem, cx: &mut Context<Self>) {
        if !self.checking.insert(item.key.clone()) {
            return;
        }
        cx.notify();
        let (key, this) = (item.key.clone(), cx.entity().downgrade());
        let agent = self.agent.clone();
        self.with_bench(cx, |bench, cx| {
            let Some(project) = crate::calls::project_of(bench, &agent) else {
                return;
            };
            let asked = (bench.target()).request_typed::<call::WorkCheckExternal>(
                WorkCheckExternalParams {
                    project,
                    work_id: key.clone(),
                },
            );
            cx.spawn(async move |bench, cx| {
                let answer = asked.await;
                let _ = this.update(cx, |page, cx| {
                    page.checking.remove(&key);
                    cx.notify();
                });
                let _ = bench.update(cx, |bench, cx| {
                    crate::task_list::reread(bench);
                    let note = match answer {
                        Ok(answer) if answer.checked => crate::toast::success(answer.message),
                        Ok(answer) => crate::toast::info(answer.message),
                        Err(error) => {
                            crate::toast::error(t!("Could not check: {error}", error = error))
                        }
                    };
                    bench.notify(note, cx);
                });
            })
            .detach();
        });
    }

    /// Brings a task dropped today back to where it was.
    fn undrop(&self, task: u64, cx: &mut App) {
        let agent = self.agent.clone();
        self.with_bench(cx, |bench, cx| {
            let Some(project) = crate::calls::project_of(bench, &agent) else {
                return;
            };
            let asked = (bench.target()).request_typed::<call::BoardUpdate>(BoardUpdateParams {
                project,
                id: task,
                title: None,
                details: None,
                acceptance: None,
                promise: None,
                asserts: None,
                status: None,
                lifecycle: None,
                result: None,
                depends_on: None,
                parent: None,
                undrop: true,
                opened: false,
            });
            bench.report(
                asked,
                t!("It was not brought back"),
                |bench, _, cx| {
                    crate::task_list::reread(bench);
                    bench.notify(crate::toast::success(t!("Brought back")), cx);
                },
                cx,
            );
        });
    }

    /// The one place `item` opens at, or none when there is nowhere to go. The chat this page
    /// already sits beside is nowhere new.
    fn source_of(&self, item: &WorkItem) -> Option<Source> {
        if let Some(call) = &item.call {
            return Some(Source::Ask(call.clone()));
        }
        let chat = (item.agent.clone())
            .filter(|agent| item.task.is_some() && *agent != self.agent)
            .map(Source::Chat);
        chat.or_else(|| {
            (item.external_url.clone())
                .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
                .map(Source::Link)
        })
    }

    fn open_source(&self, source: &Source, cx: &mut App) {
        crate::desk::open_from(true, &self.bench, cx, |cx| {
            self.with_bench(cx, |bench, cx| match source {
                Source::Ask(id) => bench.open_ask(id, cx),
                Source::Chat(agent) => bench.open_agent(agent, cx),
                Source::Link(url) => cx.open_url(url),
            })
        });
    }

    fn open_output(&self, page: &str, item: &WorkItem, cx: &mut App) {
        crate::desk::open_from(true, &self.bench, cx, |cx| {
            self.with_bench(cx, |bench, cx| {
                let desk = bench.opening_from_work();
                let desk = desk.or_else(|| item.agent.clone());
                let at = bench.target();
                bench.open_page(page, desk.as_deref(), at, cx);
            });
        });
    }

    /// The ask `item` shows: the one picked from those open on it, else the one it waits on.
    fn shown_ask<'a>(&'a self, item: &'a WorkItem) -> Option<&'a str> {
        let due = || {
            (item.call.as_deref())
                .filter(|_| item.state == WorkState::NeedsYou && item.snoozed_until.is_none())
        };
        (self.asked.as_deref())
            .filter(|id| item.asks.iter().any(|ask| ask == id))
            .or_else(due)
    }

    /// Shows the ask `id` of the open Work in place of the one it shows.
    fn show_ask(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.asked = Some(id.to_owned());
        self.memo_scroll
            .set_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)));
        self.ask.focus(window, cx);
        cx.notify();
    }

    /// The composer that writes about `item`, and what its empty draft says. Its words go to
    /// whoever asked, else to whoever holds or finished the Work, else to the chief. An open ask
    /// is settled from the same composer, whoever its words would go to.
    fn writes_to(&self, bench: &Workbench, item: &WorkItem, cx: &App) -> Option<(String, String)> {
        let asked = (self.shown_ask(item)).and_then(|id| Some((id, bench.call_at(id)?.1)));
        let asks = |call: &PersonCall, to: Option<&str>| {
            let chosen = !bench.calls.read(cx).chosen(call).is_empty();
            ask_hint(call, to, chosen)
        };
        if let Some((id, call)) = asked.filter(|(_, call)| reply::can_follow_up(call)) {
            let hint = asks(call, Some(&call.asker.name));
            return Some((reply::note_owner(id), hint));
        }
        let task = item.task.filter(|_| item.dropped.is_none());
        let to = task.and_then(|task| {
            let held = (item.agent.as_deref()).and_then(|agent| bench.agent_by_id(agent));
            let to = held.or_else(|| {
                let project = bench.agent_by_id(&self.agent)?.project;
                let project = bench.projects().iter().find(|it| it.id == project)?;
                bench.agent_by_id(crate::agents::chief_id(project)?)
            })?;
            Some((reply::work_owner(task, &to.id), to.name.unwrap_or_default()))
        });
        match (asked, to) {
            (Some((_, call)), Some((owner, name))) => Some((owner, asks(call, Some(&name)))),
            (Some((id, call)), None) => Some((reply::owner(id), asks(call, None))),
            (None, Some((owner, name))) => Some((owner, hint(item, &name))),
            (None, None) => None,
        }
    }
}

/// What the empty composer over an open ask says: what it does to the ask, and whom else it
/// reaches, `to`.
pub(crate) fn ask_hint(call: &PersonCall, to: Option<&str>, chosen: bool) -> String {
    let to = to.filter(|name| !name.is_empty());
    if chosen {
        return t!("Add a note (optional)…").to_owned();
    }
    if call.settles_on_a_pick() {
        return match to {
            Some(name) => t!("Add a note, or ask @{name} anything…", name = name),
            None => t!("Add a note (optional)…").to_owned(),
        };
    }
    let asker = match &call.from_person {
        Some(person) => person.name.clone(),
        None => format!("@{}", call.asker.name),
    };
    match to {
        Some(name) if call.from_person.is_none() && name == call.asker.name => {
            t!("Answer in your own words, or leave a note…").to_owned()
        }
        Some(name) => t!(
            "Answer {asker}, or ask @{name} anything…",
            asker = asker,
            name = name
        ),
        None => t!("Answer {asker}…", asker = asker),
    }
}

/// What an empty note about `item` says. It goes to `agent` alone, who passes on what is meant
/// for the teammates on it.
fn hint(item: &WorkItem, agent: &str) -> String {
    let people = match item.teammates().as_slice() {
        [] => return t!("Add a note or tell @{name} what to do next…", name = agent),
        [one] => one.clone(),
        [one, two] => format!("{one} & {two}"),
        [one, two, rest @ ..] => {
            t!(
                "{one}, {two} & {n} more",
                one = one,
                two = two,
                n = rest.len()
            )
        }
    };
    t!(
        "Tell @{name} what to do or pass on to {people}…",
        name = agent,
        people = people
    )
}

/// The teammates on the Work `is` picks out, for the agent a note about it goes to.
pub(crate) fn teammates_on(
    bench: &Workbench,
    agent: &str,
    is: impl Fn(&WorkItem) -> bool,
    cx: &App,
) -> Vec<String> {
    let board = board_of(bench, agent, cx);
    let item = board.everything().find(|item| is(item));
    item.map(WorkItem::teammates).unwrap_or_default()
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let board = self.board(cx);
        let open = (self.open.as_deref()).and_then(|key| board.find(key).cloned());
        match open {
            Some(item) => memo::memo(self, &item, window, cx),
            None => {
                self.open = None;
                list::list(self, board, cx)
            }
        }
    }
}

/// Turns the page from the Work open on it to its list.
pub(crate) fn show_list(page: &Entity<Page>, cx: &mut App) {
    page.update(cx, |page, cx| {
        page.open = None;
        cx.notify();
    });
}

/// Where the keys go in the Work page of `agent`'s desk.
pub(crate) fn focus_of(page: &Entity<Page>, cx: &App) -> FocusHandle {
    page.read(cx).focus.clone()
}

/// Tracks the pane's painted width and redraws when it crosses into another `Room`.
pub(super) fn width_probe(page: &Page, cx: &mut Context<Page>) -> gpui_kit::AnyElement {
    let width_cell = page.pane_width.clone();
    let this = cx.entity().downgrade();
    gpui_kit::canvas(
        move |bounds, window, cx| {
            let next: f32 = bounds.size.width.into();
            let prev = width_cell.get();
            if next > 1. && (next - prev).abs() > 1. {
                width_cell.set(next);
                if Room::of(prev) != Room::of(next) {
                    let this = this.clone();
                    cx.defer(move |cx| {
                        let _ = this.update(cx, |_, cx| cx.notify());
                    });
                    window.refresh();
                }
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// What holds the header and the page together, so Command-F and Escape work from either.
/// Without a context of its own the workbench would take the keys back at once.
pub(crate) fn frame(page: &Entity<Page>, cx: &App) -> gpui_kit::Div {
    use gpui_kit::InteractiveElement;
    let (finding, leaving) = (page.downgrade(), page.downgrade());
    div()
        .key_context(search::CONTEXT)
        .track_focus(&focus_of(page, cx))
        .on_action(move |_: &search::FindWork, window, cx| {
            let search = (finding.upgrade()).and_then(|page| search_of(&page, cx));
            match search {
                Some(search) => search.update(cx, |search, cx| search.find(window, cx)),
                None => cx.propagate(),
            }
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let _ = leaving.update(cx, |page, cx| page.on_key(event, window, cx));
        })
}

/// The header's search field, while the list it searches is on show.
pub(crate) fn search_of(page: &Entity<Page>, cx: &App) -> Option<Entity<search::Search>> {
    let page = page.read(cx);
    page.open.is_none().then(|| page.search.clone())
}

/// The desk band's left side: the page's name and what needs the person, or the way back.
pub(crate) fn band(
    page: &Entity<Page>,
    bench: &Workbench,
    cx: &mut Context<Workbench>,
) -> gpui_kit::AnyElement {
    use gpui_kit::{FontWeight, ParentElement};
    let t = crate::theme::Tokens::get(cx);
    let (open, agent) = {
        let page = page.read(cx);
        (page.open.is_some(), page.agent.clone())
    };
    if open {
        let page = page.downgrade();
        return list::button("work-back", t!("Work"), crate::ui::Variant::Ghost)
            .icon(crate::icons::Icon::ArrowLeft)
            .tooltip(t!("Back to Work (Esc)"))
            .on_click(move |_, _, cx| {
                let _ = page.update(cx, |page, cx| page.back(cx));
            })
            .into_any_element();
    }
    let waiting = board_of(bench, &agent, cx).needs_you.len();
    div()
        .min_w_0()
        .px(crate::theme::SPACE_1H)
        .flex()
        .items_center()
        .gap(crate::theme::SPACE_2)
        .text_size(crate::theme::ui_text(crate::theme::TEXT_SM))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(t!("Work")),
        )
        .when(waiting > 0, |it| {
            it.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(t.warn)
                    .font_features(crate::theme::tabular())
                    .child(match waiting {
                        1 => t!("1 needs you").to_owned(),
                        _ => t!("{count} need you", count = waiting),
                    }),
            )
        })
        .into_any_element()
}

/// The open memo's overflow menu at the band's right edge: running, pausing, and switching the
/// Work finite or standing. Only a task's Work carries one.
pub(crate) fn more(
    page: &Entity<Page>,
    bench: &Workbench,
    cx: &mut Context<Workbench>,
) -> Option<gpui_kit::AnyElement> {
    use crate::icons::Icon;
    use gpui_kit::{IntoElement, ParentElement, SharedString};
    let (work_id, lifecycle, state) = {
        let page = page.read(cx);
        let key = page.open.clone()?;
        let board = board_of(bench, &page.agent, cx);
        let item = board.find(&key)?;
        (item.task?, item.lifecycle, item.state)
    };
    let standing = lifecycle == Lifecycle::Standing;
    let trigger = crate::ui::IconButton::new("work-more-button", Icon::More, t!("More")).compact();
    let page = page.downgrade();
    let menu = crate::ui::menu_button(
        SharedString::from("work-more-menu"),
        gpui_kit::Anchor::TopRight,
        trigger,
        move |mut popup, _, cx| {
            type Act = fn(&mut Page, u64, &mut Context<Page>);
            let mut rows: Vec<(&'static str, Icon, Act)> = Vec::new();
            if standing && state != WorkState::Paused {
                rows.push((t!("Run now"), Icon::Run, |page, id, cx| {
                    page.run_now(id, cx)
                }));
                rows.push((t!("Pause watching"), Icon::Pause, |page, id, cx| {
                    page.set_paused(id, true, cx)
                }));
            }
            if standing && state == WorkState::Paused {
                rows.push((t!("Resume watching"), Icon::Resume, |page, id, cx| {
                    page.set_paused(id, false, cx)
                }));
            }
            rows.push(match standing {
                false => (t!("Make standing"), Icon::Refresh, |page, id, cx| {
                    page.set_lifecycle(id, Lifecycle::Standing, cx)
                }),
                true => (t!("Make finite"), Icon::CheckCircle, |page, id, cx| {
                    page.set_lifecycle(id, Lifecycle::Finite, cx)
                }),
            });
            for (words, icon, act) in rows {
                let page = page.clone();
                popup = popup.item(crate::ui::MenuRow::new(words).icon(icon).item(cx).on_click(
                    move |_, _, cx| {
                        let _ = page.update(cx, |page, cx| act(page, work_id, cx));
                    },
                ));
            }
            popup
        },
    );
    Some(
        div()
            .pr(crate::theme::SPACE_2)
            .child(menu)
            .into_any_element(),
    )
}

/// The Work of `agent`'s project, read straight off the bench so its own render can ask too.
pub(crate) fn board_of(bench: &Workbench, agent: &str, cx: &App) -> WorkBoard {
    crate::calls::project_of(bench, agent)
        .map(|folder| model::project(sources(bench, &folder, cx)))
        .unwrap_or_default()
}

/// Whether `call`'s Work is that one ask alone, so answering it takes the Work off the board.
pub(crate) fn ends_with(bench: &Workbench, call: &PersonCall, cx: &App) -> bool {
    let board = model::project(sources(bench, &call.project, cx));
    let ends = (board.everything())
        .any(|item| item.task.is_none() && item.asks.as_slice() == std::slice::from_ref(&call.id));
    ends
}

/// How many Works of the project at `folder` need the person.
pub(crate) fn waiting(bench: &Workbench, folder: &str, cx: &App) -> usize {
    model::waiting(&sources(bench, folder, cx))
}

fn sources<'a>(bench: &'a Workbench, folder: &str, cx: &App) -> Sources<'a> {
    let cards = bench.calls.read(cx);
    let calls = (bench.view_at(&bench.place()))
        .map(|view| {
            (view.calls.iter())
                .filter(|call| {
                    call.project == folder && !cards.is_answered_optimistically(&call.id)
                })
                .collect()
        })
        .unwrap_or_default();
    Sources {
        tasks: crate::task_list::of_project(bench, folder),
        calls,
        pages: &bench.pages,
        today: start_of_today(),
    }
}

fn start_of_today() -> u64 {
    let midnight = Local::now().date_naive().and_hms_opt(0, 0, 0);
    (midnight.and_then(|naive| Local.from_local_datetime(&naive).earliest()))
        .map_or(0, |at| at.timestamp_millis().max(0) as u64)
}
