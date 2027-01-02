//! ⌃Tab: holding ⌃ and pressing Tab steps through the chats and other tabs last in front, across
//! projects and hosts; letting go of ⌃ opens the one reached. A chat's title lists the same chats,
//! and leaving a chat brings the next of them forward.

use gpui_kit::base::{Button as BaseButton, Popover};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, Div, ElementId, FontWeight, InteractiveElement,
    IntoElement, Keystroke, Modifiers, ParentElement, SharedString, Stateful, Styled, WeakEntity,
    Window,
};
use sikemux_calls::call;
use sikemux_calls::layout::{MovePane, SeparatePane, Side};
use sikemux_view::layout::{Pane, PaneKind, SplitDir};
use sikemux_view::turn::{TurnPhase, TurnState};

use crate::agents::rows::AgentRow;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::pickers::switch_list::{
    self, Following, StateWords, SwitchList, SwitchMark, SwitchRow, SwitchState,
};
use crate::pickers::switcher::Held;
use crate::rail::chief_of;
use crate::store::WindowScope;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_3, TEXT_SM};
use crate::toast;
use crate::ui::{self, Clicks};
use crate::visits::Visit;
use crate::workbench::{Strip, Workbench};

/// The most tabs ⌃Tab goes through, and the most chats a title lists.
const SWITCHED: usize = 8;
const LISTED: usize = 7;

pub struct RecentSwitcher {
    visits: Vec<Visit>,
    at: usize,
    held: Held,
    following: Following,
}

/// How a recent tab reads in a list.
struct Recent {
    agent: Option<AgentRow>,
    /// What marks a tab that is no chat.
    mark: (Icon, gpui_kit::Hsla),
    title: SharedString,
    project: SharedString,
}

impl Recent {
    fn of(bench: &Workbench, visit: &Visit, cx: &App) -> Option<Self> {
        let tab = bench.tab_at(visit)?;
        let project = match &visit.strip {
            Strip::Project(id) => bench.project_on(&visit.place, id),
            Strip::Terminals => None,
        };
        let chat = bench.chat_in(tab);
        let agent = chat.and_then(|id| bench.agent_at(&visit.place, &project?.id, id));
        let (kind, target) = match chat {
            Some(id) => (PaneKind::Agent, id),
            None => crate::tabs::first_view(&tab.pane)?,
        };
        Some(Self {
            mark: crate::tabs::view_mark(bench, kind, target, Tokens::get(cx)),
            title: match &agent {
                Some(agent) => agent.title.clone().into(),
                None => crate::tabs::label(bench, tab),
            },
            project: project.map_or_else(
                || t!("Terminals").into(),
                |project| project.name.clone().into(),
            ),
            agent,
        })
    }

    /// The mark of how its turn stands, else of the sound its desk plays.
    fn state(&self, bench: &Workbench, cx: &App) -> Option<AnyElement> {
        let agent = self.agent.as_ref()?;
        ui::turn_mark(&format!("recent:{}", agent.id), self.unseen()).or_else(|| {
            bench.desks.read(cx).audible_tab(&agent.id)?;
            let speaker = ui::icon(Icon::Volume, 14.).text_color(Tokens::get(cx).text_tertiary);
            Some(ui::mark_box(16., speaker).into_any_element())
        })
    }

    fn unseen(&self) -> Option<&TurnState> {
        let turn = self.agent.as_ref()?.turn.as_ref();
        turn.filter(|turn| !turn.seen)
    }

    /// Its row under ⌃Tab. A chat with no title yet goes by its project.
    fn switched(self, place: usize, visit: &Visit, bench: &Workbench, cx: &App) -> SwitchRow {
        let project = match &visit.strip {
            Strip::Project(id) => bench.project_on(&visit.place, id),
            Strip::Terminals => None,
        };
        let project = project.map_or_else(
            || self.project.clone(),
            |project| chief_of(bench, &visit.place, project).0,
        );
        let state = self.state(bench, cx).map(|mark| SwitchState {
            words: self.unseen().and_then(|turn| match turn.state {
                TurnPhase::NeedsYou => Some(StateWords::NeedsYou),
                TurnPhase::Done => Some(StateWords::New),
                _ => None,
            }),
            mark,
        });
        let (name, detail) = match &self.agent {
            Some(agent) if !agent.titled => (project, self.title),
            Some(agent) => {
                let detail = match agent.handle() {
                    Some(name) => format!("@{name} · {project}").into(),
                    None => project,
                };
                (self.title, detail)
            }
            None => (self.title, project),
        };
        let mark = match &self.agent {
            // The chief's S keeps a margin inside its own box.
            Some(agent) if agent.chief => SwitchMark::Drawn(ui::chief_mark(24.).into_any_element()),
            Some(agent) => SwitchMark::Drawn(agent.mark(SwitchMark::SIZE, cx)),
            None => SwitchMark::Glyph(self.mark.0, Some(self.mark.1)),
        };
        SwitchRow {
            place,
            mark,
            name,
            detail: Some(detail),
            state,
        }
    }

