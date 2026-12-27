//! A chat dragged from the agent rail onto the stage: opened beside what shows, in its place,
//! or swapped with one pane of a split.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, AnyElement, App, Bounds, Context, Div, DragMoveEvent, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Pixels, Point, SharedString, Styled, Window,
};
use sikemux_calls::call;
use sikemux_calls::layout::{MovePane, Side};
use sikemux_view::layout::{PaneKind, Tab};

use crate::drag::DraggedChat;
use crate::theme::{self, Tokens};
use crate::workbench::Workbench;
use crate::{panes, toast, ui};

/// How much of the stage's width, at each side, opens a chat beside the one there.
const EDGE: f32 = 0.36;
/// The dashed strips that show where the sides are.
const STRIP: f32 = 52.;
const STRIP_INSET: f32 = 6.;
const HALF_GAP: f32 = 5.;
const LABEL_TOP: f32 = 88.;

/// Where a dragged chat goes if it is let go now.
#[derive(Clone, PartialEq)]
pub enum Aim {
    Left,
    Right,
    Here,
    /// In the place of the view `pane`, drawn at these bounds of the stage.
    Swap {
        pane: String,
        at: Bounds<Pixels>,
    },
}

/// A tab's views besides desks, by id.
fn shown(tab: &Tab) -> Vec<panes::View<'_>> {
    panes::views(&tab.pane)
        .filter(|view| view.kind != PaneKind::Desk)
        .collect()
}

impl Workbench {
    /// The agent a drag carries to the stage, unless the tab in front shows it already.
    fn incoming(&self) -> Option<&str> {
        let agent = crate::drag::dragged_chat(self)?.open.as_deref()?;
        let tab = self.tab()?;
        (!shown(tab).iter().any(|view| view.target == agent)).then_some(agent)
    }

    /// The tab of the strip in front that holds `agent`, and its view there. A split keeps to
    /// one project, so a chat of another project has none.
    fn place_beside_front(&self, agent: &str) -> Option<(String, String)> {
        self.tabs(&self.strip()?).iter().find_map(|tab| {
            let views = shown(tab);
            let view = views.iter().find(|view| view.target == agent)?;
            Some((tab.id.clone(), view.id.clone()))
        })
    }

    fn aim_at(&self, at: Point<Pixels>, stage: Bounds<Pixels>) -> Option<Aim> {
        let agent = self.incoming()?;
        if !stage.contains(&at) {
            return None;
        }
        if self.place_beside_front(agent).is_none() {
            return Some(Aim::Here);
        }
        let views = shown(self.tab()?);
        if views.len() == 1 {
            let along = (at.x - stage.left()) / stage.size.width;
            return Some(match along {
                _ if along < EDGE => Aim::Left,
                _ if along > 1. - EDGE => Aim::Right,
                _ => Aim::Here,
            });
        }
        let (pane, bounds) = views.iter().find_map(|view| {
            let bounds = self.panes.drawn_at(view.id)?;
            bounds.contains(&at).then_some((view.id, bounds))
        })?;
        Some(Aim::Swap {
            pane: pane.clone(),
            at: Bounds::new(bounds.origin - stage.origin, bounds.size),
        })
    }

    pub(crate) fn aim_chat(&mut self, aim: Option<Aim>, cx: &mut Context<Self>) {
        if self.chat_aim != aim {
            self.chat_aim = aim;
            self.parts.redraw_stage(cx);
        }
    }

