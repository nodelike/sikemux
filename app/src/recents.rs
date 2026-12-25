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
use sikemux_view::turn::TurnPhase;

use crate::agents::rows::AgentRow;
use crate::icons::Icon;
use crate::pickers::switcher::Held;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_3, TEXT_SM, TEXT_XS};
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

    /// How its turn stands: its mark alone, or in words before it.
    fn state(&self, bench: &Workbench, worded: bool, cx: &App) -> Option<Div> {
        let agent = self.agent.as_ref()?;
        let t = Tokens::get(cx);
        let turn = agent.turn.as_ref().filter(|turn| !turn.seen);
        let words = turn.and_then(|turn| match turn.state {
            TurnPhase::NeedsYou => Some((t!("Needs you"), t.warn)),
            TurnPhase::Done => Some((t!("New"), t.text_tertiary)),
            _ => None,
        });
        let mark = ui::turn_mark(&format!("recent:{}", agent.id), turn).or_else(|| {
            bench.desks.read(cx).audible_tab(&agent.id)?;
            let speaker = ui::icon(Icon::Volume, 14.).text_color(t.text_tertiary);
            Some(speaker.into_any_element())
        })?;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .children(words.filter(|_| worded).map(|(words, tint)| {
                    ui::text(words, TEXT_XS, FontWeight::NORMAL).text_color(tint)
                }))
                .child(mark),
        )
    }

    fn row(
        &self,
        id: impl Into<ElementId>,
        wide: bool,
        bench: &Workbench,
        cx: &App,
    ) -> Stateful<Div> {
        let t = Tokens::get(cx);
        let (height, radius, size, weight, state) = match wide {
            true => (38., 8., 14., FontWeight::MEDIUM, 72.),
            false => (32., 6., 13., FontWeight::NORMAL, 16.),
        };
        let hover = t.surface_hover;
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .h(px(height))
            .pl(px(9.))
            .pr(px(12.))
            .rounded(px(radius))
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
                ui::text(self.title.clone(), size, weight)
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
                    .w(px(state))
                    .children(self.state(bench, wide, cx)),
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
                self.overlays.recents = Some(RecentSwitcher { visits, at, held });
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

    /// Goes from the chat in front to the last one before it, and lets its agent keep working.
    fn leave_chat(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(left) = self.current_visit() else {
            return;
        };
        let next = (self.recent_visits().into_iter())
            .find(|visit| *visit != left)
            .or_else(|| {
                let tabs = self.tabs(&left.strip).iter();
                let other = tabs.rev().find(|tab| tab.id != left.tab)?;
                Some(Visit {
                    tab: other.id.clone(),
                    ..left.clone()
                })
            });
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

pub fn overlay(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let recents = bench.overlays.recents.as_ref()?;
    let t = Tokens::get(cx).clone();
    let rows: Vec<AnyElement> = recents
        .visits
        .iter()
        .enumerate()
        .filter_map(|(place, visit)| {
            let recent = Recent::of(bench, visit, cx)?;
            Some(
                recent
                    .row(("recent-chat", place), true, bench, cx)
                    .when(place == recents.at, |row| row.bg(t.surface_chosen))
                    .clicks(cx.listener(move |bench, _, _, cx| {
                        if let Some(recents) = bench.overlays.recents.as_mut() {
                            recents.at = place;
                        }
                        bench.end_recents(true, cx);
                    }))
                    .into_any_element(),
            )
        })
        .collect();
    let hint = |words: SharedString| {
        ui::text(words, TEXT_XS, FontWeight::NORMAL).text_color(t.text_tertiary)
    };
    Some(
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(132.))
            .child(
                ui::float(cx)
                    .occlude()
                    .w(px(520.))
                    .max_w(gpui_kit::relative(0.92))
                    .rounded(px(14.))
                    .p(px(8.))
                    .flex()
                    .flex_col()
                    .children(rows)
                    .child(
                        div()
                            .flex()
                            .gap(px(16.))
                            .mt(px(6.))
                            .pt(px(8.))
                            .px(px(10.))
                            .pb(px(3.))
                            .border_t(theme::border())
                            .border_color(t.border)
                            .child(hint(t!("⇥ next").into()))
                            .child(hint(t!("⇧⇥ back").into()))
                            .child(hint(
                                t!("release {held} or ↵ to open", held = recents.held.glyph())
                                    .into(),
                            ))
                            .child(div().flex_1())
                            .child(hint("esc".into())),
                    ),
            )
            .into_any_element(),
    )
}

/// A chat's title, which lists the chats before it when clicked.
pub(crate) fn title(
    view: &str,
    project: Option<String>,
    agent: &AgentRow,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let words = agent.title.clone();
    opening_recents(view, project, agent, cx, move |cx| {
        ui::text(words.clone(), 13.5, FontWeight::SEMIBOLD)
            .min_w_0()
            .truncate()
            .text_color(Tokens::get(cx).text_primary)
    })
}

/// The chief's title: its role, @Chief, then the name and mark of what it is the chief of,
/// which leads the title instead while both rails are shut. Short of room the role goes whole
/// before the name is cut.
pub(crate) fn chief_title(
    view: &str,
    (name, mark): (SharedString, crate::rail::PlaceMark),
    leads: bool,
    agent: &AgentRow,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let ahead = leads.then(|| name.to_string());
    let handle = agent.title.clone();
    opening_recents(view, ahead, agent, cx, move |cx| {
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
                    .when(!leads, |line| {
                        line.child(
                            div()
                                .flex()
                                .items_center()
                                .min_w_0()
                                .ml(SPACE_3)
                                .gap(SPACE_1H)
                                .child(div().flex_none().child(mark.draw(15., cx)))
                                .child(quiet(name.clone()).min_w_0().truncate()),
                        )
                    }),
            )
    })
}

/// `words` as a header's title, led by `project`, which lists the recent chats when clicked.
fn opening_recents(
    view: &str,
    project: Option<String>,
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
                .children(project.clone().map(|project| {
                    ui::text(format!("{project} / "), 13.5, FontWeight::NORMAL)
                        .flex_none()
                        .mr(px(5.))
                        .text_color(t.text_tertiary)
                }))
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
                .row(("title-recent", place), false, bench, cx)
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