    fn row(&self, id: impl Into<ElementId>, bench: &Workbench, cx: &App) -> Stateful<Div> {
        let t = Tokens::get(cx);
        let hover = t.surface_hover;
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .h(px(32.))
            .pl(px(9.))
            .pr(px(12.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(ui::mark_box(
                18.,
                match &self.agent {
                    Some(agent) => agent.mark(16., cx),
                    None => ui::icon(self.mark.0, 15.)
                        .text_color(self.mark.1)
                        .into_any_element(),
                },
            ))
            .child(
                ui::text(self.title.clone(), TEXT_SM, FontWeight::NORMAL)
                    .truncate()
                    .min_w_0()
                    .text_color(t.text_primary),
            )
            .children(
                (self.agent.as_ref().filter(|agent| agent.titled))
                    .and_then(AgentRow::handle)
                    .map(|name| {
                        ui::text(format!("@{name}"), 12.5, FontWeight::NORMAL)
                            .flex_none()
                            .text_color(t.text_tertiary)
                    }),
            )
            .child(div().flex_1())
            .child(
                ui::text(self.project.clone(), 12.5, FontWeight::NORMAL)
                    .flex_none()
                    .max_w(px(140.))
                    .truncate()
                    .text_color(t.text_tertiary),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .w(px(16.))
                    .children(self.state(bench, cx)),
            )
    }
}

impl Workbench {
    /// Steps `by` through the recent tabs: in a list while a modifier is held, else at once.
    pub(crate) fn step_recent(&mut self, by: isize, window: &Window, cx: &mut Context<Self>) {
        if let Some(recents) = self.overlays.recents.as_mut() {
            let count = recents.visits.len();
            recents.at = ui::list_picker::stepped(recents.at, by, count);
            return self.parts.redraw(&self.parts.finder, cx);
        }
        let mut visits = self.recent_visits();
        visits.truncate(SWITCHED);
        if visits.len() < 2 {
            return;
        }
        let at = ui::list_picker::stepped(0, by, visits.len());
        match Held::of(&window.modifiers()) {
            Some(held) => {
                self.overlays.switcher = None;
                self.overlays.recents = Some(RecentSwitcher {
                    visits,
                    at,
                    held,
                    following: Following::default(),
                });
                self.parts.redraw(&self.parts.finder, cx);
                cx.notify();
            }
            None => {
                if let Some(visit) = visits.get(at) {
                    self.bring_forward(visit, cx);
                }
            }
        }
    }

    pub(crate) fn recents_let_go(&mut self, held: &Modifiers, cx: &mut Context<Self>) {
        let let_go =
            (self.overlays.recents.as_ref()).is_some_and(|recents| !recents.held.held(held));
        if let_go {
            self.end_recents(true, cx);
        }
    }

    pub(crate) fn recents_key(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        let Some(recents) = self.overlays.recents.as_mut() else {
            return;
        };
        let by = match key.key.as_str() {
            "escape" => return self.end_recents_on_key(false, cx),
            "enter" => return self.end_recents_on_key(true, cx),
            "up" => -1,
            "down" => 1,
            _ => return,
        };
        recents.at = ui::list_picker::stepped(recents.at, by, recents.visits.len());
        self.parts.redraw(&self.parts.finder, cx);
        cx.stop_propagation();
    }

    fn end_recents_on_key(&mut self, open: bool, cx: &mut Context<Self>) {
        self.end_recents(open, cx);
        cx.stop_propagation();
    }

    fn end_recents(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(recents) = self.overlays.recents.take() else {
            return;
        };
        if let Some(visit) = recents.visits.get(recents.at).filter(|_| open) {
            self.bring_forward(visit, cx);
        }
        self.parts.redraw(&self.parts.finder, cx);
        cx.notify();
    }

    /// Closes `agent` when it is idle and not a chief; otherwise leaves it so it keeps working.
    /// In a split with another view beside it, only leaves its pane.
    pub(crate) fn close_or_leave_agent(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tab() else {
            return;
        };
        let views = || crate::panes::views(&tab.pane).filter(|view| view.kind != PaneKind::Desk);
        let Some(pane) = views()
            .find(|view| view.target == agent)
            .map(|v| v.id.to_owned())
        else {
            return;
        };
        if views().count() > 1 {
            self.leave_split(&pane, agent, cx);
        } else if !self.close_idle_agent(agent, cx) {
            self.leave_chat(agent, cx);
        }
    }

    /// Leaves `agent`, which the tab in front shows: only its pane when others sit beside it.
    pub(crate) fn leave_agent(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tab() else {
            return;
        };
        let views = || crate::panes::views(&tab.pane).filter(|view| view.kind != PaneKind::Desk);
        let pane = views().find(|view| view.target == agent);
        match pane.map(|view| view.id.to_owned()) {
            Some(pane) if views().count() > 1 => self.leave_split(&pane, agent, cx),
            Some(_) => self.leave_chat(agent, cx),
            None => {}
        }
    }

    fn admits_visit(&self, visit: &Visit) -> bool {
        if self.scope != WindowScope::All && visit.place != Place::This {
            return false;
        }
        self.view_at(&visit.place)
            .is_some_and(|view| crate::fronts::admits(&self.scope, &visit.strip, view))
    }

    /// Goes from the chat in front to the last one before it, and lets its agent keep working.
    fn leave_chat(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(left) = self.current_visit() else {
            return;
        };
        let mut candidates: Vec<Visit> = (self.recent_visits().into_iter())
            .filter(|visit| *visit != left && self.admits_visit(visit))
            .collect();
        for tab in self.tabs(&left.strip).iter().rev() {
            if tab.id == left.tab || self.closing(&tab.id) {
                continue;
            }
            let visit = Visit {
                tab: tab.id.clone(),
                ..left.clone()
            };
            if self.admits_visit(&visit) && !candidates.contains(&visit) {
                candidates.push(visit);
            }
        }
        let next = (candidates.iter())
            .find(|visit| self.held_elsewhere(visit, cx).is_none())
            .or_else(|| candidates.first())
            .cloned();
        let Some(next) = next else {
            let words = t!("Nothing else is open to go to.");
            return self.notify(toast::info(words), cx);
        };
        self.visit_last(&left);
        self.bring_forward(&next, cx);
        let bench = cx.weak_entity();
        self.say_left(agent, cx, move |cx| {
            let _ = bench.update(cx, |bench, cx| bench.bring_forward(&left, cx));
        });
    }

    /// Takes the chat `pane` out of the split in front, which stays, and back on Undo.
    fn leave_split(&mut self, pane: &str, agent: &str, cx: &mut Context<Self>) {
        let agent = agent.to_owned();
        self.take_out(pane, cx, move |bench, undo, cx| {
            bench.say_left(&agent, cx, undo);
        });
    }

    /// Gives `pane` of the tab in front a tab of its own behind it. `then` gets what puts it back.
    pub(crate) fn take_out(
        &mut self,
        pane: &str,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Box<dyn Fn(&mut App)>, &mut Context<Self>) + 'static,
    ) {
        let (Some(strip), Some(tab)) = (self.strip(), self.tab()) else {
            return;
        };
        let Some((beside, side)) = place_beside(&tab.pane, pane) else {
            return;
        };
        let (tab, pane, target) = (tab.id.clone(), pane.to_owned(), self.target());
        let taken = target.request_typed::<call::SeparatePane>(SeparatePane {
            at: strip.at(),
            tab: tab.clone(),
            pane: pane.clone(),
            keep_front: true,
        });
        cx.spawn(async move |bench, cx| {
            let taken = taken.await;
            let _ = bench.update(cx, |bench, cx| match taken {
                Ok(from) => {
                    let undo = move |_: &mut App| {
                        target.call_typed::<call::MovePane>(MovePane {
                            at: strip.at(),
                            tab: from.clone(),
                            pane: pane.clone(),
                            to_tab: tab.clone(),
                            to_pane: beside.clone(),
                            side: Some(side),
                        });
                    };
                    then(bench, Box::new(undo), cx);
                }
                Err(why) => bench.notify(toast::error(why.to_string()), cx),
            });
        })
        .detach();
    }

    fn say_left(&mut self, agent: &str, cx: &mut Context<Self>, undo: impl Fn(&mut App) + 'static) {
        let Some(row) = self.agent_by_id(agent) else {
            return;
        };
        let text = match row.busy {
            true => t!(
                "Left {title}. {name} keeps working.",
                title = row.title,
                name = called(&row)
            ),
            false => t!("Left {title}.", title = row.title),
        };
        self.notify(toast::undoable(text, move |_, cx| undo(cx)), cx);
    }
}

/// `@name`, or the title of a chat whose agent has no name.
pub(crate) fn called(row: &AgentRow) -> String {
    row.handle()
        .map_or_else(|| row.title.clone(), |name| format!("@{name}"))
}

/// The view next to `pane` in its split, and the side of that view `pane` is on.
fn place_beside(tree: &Pane, pane: &str) -> Option<(String, Side)> {
    let Pane::Split { dir, panes, .. } = tree else {
        return None;
    };
    let at = (panes.iter()).position(|child| matches!(child, Pane::View { id, .. } if id == pane));
    let Some(at) = at else {
        return panes.iter().find_map(|child| place_beside(child, pane));
    };
    let stays = |child: &&Pane| crate::panes::views(child).any(|view| view.kind != PaneKind::Desk);
    let after = panes.iter().skip(at + 1).find(stays);
    let before = || panes.iter().take(at).rev().find(stays);
    let (sibling, first) = match after {
        Some(after) => (after, true),
        None => (before()?, false),
    };
    let side = match (dir, first) {
        (SplitDir::Row, true) => Side::Left,
        (SplitDir::Row, false) => Side::Right,
        (SplitDir::Column, true) => Side::Top,
        (SplitDir::Column, false) => Side::Bottom,
        (SplitDir::Stack, _) => Side::Stack,
    };
    let view = crate::panes::views(sibling).find(|view| view.kind != PaneKind::Desk)?;
    Some((view.id.to_owned(), side))
}

pub fn overlay(
    bench: &Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let recents = bench.overlays.recents.as_ref()?;
    let rows = (recents.visits.iter().enumerate())
        .filter_map(|(place, visit)| {
            Some(Recent::of(bench, visit, cx)?.switched(place, visit, bench, cx))
        })
        .collect();
    let list = SwitchList {
        id: "recent-tabs",
        title: t!("Recent tabs").into(),
        key: "Tab".into(),
        held: recents.held,
        at: recents.at,
        following: &recents.following,
        rows,
    };
    let pick = |bench: &mut Workbench, place, cx: &mut Context<Workbench>| {
        if let Some(recents) = bench.overlays.recents.as_mut() {
            recents.at = place;
        }
        bench.end_recents(true, cx);
    };
    Some(switch_list::overlay(list, pick, window, cx))
}

/// A chat's title, which lists the chats before it when clicked.
pub(crate) fn title(view: &str, agent: &AgentRow, cx: &mut Context<Workbench>) -> AnyElement {
    let words = agent.title.clone();
    opening_recents(view, agent, cx, move |cx| {
        ui::text(words.clone(), 13.5, FontWeight::SEMIBOLD)
            .min_w_0()
            .truncate()
            .text_color(Tokens::get(cx).text_primary)
    })
}

/// The chief's title: its role, @Chief, then the mark and name of what it is the chief of.
/// Short of room the role goes whole before the name is cut.
pub(crate) fn chief_title(
    view: &str,
    (name, mark): (SharedString, crate::rail::PlaceMark),
    agent: &AgentRow,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let handle = agent.title.clone();
    opening_recents(view, agent, cx, move |cx| {
        let t = Tokens::get(cx);
        let quiet = |words: SharedString| {
            ui::text(words, 12.5, FontWeight::NORMAL).text_color(t.text_tertiary)
        };
        // The role wraps out of sight under the line that is left.
        div()
            .flex()
            .flex_wrap_reverse()
            .content_end()
            .min_w_0()
            .h(px(18.))
            .overflow_hidden()
            .line_height(px(18.))
            .child(
                ui::text(
                    crate::agents::rows::chief_role(),
                    13.5,
                    FontWeight::SEMIBOLD,
                )
                .flex_none()
                .mr(SPACE_2)
                .text_color(t.text_primary),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .h(px(18.))
                    .child(quiet(handle.clone().into()).flex_none())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .ml(SPACE_3)
                            .gap(SPACE_1H)
                            .child(div().flex_none().child(mark.draw(15., cx)))
                            .child(quiet(name.clone()).min_w_0().truncate()),
                    ),
            )
    })
}

