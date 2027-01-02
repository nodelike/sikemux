//! The way back from what a Work or an ask opened on a desk.

use gpui_kit::{App, Context, SharedString, WeakEntity};
use sikemux_view::calls::CallState;

use super::{DeskKind, Desks, DisplayedPage};
use crate::icons::Icon;
use crate::ui::IconButton;
use crate::workbench::Workbench;

/// A place on a desk that something was opened from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    /// The Work on this agent's desk.
    Work(String),
    /// The page of this ask.
    Ask(String),
}

/// Runs `open` for a click that puts something on a desk. One made `on_desk`, on a Work or an
/// ask's page, leaves the way back to where it was made.
pub(crate) fn open_from(
    on_desk: bool,
    bench: &WeakEntity<Workbench>,
    cx: &mut App,
    open: impl FnOnce(&mut App),
) {
    if !on_desk {
        return open(cx);
    }
    let _ = bench.update(cx, |bench, cx| bench.leaving = bench.trail_from_here(cx));
    open(cx);
    let _ = bench.update(cx, |bench, _| bench.leaving.clear());
}

impl Desks {
    pub(crate) fn set_trail(&mut self, agent: &str, trail: Vec<Spot>) {
        match trail.is_empty() {
            true => self.trails.remove(agent),
            false => self.trails.insert(agent.to_owned(), trail),
        };
    }
}

impl Workbench {
    /// The way back to what the desk in front shows, for something about to open from it.
    fn trail_from_here(&self, cx: &App) -> Vec<Spot> {
        let Some((.., agent)) =
            (self.front_agent()).filter(|(.., agent)| self.desk_in_front(agent))
        else {
            return Vec::new();
        };
        let desks = self.desks.read(cx);
        match self.stored_desk_kind(&agent, cx) {
            DeskKind::Tasks => vec![Spot::Work(agent)],
            DeskKind::Calls => {
                let mut trail = desks.trails.get(&agent).cloned().unwrap_or_default();
                trail.retain(|spot| matches!(spot, Spot::Work(_)));
                let shown = (desks.call_pages.get(&agent)).and_then(|page| page.read(cx).shown());
                trail.extend(shown.map(|id| Spot::Ask(id.to_owned())));
                trail
            }
            _ => Vec::new(),
        }
    }

    /// Notes how the person came to what `agent`'s desk is about to show.
    pub(crate) fn note_trail(&self, agent: &str, cx: &mut Context<Self>) {
        let trail = self.leaving.clone();
        self.desks
            .update(cx, |desks, _| desks.set_trail(agent, trail));
    }

    /// The agent in front while something opens from its Work, or from an ask that Work opened,
    /// so it opens on that desk and not on another.
    pub(crate) fn opening_from_work(&self) -> Option<String> {
        matches!(self.leaving.first(), Some(Spot::Work(_)))
            .then(|| self.front_agent().map(|(.., agent)| agent))?
    }

    /// Where Back leads from what `agent`'s desk shows, past any ask settled since and any Work
    /// whose agent is gone, and how many places of its trail come before that.
    fn way_back_at(&self, agent: &str, cx: &App) -> Option<(usize, Spot)> {
        // The Asks page goes back to its own list, unless a Work led there.
        let on_asks = self.stored_desk_kind(agent, cx) == DeskKind::Calls;
        let leads = |spot: &Spot| match spot {
            Spot::Work(of) => self.home_of(of).is_some(),
            Spot::Ask(id) => {
                !on_asks
                    && (self.call_at(id)).is_some_and(|(_, call)| call.state == CallState::Open)
            }
        };
        let trail = self.desks.read(cx).trails.get(agent)?;
        let at = trail.iter().rposition(leads)?;
        Some((at, trail.get(at)?.clone()))
    }

    pub(crate) fn way_back(&self, agent: &str, cx: &App) -> Option<Spot> {
        self.way_back_at(agent, cx).map(|(_, spot)| spot)
    }

    /// Whether a Work led to what `agent`'s desk shows, straight or through its ask.
    pub(super) fn came_from_work(&self, agent: &str, cx: &App) -> bool {
        (self.desks.read(cx).trails.get(agent))
            .and_then(|trail| trail.first())
            .is_some_and(|spot| matches!(spot, Spot::Work(_)))
    }

    /// The way back from the desk in sight, for the window's own Back.
    pub(crate) fn desk_to_step_back(&self, cx: &App) -> Option<String> {
        if self.screen().is_some() {
            return None;
        }
        (self.front_agent())
            .map(|(.., agent)| agent)
            .filter(|agent| self.desk_in_front(agent) && self.desk_in_sight(agent))
            .filter(|agent| self.way_back_at(agent, cx).is_some())
    }

    /// Goes back to where what `agent`'s desk shows was opened from, and says whether there was
    /// such a place.
    pub(crate) fn go_back_on_desk(&mut self, agent: &str, cx: &mut Context<Self>) -> bool {
        let Some((at, spot)) = self.way_back_at(agent, cx) else {
            return false;
        };
        let mut trail =
            (self.desks.update(cx, |desks, _| desks.trails.remove(agent))).unwrap_or_default();
        trail.truncate(at);
        match spot {
            Spot::Work(of) => {
                if !(self.agent_in_front(&of) && self.desk_in_front(&of)) {
                    self.open_agent(&of, cx);
                }
                self.show_tasks(&of, cx);
            }
            Spot::Ask(id) => {
                self.leaving = trail;
                self.open_in_asks(&id, agent, cx);
                self.leaving.clear();
            }
        }
        true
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

    /// Brings `agent` to the front for something its desk is about to show. A desk already in
    /// sight stays as wide as it is when one of its own places opens something.
    pub(super) fn bring_for_desk(&mut self, agent: &str, cx: &mut Context<Self>) {
        let stays = !self.leaving.is_empty()
            && self.agent_in_front(agent)
            && self.desk_in_front(agent)
            && self.desk_in_sight(agent);
        if !stays {
            self.open_agent(agent, cx);
        }
    }
}

/// The button back to where what `agent`'s desk shows was opened from.
pub(super) fn back_button(
    bench: &Workbench,
    agent: &str,
    cx: &Context<Workbench>,
) -> Option<IconButton> {
    let label = match bench.way_back(agent, cx)? {
        Spot::Work(_) => t!("Back to Work"),
        Spot::Ask(_) => t!("Back to Ask"),
    };
    let id = SharedString::from(format!("desk-way-back-{agent}"));
    let agent = agent.to_owned();
    Some(
        IconButton::new(id, Icon::ArrowLeft, label)
            .glyph(13.)
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.go_back_on_desk(&agent, cx);
            })),
    )
}
