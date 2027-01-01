//! The Work that stands in its chat's place while its desk shows what was opened from it.

use gpui_kit::{App, Context, WeakEntity};
use sikemux_view::layout::PaneKind;

use super::render::view_of;
use super::{DeskKind, DisplayedPage};
use crate::workbench::{PartSet, Workbench};

/// The Work standing in its chat's place, and how its desk stood before.
pub(crate) struct KeptWork {
    agent: String,
    /// Whether the Work had filled its tab, so it does again once the desk turns back to it.
    filled: bool,
}

/// Runs `open` for a click that puts something on a desk. One made `on_work` keeps that Work in
/// sight, beside what it opened.
pub(crate) fn open_from(
    on_work: bool,
    bench: &WeakEntity<Workbench>,
    cx: &mut App,
    open: impl FnOnce(&mut App),
) {
    if !on_work {
        return open(cx);
    }
    let _ = bench.update(cx, |bench, cx| bench.hold_work(cx));
    open(cx);
    let _ = bench.update(cx, |bench, cx| bench.settle_work(cx));
}

impl Workbench {
    /// The agent in front whose Work is kept beside what its desk opens.
    pub(crate) fn keeping_work(&self) -> Option<&str> {
        (self.kept_work.as_ref())
            .map(|kept| kept.agent.as_str())
            .filter(|agent| self.desk_in_front(agent))
    }

    /// Whether `agent`'s Work stands in its chat's place.
    pub(crate) fn work_beside(&self, agent: &str, cx: &App) -> bool {
        self.keeping_work() == Some(agent) && self.stored_desk_kind(agent, cx) != DeskKind::Tasks
    }

    /// Whether the desk in sight shows the lent tab `tab_id` under the bar that hands it back.
    pub(crate) fn hands_back_on_desk(&self, tab_id: &str, cx: &App) -> bool {
        let desks = self.desks.read(cx);
        let Some(agent) = desks.projected_to(tab_id) else {
            return false;
        };
        // A page's own dialog stands where that bar would.
        let shown = matches!(
            desks.displayed_page(agent),
            Some(DisplayedPage::Projected(lent))
                if lent.tab.id == tab_id && lent.tab.dialog.is_none()
        );
        shown
            && !desks.opening_artifacts.contains_key(agent)
            && self.desk_in_front(agent)
            && self.desk_in_sight(agent)
            && self.desk_kind(agent, cx) == DeskKind::Pages
    }

    fn hold_work(&mut self, cx: &App) {
        let Some((tab, _, agent)) = (self.front_agent()).filter(|_| self.work_in_front(cx)) else {
            return;
        };
        if self.work_beside(&agent, cx) {
            return;
        }
        let desk = self.desk_of(&tab, &agent);
        let filled = desk.is_some() && (self.panes.zoomed == desk || self.panes.widening == desk);
        self.kept_work = Some(KeptWork { agent, filled });
    }

    /// Puts the Work in its chat's place once its desk shows something else, or lets it be when
    /// nothing opened there.
    fn settle_work(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self.kept_work.as_ref().map(|kept| kept.agent.clone()) else {
            return;
        };
        if !self.work_beside(&agent, cx) {
            self.kept_work = None;
            return;
        }
        self.put_chat_beside_desk(&agent, cx);
        self.redraw_work_side(cx);
    }

    /// Gives the chat of `agent` its place back from the Work standing there.
    pub(crate) fn let_work_go(&mut self, agent: &str, cx: &mut Context<Self>) {
        if self.kept_work.take_if(|kept| kept.agent == agent).is_some() {
            self.redraw_work_side(cx);
        }
    }

    /// Brings `agent` to the front for something its desk is about to show, leaving a Work kept
    /// beside that desk where it stands.
    pub(super) fn bring_for_desk(&mut self, agent: &str, cx: &mut Context<Self>) {
        if self.keeping_work() != Some(agent) {
            self.open_agent(agent, cx);
        }
    }

    /// Widens the desk again when the Work it turns back to had filled its tab.
    pub(super) fn work_is_back(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(kept) = self.kept_work.take_if(|kept| kept.agent == agent) else {
            return;
        };
        let desk = self
            .tab()
            .and_then(|tab| view_of(&tab.pane, PaneKind::Desk, agent));
        if let Some(desk) = desk.filter(|_| kept.filled) {
            self.panes.forget_slide(&desk);
            self.panes.zoomed = Some(desk);
        }
        self.redraw_work_side(cx);
    }

    fn redraw_work_side(&self, cx: &mut Context<Self>) {
        self.redraw(PartSet::SIDE, cx);
        self.parts.redraw_stage(cx);
    }
}