/// `words` as a header's title, which lists the recent chats when clicked.
fn opening_recents(
    view: &str,
    agent: &AgentRow,
    cx: &mut Context<Workbench>,
    words: impl Fn(&App) -> Div + 'static,
) -> AnyElement {
    let weak = cx.weak_entity();
    let id = SharedString::from(format!("recent-chats:{view}"));
    let trigger = SharedString::from(format!("chat-title:{view}"));
    let left = agent.id.clone();
    Popover::new(id)
        .anchor(Anchor::TopLeft)
        .offset(SPACE_1H)
        .min_w_0()
        .trigger_with(move |open, _, cx| {
            let t = Tokens::get(cx);
            let (hover, chosen) = (t.surface_hover, t.surface_chosen);
            BaseButton::new(trigger.clone())
                .accessibility_label(t!("Recent chats"))
                .flex()
                .items_center()
                .min_w_0()
                .h(px(26.))
                .px(SPACE_1H)
                .mx(-SPACE_1H)
                .rounded(theme::radius_2())
                .cursor_pointer()
                .when(open, |title| title.bg(chosen))
                .when(!open, |title| title.hover(move |style| style.bg(hover)))
                .child(words(cx))
                .into_any_element()
        })
        .content(move |_, _, cx| {
            let close = ui::list_picker::dismiss(cx.entity());
            list(&weak, &left, close, cx)
        })
        .into_any_element()
}