    fn drop_chat(&mut self, chat: &DraggedChat, cx: &mut Context<Self>) {
        let (Some(aim), Some(agent)) = (self.chat_aim.take(), chat.open.clone()) else {
            return;
        };
        self.parts.redraw_stage(cx);
        let side = match &aim {
            Aim::Here => return self.open_agent(&agent, cx),
            Aim::Left => Some(Side::Left),
            Aim::Right => Some(Side::Right),
            Aim::Swap { .. } => None,
        };
        let (Some(strip), Some(tab)) = (self.strip(), self.tab()) else {
            return;
        };
        let beside = match aim {
            Aim::Swap { pane, .. } => Some(pane),
            _ => shown(tab).first().map(|view| view.id.clone()),
        };
        let (Some(to_pane), Some((from, pane))) = (beside, self.place_beside_front(&agent)) else {
            return;
        };
        let moved = self.target().request_typed::<call::MovePane>(MovePane {
            at: strip.at(),
            tab: from,
            pane: pane.clone(),
            to_tab: tab.id.clone(),
            to_pane,
            side,
        });
        cx.spawn(async move |bench, cx| {
            let moved = moved.await;
            let _ = bench.update(cx, |bench, cx| match moved {
                Ok(()) => {
                    bench.panes.zoomed = None;
                    bench.focus_pane(pane, cx);
                    bench.parts.redraw_stage(cx);
                }
                Err(why) => bench.notify(toast::error(why), cx),
            });
        })
        .detach();
    }
}

/// The tab in front, `drawn`, taking chats dragged over it.
pub fn stage(drawn: AnyElement, bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    div()
        .relative()
        .size_full()
        .on_drag_move::<DraggedChat>(cx.listener(
            |bench, event: &DragMoveEvent<DraggedChat>, _: &mut Window, cx| {
                let aim = bench.aim_at(event.event.position, event.bounds);
                bench.aim_chat(aim, cx);
            },
        ))
        .on_drop::<DraggedChat>(cx.listener(|bench, chat, _, cx| bench.drop_chat(chat, cx)))
        .child(drawn)
        .when(cx.has_active_drag(), |stage| {
            stage.children(zones(bench, cx).map(gpui_kit::deferred))
        })
        .into_any_element()
}

fn zones(bench: &Workbench, cx: &App) -> Option<Div> {
    let agent = bench.incoming()?;
    let aim = bench.chat_aim.as_ref();
    let sides = shown(bench.tab()?).len() == 1 && bench.place_beside_front(agent).is_some();
    let t = Tokens::get(cx);
    let strip = |aimed: Aim| {
        (sides && aim != Some(&aimed)).then(|| {
            div()
                .absolute()
                .top(px(STRIP_INSET))
                .bottom(px(STRIP_INSET))
                .w(px(STRIP))
                .rounded(theme::radius_3())
                .border(theme::border())
                .border_dashed()
                .border_color(t.border_strong)
                .map(|strip| match aimed {
                    Aim::Left => strip.left(px(STRIP_INSET)),
                    _ => strip.right(px(STRIP_INSET)),
                })
        })
    };
    let half = |zone: Div| zone.top_0().bottom_0().w(relative(0.5));
    let hot = aim.map(|aim| {
        let words = match aim {
            Aim::Left => t!("Open on the left"),
            Aim::Right => t!("Open on the right"),
            Aim::Here => t!("Open here"),
            Aim::Swap { .. } => t!("Swap in here"),
        };
        let mark = bench.agent_by_id(agent).map(|agent| agent.mark(16., cx));
        let zone = div()
            .size_full()
            .flex()
            .justify_center()
            .pt(px(LABEL_TOP))
            .rounded(theme::radius_3())
            .border(px(1.5))
            .border_color(t.border_selected)
            .bg(theme::mix(t.accent, t.surface, 0.13))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(20.))
                    .gap(px(8.))
                    .children(mark)
                    .child(
                        ui::text(SharedString::from(words), 14., FontWeight::MEDIUM)
                            .text_color(t.text_primary),
                    ),
            );
        let placed = div().absolute();
        match aim {
            Aim::Left => half(placed).left_0().pr(px(HALF_GAP)),
            Aim::Right => half(placed).right_0().pl(px(HALF_GAP)),
            Aim::Here => placed.inset_0(),
            Aim::Swap { at, .. } => placed
                .left(at.origin.x)
                .top(at.origin.y)
                .w(at.size.width)
                .h(at.size.height),
        }
        .child(zone)
    });
    Some(
        div()
            .absolute()
            .inset_0()
            .children(strip(Aim::Left))
            .children(strip(Aim::Right))
            .children(hot),
    )
}
