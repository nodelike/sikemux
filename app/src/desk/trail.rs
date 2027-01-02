//! The way back from what a Work or an ask opened on a desk.

use gpui_kit::{App, Context, SharedString, WeakEntity};
use sikemux_view::calls::CallState;

use sikemux_browser::BrowserTab;
use sikemux_pages::page_id_of;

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

/// The one thing on a desk that a way back belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Opened {
    /// The Asks page or the simulator.
    Kind(DeskKind),
    /// A file or a terminal, by its key.
    Item(String),
    /// An artifact, by the ids of its versions shown so far, whichever tab holds it.
    Artifact(Vec<String>),
    /// A browser tab, by its id.
    Page(String),
}

impl Opened {
    fn is_in(&self, tab: &BrowserTab) -> bool {
        match self {
            Opened::Page(id) => &tab.id == id,
            Opened::Artifact(_) => artifact_in(tab).is_some_and(|id| self.is_artifact(id)),
            Opened::Kind(_) | Opened::Item(_) => false,
        }
    }

    fn is_artifact(&self, id: &str) -> bool {
        matches!(self, Opened::Artifact(versions) if versions.iter().any(|one| one == id))
    }
}

fn artifact_in(tab: &BrowserTab) -> Option<&str> {
    tab.local_file.as_deref().and_then(page_id_of)
}

/// How the person came to one thing on a desk.
pub(super) struct Trail {
    spots: Vec<Spot>,
    /// None while the browser has yet to say which tab it opened.
    to: Option<Opened>,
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
    pub(crate) fn set_trail(&mut self, agent: &str, spots: Vec<Spot>, to: Option<Opened>) {
        match spots.is_empty() {
            true => self.trails.remove(agent),
            false => self.trails.insert(agent.to_owned(), Trail { spots, to }),
        };
    }

    /// The places that led to what `agent`'s desk shows now, none once it shows anything else.
    pub(super) fn trail_of(&self, agent: &str) -> &[Spot] {
        (self.trails.get(agent))
            .filter(|trail| (trail.to.as_ref()).is_none_or(|to| self.shows(agent, to)))
            .map_or(&[], |trail| &trail.spots)
    }

    fn shows(&self, agent: &str, opened: &Opened) -> bool {
        match opened {
            Opened::Kind(kind) => self.kind_of(agent) == *kind,
            Opened::Item(key) => {
                self.on_pages(agent)
                    && (self.front_item(agent)).is_some_and(|item| item.key() == *key)
            }
            Opened::Artifact(_) | Opened::Page(_) => {
                if !self.on_pages(agent) || self.front_item(agent).is_some() {
                    return false;
                }
                match self.opening_artifacts.get(agent) {
                    Some(opening) => opened.is_artifact(&opening.id),
                    None => {
                        (self.displayed_page(agent)).is_some_and(|page| opened.is_in(page.tab()))
                    }
                }
            }
        }
    }

    fn on_pages(&self, agent: &str) -> bool {
        self.kinds.get(agent).copied().unwrap_or_default() == DeskKind::Pages
    }

    /// Drops the way back once the desk turns to anything `stays` does not hold for.
    pub(super) fn leave_trail(&mut self, agent: &str, stays: impl FnOnce(Option<&Opened>) -> bool) {
        if (self.trails.get(agent)).is_some_and(|trail| !stays(trail.to.as_ref())) {
            self.trails.remove(agent);
        }
    }

    /// Turns the desk to the browser tab the person picked in its strip.
    pub(super) fn pick_page(&mut self, agent: &str, tab: &str, cx: &mut Context<Self>) {
        let holds = self.trail_is_in(agent, tab);
        self.leave_trail(agent, |_| holds);
        self.cancel_opening_artifact(agent, cx);
        self.turn_to_pages(agent, cx);
    }

    /// The browser tab `tab` in the strip of `agent`'s desk, its own or one lent to it.
    fn tab_in_strip(&self, agent: &str, tab: &str) -> Option<&BrowserTab> {
        let lent = (self.projected.get(agent).into_iter().flatten()).map(|lent| &lent.tab);
        let own = (self.strips.get(agent).into_iter()).flat_map(|strip| &strip.tabs);
        own.chain(lent).find(|held| held.id == tab)
    }

