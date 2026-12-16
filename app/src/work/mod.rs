//! The desk's Work page: what needs the person on top as cards they can settle in place, a
//! one-line radar of everything else, and a tab-free memo for any one Work.

mod list;
mod memo;
pub(crate) mod model;
mod parts;

use std::collections::HashSet;

use chrono::{Local, TimeZone};
use gpui_kit::{
    div, App, AppContext, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, Render,
    ScrollHandle, Styled, Subscription, WeakEntity, Window,
};
use sikemux_view::calls::AnswerCallParams;

use crate::calls::reply;
use crate::workbench::Workbench;
use model::{Sources, WorkBoard, WorkItem, WorkKey, WorkState};

/// Cards drawn in full under Needs You; the rest wait as rows below them.
const CARDS: usize = 3;
/// Rows a radar bucket shows before Show more.
const ROWS: usize = 8;

pub struct Page {
    bench: WeakEntity<Workbench>,
    agent: String,
    /// The Work whose memo is open.
    open: Option<WorkKey>,
    /// The radar bucket unfolded under the strip.
    bucket: Option<WorkState>,
    /// Buckets showing every row.
    unfolded: HashSet<WorkState>,
    proof_open: HashSet<WorkKey>,
    snoozed_open: bool,
    history_open: bool,
    list_scroll: ScrollHandle,
    memo_scroll: ScrollHandle,
    focus: FocusHandle,
    _cards: Subscription,
}

impl Page {
    pub(crate) fn new(agent: &str, cx: &mut Context<Workbench>) -> Entity<Self> {
        let bench = cx.entity().downgrade();
        let cards = cx.entity().read(cx).calls.clone();
        let agent = agent.to_owned();
        cx.new(|cx| Self {
            bench,
            agent,
            open: None,
            bucket: None,
            unfolded: HashSet::new(),
            proof_open: HashSet::new(),
            snoozed_open: false,
            history_open: false,
            list_scroll: ScrollHandle::new(),
            memo_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _cards: cx.observe(&cards, |_, _, cx| cx.notify()),
        })
    }

    fn board(&self, cx: &App) -> WorkBoard {
        let Some(bench) = self.bench.upgrade() else {
            return WorkBoard::default();
        };
        let bench = bench.read(cx);
        let Some(folder) = crate::calls::project_of(bench, &self.agent) else {
            return WorkBoard::default();
        };
        let cards = bench.calls.read(cx);
        let calls = (bench.view_at(&bench.place()))
            .map(|view| {
                (view.calls.iter())
                    .filter(|call| call.project == folder && !cards.is_pending(&call.id))
                    .collect()
            })
            .unwrap_or_default();
        model::project(Sources {
            tasks: crate::task_list::of_desk(bench, &self.agent),
            calls,
            batons: bench.batons_in_front(),
            today: start_of_today(),
            fact: &crate::task_list::fact_words,
        })
    }

