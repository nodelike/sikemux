//! The desk's Work page: what needs the person on top as cards they can settle in place, a
//! one-line radar of everything else, and a tab-free memo for any one Work.

mod list;
mod memo;
pub(crate) mod model;
mod parts;

use std::collections::HashSet;

use chrono::{Local, TimeZone};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, App, AppContext, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, Render,
    ScrollHandle, Styled, Subscription, WeakEntity, Window,
};
use sikemux_calls::board::BoardUpdateParams;
use sikemux_calls::call;
use sikemux_calls::work::WorkCheckExternalParams;
use sikemux_view::calls::AnswerCallParams;

use crate::calls::reply;
use crate::workbench::Workbench;
use model::{Sources, WorkBoard, WorkItem, WorkState};

/// Cards drawn in full under Needs You; the rest wait as rows below them.
const CARDS: usize = 3;
/// Rows a radar bucket shows before Show more.
const ROWS: usize = 8;

pub struct Page {
    bench: WeakEntity<Workbench>,
    agent: String,
    /// The Work whose memo is open.
    open: Option<String>,
    /// The radar bucket the person unfolded or folded, once they have.
    bucket: Option<Option<WorkState>>,
    /// Buckets showing every row.
    unfolded: HashSet<WorkState>,
    proof_open: HashSet<String>,
    /// Work whose outside wait is being checked right now.
    checking: HashSet<String>,
    snoozed_open: bool,
    dropped_open: bool,
    history_open: bool,
    list_scroll: ScrollHandle,
    memo_scroll: ScrollHandle,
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
        cx.new(|cx| Self {
            bench,
            agent,
            open: None,
            bucket: None,
            unfolded: HashSet::new(),
            proof_open: HashSet::new(),
            checking: HashSet::new(),
            snoozed_open: false,
            dropped_open: false,
            history_open: false,
            list_scroll: ScrollHandle::new(),
            memo_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _cards: cx.observe(&cards, |_, _, cx| cx.notify()),
        })
    }

    fn board(&self, cx: &App) -> WorkBoard {
        (self.bench.upgrade()).map_or_else(WorkBoard::default, |bench| {
            board_of(bench.read(cx), &self.agent, cx)
        })
    }

    /// The bucket unfolded under the radar: the person's pick, else Blocked while anything is.
    fn open_bucket(&self, board: &WorkBoard) -> Option<WorkState> {
        let blocked = WorkState::BlockedExternal;
        match self.bucket {
            Some(picked) => picked,
            None => (board.count(blocked) > 0).then_some(blocked),
        }
    }

    fn show(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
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

    fn pick_bucket(&mut self, state: WorkState, open: Option<WorkState>, cx: &mut Context<Self>) {
        self.bucket = Some((open != Some(state)).then_some(state));
        cx.notify();
    }

    fn toggle_proof(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.proof_open.remove(key) {
            self.proof_open.insert(key.to_owned());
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
        let Some(id) = &item.call else {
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

    /// Opens where a Work is done: a call on the Calls page, a task on its sheet or its chat.
    fn open_source(&self, item: &WorkItem, cx: &mut App) {
        let (agent, call, task) = (self.agent.clone(), item.call.clone(), item.task);
        self.with_bench(cx, |bench, cx| {
            if let Some(id) = call {
                return bench.open_in_asks(&id, &agent, cx);
            }
            let Some(id) = task else {
                return;
            };
            let row = (crate::task_list::of_desk(bench, &agent)).and_then(|list| {
                (list.rows.iter())
                    .chain(list.teammates.iter().map(|task| &task.row))
                    .find(|row| row.of == sikemux_view::task_list::TaskOf::Task { id })
                    .cloned()
            });
            if let Some(row) = row {
                crate::task_list::open(bench, &agent, &row, cx);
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
        if let Some(id) = &item.call {
            return Some(reply::owner(id));
        }
        let task = item.task?;
        (item.agent.as_deref())
            .filter(|_| item.state != WorkState::WithOthers && item.dropped.is_none())
            .map(|agent| reply::work_owner(task, agent))
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let board = self.board(cx);
        let open = (self.open.as_deref()).and_then(|key| board.find(key).cloned());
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
        .px(crate::theme::SPACE_1H)
        .flex()
        .items_center()
        .gap(crate::theme::SPACE_2)
        .text_size(crate::theme::ui_text(crate::theme::TEXT_SM))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(t!("Work")),
        )
        .when(waiting > 0, |it| {
            it.child(
                div()
                    .text_color(t.accent)
                    .font_features(crate::theme::tabular())
                    .child(t!("{count} need you", count = waiting)),
            )
        })
        .into_any_element()
}

/// The Work of `agent`'s project, read straight off the bench so its own render can ask too.
pub(crate) fn board_of(bench: &Workbench, agent: &str, cx: &App) -> WorkBoard {
    let Some(folder) = crate::calls::project_of(bench, agent) else {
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
        tasks: crate::task_list::of_desk(bench, agent),
        calls,
        today: start_of_today(),
    })
}

fn start_of_today() -> u64 {
    let midnight = Local::now().date_naive().and_hms_opt(0, 0, 0);
    (midnight.and_then(|naive| Local.from_local_datetime(&naive).earliest()))
        .map_or(0, |at| at.timestamp_millis().max(0) as u64)
}