    fn trail_is_in(&self, agent: &str, tab: &str) -> bool {
        (self.tab_in_strip(agent, tab))
            .zip(self.trails.get(agent).and_then(|trail| trail.to.as_ref()))
            .is_some_and(|(held, to)| to.is_in(held))
    }

    /// Keeps the way back of the artifact in `tab` as the tab turns to its version `id`.
    pub(crate) fn follow_version(&mut self, agent: &str, tab: &str, id: &str) {
        if !self.trail_is_in(agent, tab) {
            return;
        }
        if let Some(Opened::Artifact(versions)) =
            (self.trails.get_mut(agent)).and_then(|trail| trail.to.as_mut())
        {
            if !versions.iter().any(|one| one == id) {
                versions.push(id.to_owned());
            }
        }
    }

    /// Follows an artifact its agent showed again into the same tab, before `tabs` are taken in.
    pub(super) fn follow_new_versions<'a>(
        &mut self,
        agent: &str,
        tabs: impl Iterator<Item = &'a BrowserTab>,
    ) {
        if !self.trails.contains_key(agent) {
            return;
        }
        for tab in tabs.filter(|tab| tab.artifact_group.is_some()) {
            let same = (self.tab_in_strip(agent, &tab.id))
                .is_some_and(|held| held.artifact_group == tab.artifact_group);
            if let Some(id) = artifact_in(tab).filter(|_| same) {
                self.follow_version(agent, &tab.id, id);
            }
        }
    }

    /// Ties a way back still waiting for its tab to `tab`, or drops it when none opened.
    fn lead_to(&mut self, agent: &str, tab: Option<String>, cx: &mut Context<Self>) {
        let Some(trail) = self
            .trails
            .get_mut(agent)
            .filter(|trail| trail.to.is_none())
        else {
            return;
        };
        match tab {
            Some(tab) => trail.to = Some(Opened::Page(tab)),
            None => {
                self.trails.remove(agent);
            }
        }
        cx.notify();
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
                let mut trail = desks.trail_of(&agent).to_vec();
                trail.retain(|spot| matches!(spot, Spot::Work(_)));
                let shown = (desks.call_pages.get(&agent)).and_then(|page| page.read(cx).shown());
                trail.extend(shown.map(|id| Spot::Ask(id.to_owned())));
                trail
            }
            _ => Vec::new(),
        }
    }

    /// Notes how the person came to what `agent`'s desk is about to show, which is `to`, or a tab
    /// that [`Self::lead_to_tab`] names later.
    pub(crate) fn note_trail(&self, agent: &str, to: Option<Opened>, cx: &mut Context<Self>) {
        let trail = self.leaving.clone();
        self.desks
            .update(cx, |desks, _| desks.set_trail(agent, trail, to));
    }

    /// Ties the way back just noted to the tab `opening` ends in.
    pub(super) fn lead_to_tab(
        &self,
        agent: &str,
        opening: tokio::task::JoinHandle<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let agent = agent.to_owned();
        cx.spawn(async move |bench, cx| {
            let tab = opening.await.ok().flatten();
            let _ = bench.update(cx, |bench, cx| {
                bench.read_strips(cx);
                (bench.desks).update(cx, |desks, cx| desks.lead_to(&agent, tab, cx));
            });
        })
        .detach();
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
        let trail = self.desks.read(cx).trail_of(agent);
        let at = trail.iter().rposition(leads)?;
        Some((at, trail.get(at)?.clone()))
    }

    pub(crate) fn way_back(&self, agent: &str, cx: &App) -> Option<Spot> {
        self.way_back_at(agent, cx).map(|(_, spot)| spot)
    }

    /// Whether a Work led to what `agent`'s desk shows, straight or through its ask.
    pub(super) fn came_from_work(&self, agent: &str, cx: &App) -> bool {
        matches!(
            self.desks.read(cx).trail_of(agent).first(),
            Some(Spot::Work(_))
        )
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
        let mut trail = (self.desks)
            .update(cx, |desks, _| desks.trails.remove(agent))
            .map(|trail| trail.spots)
            .unwrap_or_default();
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