    fn show(&mut self, key: WorkKey, window: &mut Window, cx: &mut Context<Self>) {
        self.open = Some(key);
        self.history_open = false;
        self.memo_scroll
            .set_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)));
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        cx.notify();
    }

    fn pick_bucket(&mut self, state: WorkState, cx: &mut Context<Self>) {
        self.bucket = (self.bucket != Some(state)).then_some(state);
        cx.notify();
    }

    fn toggle_proof(&mut self, key: &WorkKey, cx: &mut Context<Self>) {
        if !self.proof_open.remove(key) {
            self.proof_open.insert(key.clone());
        }
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && self.open.is_some() {
            self.back(cx);
            cx.stop_propagation();
        }
    }

    fn with_bench(&self, cx: &mut App, act: impl FnOnce(&mut Workbench, &mut Context<Workbench>)) {
        let _ = self.bench.update(cx, act);
    }

    /// Settles call `id` with `option`, the way its own card would.
    fn choose(&self, item: &WorkItem, option: &str, window: &mut Window, cx: &mut App) {
        let WorkKey::Call(id) = &item.key else {
            return;
        };
        let Some(choice) = item.choices.iter().find(|choice| choice.id == option) else {
            return;
        };
        let (id, option, label) = (id.clone(), option.to_owned(), choice.label.clone());
        let _ = self.bench.update(cx, |bench, cx| {
            let work = (bench.call_at(&id)).is_some_and(|(_, call)| call.work.is_some());
            if work {
                return bench.take_work_call(&id, Some(&option), window, cx);
            }
            let params = AnswerCallParams {
                id,
                option: Some(option),
                ..AnswerCallParams::default()
            };
            bench.commit_call_undoable(params, t!("Chose {label}", label = label), cx);
        });
    }

    fn snooze(&self, id: &str, cx: &mut App) {
        let until = crate::calls::next_deck_until(&self.bench, cx);
        let toast = t!(
            "Moved to the {time} deck",
            time = crate::ui::time::clock(until)
        );
        let id = id.to_owned();
        self.with_bench(cx, |bench, cx| {
            bench.snooze_call_deck(&id, until, toast, cx)
        });
    }

    fn wake(&self, id: &str, cx: &mut App) {
        let id = id.to_owned();
        self.with_bench(cx, |bench, cx| {
            bench.snooze_call(&id, None, cx);
            bench.notify(crate::toast::info(t!("Back in Needs you")), cx);
        });
    }

    /// Asks the core for the project's tasks again, so outside checks are read afresh.
    fn check_now(&self, cx: &mut App) {
        self.with_bench(cx, |bench, cx| {
            crate::task_list::reread(bench);
            bench.notify(crate::toast::info(t!("Checking again")), cx);
        });
    }

    /// Opens where a Work is done: a call on the Calls page, a task on its sheet or its chat.
    fn open_source(&self, key: &WorkKey, cx: &mut App) {
        let (agent, key) = (self.agent.clone(), key.clone());
        self.with_bench(cx, |bench, cx| match key {
            WorkKey::Call(id) => bench.open_in_asks(&id, &agent, cx),
            WorkKey::Task(id) => {
                let row = (crate::task_list::of_desk(bench, &agent)).and_then(|list| {
                    (list.rows.iter())
                        .chain(list.teammates.iter().map(|task| &task.row))
                        .find(|row| row.of == sikemux_view::task_list::TaskOf::Task { id })
                        .cloned()
                });
                if let Some(row) = row {
                    crate::task_list::open(bench, &agent, &row, cx);
                }
            }
        });
    }

    fn open_output(&self, page: &str, item: &WorkItem, cx: &mut App) {
        let (page, agent) = (page.to_owned(), item.agent.clone());
        self.with_bench(cx, |bench, cx| {
            let at = bench.target();
            bench.open_page(&page, agent.as_deref(), at, cx);
        });
    }

    /// The composer that steers `item`, named for what it writes about.
    fn steer_owner(&self, item: &WorkItem) -> Option<String> {
        match &item.key {
            WorkKey::Call(id) => Some(reply::owner(id)),
            WorkKey::Task(id) => (item.agent.as_deref())
                .filter(|_| item.state != WorkState::WithOthers)
                .map(|agent| reply::work_owner(*id, agent)),
        }
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let board = self.board(cx);
        let open = (self.open.as_ref()).and_then(|key| board.find(key).cloned());
        match open {
            Some(item) => memo::memo(self, &item, window, cx),
            None => {
                self.open = None;
                list::list(self, &board, cx)
            }
        }
    }
}

/// The memo's scroll, keys and composer share one root so Escape reaches it from anywhere.
fn root(page: &Page, cx: &mut Context<Page>) -> gpui_kit::Div {
    use gpui_kit::InteractiveElement;
    let this = cx.entity().downgrade();
    div()
        .size_full()
        .flex()
        .flex_col()
        .track_focus(&page.focus)
        .on_key_down(move |event: &KeyDownEvent, _, cx| {
            let _ = this.update(cx, |page, cx| page.on_key(event, cx));
        })
}

fn start_of_today() -> u64 {
    let midnight = Local::now().date_naive().and_hms_opt(0, 0, 0);
    (midnight.and_then(|naive| Local.from_local_datetime(&naive).earliest()))
        .map_or(0, |at| at.timestamp_millis().max(0) as u64)
}