fn list(
    weak: &WeakEntity<Workbench>,
    current: &str,
    close: ui::list_picker::Dismiss,
    cx: &App,
) -> AnyElement {
    let Some(entity) = weak.upgrade() else {
        return div().into_any_element();
    };
    let bench = entity.read(cx);
    let rows: Vec<AnyElement> = (bench.recent_visits().into_iter())
        .filter_map(|visit| Some((Recent::of(bench, &visit, cx)?, visit)))
        .filter(|(recent, _)| {
            recent
                .agent
                .as_ref()
                .is_some_and(|agent| agent.id != current)
        })
        .take(LISTED)
        .enumerate()
        .map(|(place, (recent, visit))| {
            let (weak, close) = (weak.clone(), close.clone());
            recent
                .row(("title-recent", place), bench, cx)
                .clicks(move |_, window, cx| {
                    close(window, cx);
                    let _ = weak.update(cx, |bench, cx| bench.bring_forward(&visit, cx));
                })
                .into_any_element()
        })
        .collect();
    ui::float(cx)
        .w(px(400.))
        .p(px(ui::FLOAT_INSET))
        .flex()
        .flex_col()
        .map(|list| match rows.is_empty() {
            true => list.child(
                div().px(px(9.)).py(px(7.)).child(
                    ui::text(t!("No other chats are open"), TEXT_SM, FontWeight::NORMAL)
                        .text_color(Tokens::get(cx).text_tertiary),
                ),
            ),
            false => list.children(rows),
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use gpui_kit::AppContext as _;
    use serde_json::json;
    use sikemux_calls::call;
    use sikemux_calls::layout::{HostParams, SeparatePane, TabParams};
    use sikemux_calls::workspace::CloseAgentsParams;
    use sikemux_view::device::DeviceView;
    use sikemux_view::inbox::AgentShown;
    use sikemux_view::layout::{Pane, PaneKind, ProjectLayout, SplitDir, Tab};
    use sikemux_view::workspace::WorkspaceAgent;
    use tokio::sync::mpsc;

    use crate::core::{Ask, Link, Update};
    use crate::hosts::Place;
    use crate::store::WindowScope;
    use crate::tabs::tests::view_with_project;
    use crate::visits::Visit;
    use crate::workbench::{actions, Strip, Workbench};

    fn settle(window: &mut VisualTestContext) {
        for _ in 0..3 {
            window.update(|window, _| window.refresh());
            window.run_until_parked();
        }
    }

    fn start_bench(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Workbench>,
        &mut VisualTestContext,
        mpsc::UnboundedSender<Update>,
        mpsc::UnboundedReceiver<Ask>,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
        });
        let (updates, from_core) = mpsc::unbounded_channel();
        let (asks, asked) = mpsc::unbounded_channel();
        let link = Link {
            updates: from_core,
            asks: asks.into(),
        };
        let mut made = None;
        let (_, window) = cx.add_window_view(|window, cx| {
            let bench = cx.new(|cx| Workbench::new(link, window, cx));
            made = Some(bench.clone());
            gpui_kit::base::Root::new(bench, window, cx)
        });
        let bench = made.expect("workbench made");
        window.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
        (bench, window, updates, asked)
    }

    fn drain(asked: &mut mpsc::UnboundedReceiver<Ask>) -> Vec<Ask> {
        let mut out = Vec::new();
        while let Ok(ask) = asked.try_recv() {
            out.push(ask);
        }
        out
    }

    #[derive(Default)]
    struct TestAgent<'a> {
        project: &'a str,
        id: &'a str,
        name: &'a str,
        chief: bool,
        busy: bool,
        background: bool,
        triggers: u32,
        lead: Option<&'a str>,
    }

    fn add_agent(view: &mut DeviceView, spec: TestAgent<'_>) {
        let agent: WorkspaceAgent = serde_json::from_value(json!({
            "id": spec.id,
            "provider": "antigravity",
            "name": spec.name,
            "project": spec.project,
            "cwd": "/tmp/sikemux",
            "title": format!("@{}", spec.name),
            "lead": spec.lead,
            "permissionMode": "auto",
            "asleep": !spec.busy,
        }))
        .expect("workspace agent");
        view.workspace.agents.push(agent);

        let shown: AgentShown = serde_json::from_value(json!({
            "agentId": spec.id,
            "chief": spec.chief,
            "name": spec.name,
            "cli": "antigravity",
            "title": format!("@{}", spec.name),
            "status": if spec.busy { "working" } else { "idle" },
            "group": if spec.busy { "working" } else { "idle" },
            "label": if spec.busy { "Working" } else { "Asleep" },
            "unread": false,
            "subagents": 0,
            "tasks": 0,
            "busy": spec.busy,
            "failed": false,
            "background": spec.background,
            "activeAt": null,
            "triggers": spec.triggers,
            "face": null,
            "lead": spec.lead,
            "project": spec.project,
            "projectName": "sikemux",
        }))
        .expect("agent shown");
        view.inbox.agents.push(shown);
    }

    fn agent_tab(tab_id: &str, agent_id: &str) -> Tab {
        Tab {
            id: tab_id.to_owned(),
            title: None,
            pane: Pane::View {
                id: format!("pane-{tab_id}"),
                kind: PaneKind::Agent,
                target: agent_id.to_owned(),
            },
            preview: false,
        }
    }

    fn view_with_two_chats(
        yachiru_busy: bool,
        yachiru_background: bool,
        yachiru_triggers: u32,
        yachiru_worker: bool,
        active: &str,
    ) -> DeviceView {
        let mut view = view_with_project();
        add_agent(
            &mut view,
            TestAgent {
                project: "project-1",
                id: "agent-chief",
                name: "Chief",
                chief: true,
                ..Default::default()
            },
        );
        add_agent(
            &mut view,
            TestAgent {
                project: "project-1",
                id: "agent-yachiru",
                name: "Yachiru",
                busy: yachiru_busy,
                background: yachiru_background,
                triggers: yachiru_triggers,
                ..Default::default()
            },
        );
        let mut tabs = vec![
            agent_tab("tab-chief", "agent-chief"),
            agent_tab("tab-yachiru", "agent-yachiru"),
        ];
        if yachiru_worker {
            add_agent(
                &mut view,
                TestAgent {
                    project: "project-1",
                    id: "agent-worker",
                    name: "Worker",
                    lead: Some("agent-yachiru"),
                    ..Default::default()
                },
            );
            tabs.push(agent_tab("tab-worker", "agent-worker"));
        }
        view.layout.active_project = Some("project-1".into());
        view.layout.recent = vec![active.to_owned(), "tab-chief".to_owned()];
        view.layout.projects.insert(
            "project-1".into(),
            ProjectLayout {
                tabs,
                active: Some(active.to_owned()),
            },
        );
        view
    }

    fn view_with_three_projects() -> DeviceView {
        let mut view = view_with_project();
        for id in ["project-2", "project-3"] {
            let mut project = view.workspace.projects[0].clone();
            project.id = id.into();
            view.workspace.projects.push(project);
        }
        view.layout.active_project = Some("project-1".into());
        view
    }

    fn activated_projects(asked: &mut mpsc::UnboundedReceiver<Ask>) -> Vec<String> {
        (drain(asked).iter())
            .filter_map(|ask| match ask {
                Ask::Call(method) => method.params_of::<call::ActivateProject>(),
                _ => None,
            })
            .map(|params| params.project)
            .collect()
    }

    /// Opens the project switcher with Ctrl held, on the second of three projects.
    fn hold_projects(bench: &Entity<Workbench>, window: &mut VisualTestContext) {
        window.simulate_modifiers_change(Modifiers::control());
        window.update(|window, cx| {
            bench.update(cx, |bench, cx| bench.step_place(1, window, cx));
        });
        settle(window);
    }

    /// macOS hands the window a right click when Ctrl is held.
    #[gpui::test]
    fn a_row_opens_on_a_click_with_ctrl_held(cx: &mut TestAppContext) {
        let (bench, window, updates, mut asked) = start_bench(cx);
        updates
            .send(Update::View(
                Place::This,
                Box::new(view_with_three_projects()),
            ))
            .expect("view sent");
        settle(window);
        hold_projects(&bench, window);
        drain(&mut asked);

        let row = window.debug_bounds("switch-row-2").expect("third row");
        window.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::none());
        window.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::none());
        settle(window);

        assert_eq!(activated_projects(&mut asked), ["project-3"]);
        window.update(|_, cx| assert!(bench.read(cx).overlays.switcher.is_none()));
    }

    #[gpui::test]
    fn arrows_and_enter_work_in_the_project_switcher(cx: &mut TestAppContext) {
        let (bench, window, updates, mut asked) = start_bench(cx);
        updates
            .send(Update::View(
                Place::This,
                Box::new(view_with_three_projects()),
            ))
            .expect("view sent");
        settle(window);
        hold_projects(&bench, window);
        drain(&mut asked);

        window.simulate_keystrokes("ctrl-down ctrl-up ctrl-down ctrl-enter");
        settle(window);

        assert_eq!(activated_projects(&mut asked), ["project-3"]);
        window.update(|_, cx| assert!(bench.read(cx).overlays.switcher.is_none()));
    }

    #[gpui::test]
    fn cmd_w_closes_idle_non_chief_chat_immediately(cx: &mut TestAppContext) {
        let (bench, window, updates, mut asked) = start_bench(cx);
        let view = view_with_two_chats(false, false, 0, false, "tab-yachiru");
        updates
            .send(Update::View(Place::This, Box::new(view)))
            .expect("view sent");
        settle(window);
        drain(&mut asked);

        window.update(|window, cx| crate::keymap::dispatch(actions::CloseTab::ID, window, cx));
        settle(window);

        let calls = drain(&mut asked);
        let closed: Vec<CloseAgentsParams> = calls
            .iter()
            .filter_map(|ask| match ask {
                Ask::Call(method) => method.params_of::<call::CloseAgents>(),
                _ => None,
            })
            .collect();
        let activated: Vec<TabParams> = calls
            .iter()
            .filter_map(|ask| match ask {
                Ask::Call(method) => method.params_of::<call::ActivateTab>(),
                _ => None,
            })
            .collect();
        assert_eq!(closed.len(), 1, "idle non-chief chat closes on Cmd+W");
        assert_eq!(closed[0].agent_ids, vec!["agent-yachiru".to_owned()]);
        assert!(
            activated.is_empty(),
            "closing an idle chat should not merely leave it via ActivateTab"
        );
        window.update(|_, cx| {
            let bench = bench.read(cx);
            assert!(
                bench.closing("tab-yachiru"),
                "closed idle chat tab is marked closing immediately"
            );
            assert!(
                bench.overlays.asking.is_none(),
                "closing an idle chat never prompts"
            );
        });
    }

    #[gpui::test]
    fn cmd_w_leaves_busy_chief_triggered_and_split_chats(cx: &mut TestAppContext) {
        let (bench, window, updates, mut asked) = start_bench(cx);

        // 1. Busy chat -> leaves instead of closing
        updates
            .send(Update::View(
                Place::This,
                Box::new(view_with_two_chats(true, false, 0, false, "tab-yachiru")),
            ))
            .expect("view sent");
        settle(window);
        drain(&mut asked);
        window.update(|window, cx| crate::keymap::dispatch(actions::CloseTab::ID, window, cx));
        settle(window);
        let calls = drain(&mut asked);
        assert!(
            !calls.iter().any(
                |ask| matches!(ask, Ask::Call(m) if m.params_of::<call::CloseAgents>().is_some())
            ),
            "busy chat must not close on Cmd+W"
        );
        assert!(
            calls.iter().any(|ask| matches!(ask, Ask::Call(m) if m.params_of::<call::ActivateTab>().is_some_and(|p| p.tab == "tab-chief"))),
            "busy chat leaves to previous tab"
        );

        // 2. Idle @Chief -> leaves instead of closing
        updates
            .send(Update::View(
                Place::This,
                Box::new(view_with_two_chats(false, false, 0, false, "tab-chief")),
            ))
            .expect("view sent");
        settle(window);
        drain(&mut asked);
        window.update(|window, cx| crate::keymap::dispatch(actions::CloseTab::ID, window, cx));
        settle(window);
        let calls = drain(&mut asked);
        assert!(
            !calls.iter().any(
                |ask| matches!(ask, Ask::Call(m) if m.params_of::<call::CloseAgents>().is_some())
            ),
            "@Chief must never close on Cmd+W"
        );
        assert!(
            calls.iter().any(|ask| matches!(ask, Ask::Call(m) if m.params_of::<call::ActivateTab>().is_some_and(|p| p.tab == "tab-yachiru"))),
            "@Chief leaves to the other open chat"
        );

        // 3. Idle chat with triggers or open child workers -> leaves instead of closing
        for (background, triggers, worker) in
            [(true, 0, false), (false, 1, false), (false, 0, true)]
        {
            updates
                .send(Update::View(
                    Place::This,
                    Box::new(view_with_two_chats(
                        false,
                        background,
                        triggers,
                        worker,
                        "tab-yachiru",
                    )),
                ))
                .expect("view sent");
            settle(window);
            drain(&mut asked);
            window.update(|window, cx| crate::keymap::dispatch(actions::CloseTab::ID, window, cx));
            settle(window);
            let calls = drain(&mut asked);
            assert!(
                !calls.iter().any(|ask| matches!(ask, Ask::Call(m) if m.params_of::<call::CloseAgents>().is_some())),
                "chat with background={background}, triggers={triggers}, worker={worker} must not close on Cmd+W"
            );
            assert!(
                calls.iter().any(|ask| matches!(ask, Ask::Call(m) if m.params_of::<call::ActivateTab>().is_some())),
                "protected chat leaves instead"
            );
        }

        // 4. Idle chat inside a split -> separates its pane instead of closing
        let mut split_view = view_with_two_chats(false, false, 0, false, "tab-split");
        split_view.layout.projects.insert(
            "project-1".into(),
            ProjectLayout {
                tabs: vec![Tab {
                    id: "tab-split".into(),
                    title: None,
                    pane: Pane::Split {
                        id: "split-1".into(),
                        dir: SplitDir::Row,
                        panes: vec![
                            Pane::View {
                                id: "pane-chief".into(),
                                kind: PaneKind::Agent,
                                target: "agent-chief".into(),
                            },
                            Pane::View {
                                id: "pane-yachiru".into(),
                                kind: PaneKind::Agent,
                                target: "agent-yachiru".into(),
                            },
                        ],
                        sizes: vec![50, 50],
                    },
                    preview: false,
                }],
                active: Some("tab-split".into()),
            },
        );
        updates
            .send(Update::View(Place::This, Box::new(split_view)))
            .expect("split view sent");
        settle(window);
        window.update(|_, cx| {
            bench.update(cx, |bench, _| {
                bench.panes.focused = Some("pane-yachiru".into());
            });
        });
        drain(&mut asked);
        window.update(|window, cx| crate::keymap::dispatch(actions::CloseTab::ID, window, cx));
        settle(window);
        let calls = drain(&mut asked);
        assert!(
            !calls.iter().any(
                |ask| matches!(ask, Ask::Call(m) if m.params_of::<call::CloseAgents>().is_some())
            ),
            "split chat must not close on Cmd+W"
        );
        assert!(
            calls.iter().any(|ask| matches!(ask, Ask::Request(m, _) if m.params_of::<call::SeparatePane>().is_some_and(|p: SeparatePane| p.pane == "pane-yachiru" && p.keep_front))),
            "split chat leaves via SeparatePane"
        );
    }

    #[gpui::test]
    fn leave_chat_moves_pinned_scoped_and_cross_host_windows(cx: &mut TestAppContext) {
        let (bench, window, updates, mut asked) = start_bench(cx);

        // 1. Pinned window where `next` (tab-chief) is already core's front tab
        let view = view_with_two_chats(false, false, 0, false, "tab-chief");
        updates
            .send(Update::View(Place::This, Box::new(view)))
            .expect("view sent");
        settle(window);
        let yachiru_visit = Visit {
            place: Place::This,
            strip: Strip::Project("project-1".into()),
            tab: "tab-yachiru".into(),
        };
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.pin_visit(&yachiru_visit);
                bench.show_front(cx);
            });
        });
        settle(window);
        drain(&mut asked);

        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                assert_eq!(bench.tab().map(|tab| tab.id.as_str()), Some("tab-yachiru"));
                bench.leave_agent("agent-yachiru", cx);
                assert_eq!(
                    bench.tab().map(|tab| tab.id.as_str()),
                    Some("tab-chief"),
                    "leaving a pinned chat moves off it even when core already has next in front"
                );
            });
        });
        settle(window);
        let calls = drain(&mut asked);
        assert!(
            calls.iter().any(|ask| matches!(ask, Ask::Call(m) if m.params_of::<call::ActivateTab>().is_some_and(|p| p.tab == "tab-chief"))),
            "ActivateTab sent for next tab"
        );

        // 2. Scoped window skips recent visits outside its project scope
        let mut scoped_view = view_with_two_chats(true, false, 0, false, "tab-yachiru");
        scoped_view.workspace.projects.push(
            serde_json::from_value(json!({
                "id": "project-2",
                "name": "other",
                "path": "/tmp/other",
                "createdAt": 2,
            }))
            .expect("project 2"),
        );
        add_agent(
            &mut scoped_view,
            TestAgent {
                project: "project-2",
                id: "agent-other",
                name: "Other",
                ..Default::default()
            },
        );
        scoped_view.layout.projects.insert(
            "project-2".into(),
            ProjectLayout {
                tabs: vec![agent_tab("tab-other", "agent-other")],
                active: Some("tab-other".into()),
            },
        );
        scoped_view.layout.recent =
            vec!["tab-yachiru".into(), "tab-other".into(), "tab-chief".into()];
        updates
            .send(Update::View(Place::This, Box::new(scoped_view)))
            .expect("scoped view sent");
        settle(window);
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.set_scope(WindowScope::Project("project-1".into()), cx);
                bench.pin_visit(&yachiru_visit);
                bench.show_front(cx);
            });
        });
        settle(window);
        drain(&mut asked);

        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.leave_agent("agent-yachiru", cx);
                assert_eq!(
                    bench.tab().map(|tab| tab.id.as_str()),
                    Some("tab-chief"),
                    "scoped window skips out-of-scope recent tab-other and moves to tab-chief"
                );
            });
        });
        settle(window);
        let calls = drain(&mut asked);
        assert!(
            calls.iter().any(|ask| matches!(ask, Ask::Call(m) if m.params_of::<call::ActivateTab>().is_some_and(|p| p.tab == "tab-chief"))),
            "scoped leave activates in-scope tab-chief"
        );

        // 3. Cross-host switch-back (Place::Account -> Place::This)
        let mut remote_view = view_with_project();
        add_agent(
            &mut remote_view,
            TestAgent {
                project: "project-1",
                id: "agent-remote",
                name: "Remote",
                busy: true,
                ..Default::default()
            },
        );
        remote_view.layout.active_project = Some("project-1".into());
        remote_view.layout.projects.insert(
            "project-1".into(),
            ProjectLayout {
                tabs: vec![agent_tab("tab-remote", "agent-remote")],
                active: Some("tab-remote".into()),
            },
        );
        let remote = Place::Account("host-b".into());
        updates
            .send(Update::View(remote.clone(), Box::new(remote_view)))
            .expect("remote view sent");
        settle(window);
        let remote_visit = Visit {
            place: remote.clone(),
            strip: Strip::Project("project-1".into()),
            tab: "tab-remote".into(),
        };
        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                bench.set_scope(WindowScope::All, cx);
                bench.pin_visit(&remote_visit);
                bench.show_front(cx);
            });
        });
        settle(window);
        drain(&mut asked);

        window.update(|_, cx| {
            bench.update(cx, |bench, cx| {
                assert_eq!(bench.place(), remote);
                bench.leave_agent("agent-remote", cx);
                assert_eq!(
                    bench.place(),
                    Place::This,
                    "leaving a remote chat switches back to Place::This when the previous visit is local"
                );
            });
        });
        settle(window);
        let calls = drain(&mut asked);
        assert!(
            calls.iter().any(|ask| matches!(ask, Ask::Call(m) if m.params_of::<call::ChooseHost>().is_some_and(|p: HostParams| p.host == "this"))),
            "switching back to Place::This sends ChooseHost(\"this\")"
        );
        assert!(
            calls.iter().any(
                |ask| matches!(ask, Ask::Call(m) if m.params_of::<call::ActivateTab>().is_some())
            ),
            "switching back to Place::This activates the local tab"
        );
    }
}
