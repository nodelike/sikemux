//! The Devices page: every host on the account at a glance, one host's detail floating over
//! them, and the phones and browsers paired here.

mod board;
mod chart;
mod detail;
mod devices;
mod diagnosis;
pub mod glance;
pub mod model;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    actions, div, px, AnyElement, App, AppContext, Context, Entity, FocusHandle, Hsla, Image,
    ImageFormat, InteractiveElement, IntoElement, KeyBinding, ParentElement,
    StatefulInteractiveElement, Styled, Subscription, Window,
};
use sikemux_calls::call;
use sikemux_calls::host_stats::AppIconParams;
use sikemux_view::host_stats::{HostStats, HostStatsParams, StatsSpan};
use sikemux_view::layout::{OpenTab, PaneKind};

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::reads::Read;
use crate::theme::Tokens;
use crate::ui;
use crate::workbench::{actions, Workbench};

actions!(hosts_page, [Leave]);

const CONTEXT: &str = "HostsPage";

pub fn install(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Leave, Some(CONTEXT))]);
}

/// What this window keeps of the Hosts page while it is open: which host is chosen, how the
/// hosts are laid out and narrowed, and what is watched for it.
pub struct Page {
    pub chosen: Option<String>,
    pub table: bool,
    pub needs_you: bool,
    pub span: StatsSpan,
    pub search: Entity<InputState>,
    /// Holds the keys while the page is in front, so Escape reaches it.
    pub focus: FocusHandle,
    pub top_open: bool,
    pub top_by_memory: bool,
    pub history_open: bool,
    /// The host picker's glance while it is open, drawn again when its host's stats change.
    pub glance: Vec<gpui_kit::WeakEntity<glance::Glance>>,
    /// The people whose agents are folded away in the detail, by name.
    pub folded: HashSet<String>,
    /// Each app's icon by its key, empty while it is asked for or where it has none.
    pub app_icons: HashMap<String, Option<Arc<Image>>>,
    /// The cores watched for the page, each with the span asked of it.
    watching: Vec<(Place, StatsSpan)>,
    _typing: Subscription,
}

impl Page {
    pub fn new(window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("Search hosts, agents and devices"))
        });
        let typing = cx.subscribe(&search, |bench, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                bench.parts.redraw_stage(cx);
            }
        });
        Self {
            chosen: None,
            table: true,
            needs_you: false,
            span: StatsSpan::Hour,
            search,
            focus: cx.focus_handle(),
            top_open: false,
            top_by_memory: false,
            history_open: false,
            glance: Vec::new(),
            folded: HashSet::new(),
            app_icons: HashMap::new(),
            watching: Vec::new(),
            _typing: typing,
        }
    }
}

pub fn pane(
    bench: &Workbench,
    _target: &str,
    _window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    if bench.agent_setup.found.is_none()
        && !bench.agent_setup.checking
        && bench.agent_setup.load_error.is_none()
    {
        let this = cx.entity();
        cx.defer(move |cx| {
            this.update(cx, |bench, cx| {
                if bench.agent_setup.found.is_none()
                    && !bench.agent_setup.checking
                    && bench.agent_setup.load_error.is_none()
                {
                    crate::agents::setup::read(bench, cx);
                }
            });
        });
    }
    let listed = model::hosts(bench);
    let chosen = chosen_key(bench, &listed);
    let host = listed
        .iter()
        .find(|host| Some(&host.key) == chosen.as_ref());
    let detail = host.map(|host| detail::detail(bench, host, &listed, cx));
    let board = board::board(bench, &listed, chosen.as_deref(), cx);
    let close_keys = crate::keymap::hint(actions::CloseTab::ID, cx)
        .map_or_else(|| "Esc".to_owned(), |keys| t!("Esc / {keys}", keys = keys));
    let close = ui::IconButton::new(
        "hosts-close",
        Icon::Close,
        t!("Close Devices ({close_keys})", close_keys = close_keys),
    )
    .on_click(cx.listener(|bench, _, _, _| bench.close_hosts_page()));
    ui::pane(cx)
        .child(
            div()
                .key_context(CONTEXT)
                .track_focus(&bench.hosts_page.focus)
                .on_action(
                    cx.listener(|bench, _: &Leave, window, cx| bench.leave_hosts_page(window, cx)),
                )
                .size_full()
                .relative()
                .flex()
                .flex_col()
                .child(board.controls)
                .child(
                    div()
                        .id("hosts-board")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(board.body),
                )
                .child(div().absolute().top(px(12.)).right(px(12.)).child(close))
                .children(
                    detail.map(|detail| ui::floating_panel("hosts-detail", cx).child(detail)),
                ),
        )
        .into_any_element()
}

/// The host whose detail shows: the one the person chose, while it is still listed.
fn chosen_key(bench: &Workbench, listed: &[model::Listed]) -> Option<String> {
    bench
        .hosts_page
        .chosen
        .clone()
        .filter(|key| listed.iter().any(|host| &host.key == key))
}

impl Workbench {
    fn close_on_page(&mut self, cx: &mut Context<Self>) {
        self.hosts_page.chosen = None;
        self.watch_hosts_page();
        self.parts.redraw_stage(cx);
    }

    /// Opens the Hosts page in the strip in front, on `host`'s detail when one is named: this
    /// host by "this" or its own core key, another by its core key.
    pub fn open_hosts(&mut self, host: Option<String>) {
        if let Some(host) = host {
            self.hosts_page.chosen = Some(model::page_key(self, &host));
        }
        if let Some(strip) = self.strip() {
            self.open_in_front(OpenTab::new(strip.at(), PaneKind::Hosts, ""));
        }
        self.watch_hosts_page();
    }

    /// Closes the page in front: its tab, or its pane alone where it sits beside others.
    fn close_hosts_page(&self) {
        let (Some(strip), Some(tab)) = (self.strip(), self.tab()) else {
            return;
        };
        let views: Vec<_> = crate::panes::views(&tab.pane).collect();
        let Some(page) = views.iter().find(|view| view.kind == PaneKind::Hosts) else {
            return;
        };
        match views.len() {
            1 => self.close_tabs(&strip, std::slice::from_ref(&tab.id)),
            _ => self.close_pane(&self.target(), &strip, &tab.id, page.id),
        }
    }

    /// What Escape does on the page: closes the host's detail while one floats, then empties
    /// the search, then closes the page.
    fn leave_hosts_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if chosen_key(self, &model::hosts(self)).is_some() {
            return self.close_on_page(cx);
        }
        let search = self.hosts_page.search.clone();
        if search.read(cx).value().is_empty() {
            return self.close_hosts_page();
        }
        search.update(cx, |search, cx| search.set_value("", window, cx));
        self.parts.redraw_stage(cx);
    }

    pub fn hosts_page_in_front(&self) -> bool {
        self.hosts_page_target().is_some()
    }

    /// The host the Hosts page in front was opened on, "" for none, while the tab in front
    /// shows the page, alone or beside other panes.
    fn hosts_page_target(&self) -> Option<String> {
        let tab = self.tab()?;
        crate::panes::views(&tab.pane)
            .find(|view| view.kind == PaneKind::Hosts)
            .map(|view| view.target.to_owned())
    }

    /// Keeps every host the page lists watched while it is in front, the chosen one over the
    /// span picked and the rest for now alone, and lets go of them all once it is not. The
    /// core samples what its processes use only while it is watched, so the watch stays this
    /// tight.
    pub fn watch_hosts_page(&mut self) {
        let glancing = !self.hosts_page.glance.is_empty();
        let wanted: Vec<(Place, StatsSpan)> = match self.hosts_page_target() {
            None if glancing => {
                let place = self.place();
                (model::hosts(self).iter())
                    .filter(|host| host.place == place && host.online())
                    .map(|host| (host.place.clone(), StatsSpan::Minutes15))
                    .collect()
            }
            Some(_) => {
                let listed = model::hosts(self);
                let chosen = chosen_key(self, &listed);
                (listed.iter())
                    .filter(|host| host.online())
                    .map(|host| {
                        let span = match Some(&host.key) == chosen.as_ref() {
                            true => self.hosts_page.span,
                            false => StatsSpan::Now,
                        };
                        (host.place.clone(), span)
                    })
                    .collect()
            }
            None => Vec::new(),
        };
        let watching = std::mem::take(&mut self.hosts_page.watching);
        for (place, _) in &watching {
            if !wanted.iter().any(|(kept, _)| kept == place) {
                Target::new(&self.asks, place.clone()).unwatch(Read::HostStats);
            }
        }
        for (place, span) in &wanted {
            if !watching.contains(&(place.clone(), *span)) {
                Target::new(&self.asks, place.clone())
                    .watch::<call::HostStats>(Read::HostStats, HostStatsParams { span: *span });
            }
        }
        self.hosts_page.watching = wanted;
    }

    /// Takes in what a core said of its host for the page.
    pub(crate) fn host_stats_read(
        &mut self,
        place: Place,
        stats: HostStats,
        cx: &mut Context<Self>,
    ) {
        let feed = self.feeds.at_mut(&place);
        feed.stats_at = Some(crate::ui::time::now_ms());
        feed.stats_seen = Some(std::time::Instant::now());
        if feed.stats.as_ref() == Some(&stats) {
            self.redraw_once_stale(cx);
            return;
        }
        let apps: Vec<String> = (stats.top.iter())
            .filter_map(|process| process.app.clone())
            .filter(|app| !self.hosts_page.app_icons.contains_key(app))
            .collect();
        feed.stats = Some(stats);
        self.redraw_once_stale(cx);
        for app in apps {
            self.ask_app_icon(&place, app, cx);
        }
        if self.hosts_page_in_front() {
            self.parts.redraw_stage(cx);
        }
        self.redraw_glance(cx);
    }

    /// Draws the page again just after numbers received now stop counting as current, so a
    /// host that goes quiet shows "as of" without waiting for something else to redraw.
    fn redraw_once_stale(&self, cx: &mut Context<Self>) {
        let stale_after = crate::hosts::STATS_FRESH + std::time::Duration::from_millis(500);
        cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(stale_after).await;
            let _ = bench.update(cx, |bench, cx| {
                if bench.hosts_page_in_front() {
                    bench.parts.redraw_stage(cx);
                }
            });
        })
        .detach();
    }

    fn redraw_glance(&self, cx: &mut Context<Self>) {
        for glance in self
            .hosts_page
            .glance
            .iter()
            .filter_map(|glance| glance.upgrade())
        {
            glance.update(cx, |_, cx| cx.notify());
        }
    }

    fn ask_app_icon(&mut self, place: &Place, app: String, cx: &mut Context<Self>) {
        self.hosts_page.app_icons.insert(app.clone(), None);
        let asked = Target::new(&self.asks, place.clone())
            .request_typed::<call::AppIcon>(AppIconParams { app: app.clone() });
        cx.spawn(async move |bench, cx| {
            use base64::Engine;
            let Some(png) = (asked.await.ok().flatten())
                .and_then(|png| base64::engine::general_purpose::STANDARD.decode(png).ok())
            else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                let icon = Arc::new(Image::from_bytes(ImageFormat::Png, png));
                bench.hosts_page.app_icons.insert(app, Some(icon));
                if bench.hosts_page_in_front() {
                    bench.parts.redraw_stage(cx);
                }
                bench.redraw_glance(cx);
            });
        })
        .detach();
    }

    fn choose_on_page(&mut self, key: String, cx: &mut Context<Self>) {
        let again = self.hosts_page.chosen.as_ref() == Some(&key);
        self.hosts_page.chosen = (!again).then_some(key);
        self.hosts_page.top_open = false;
        self.watch_hosts_page();
        self.parts.redraw_stage(cx);
    }
}

/// What a card or panel is filled with: a step up from the page, see-through where it is.
fn card(t: &Tokens) -> Hsla {
    t.surface_raised.opacity(0.55)
}

/// The hairline between parts of a card.
fn hair(t: &Tokens) -> Hsla {
    t.border.opacity(0.7)
}

/// The ink, faint, as a tile's ground or a meter's unlit ticks.
fn ink(t: &Tokens, share: f32) -> Hsla {
    t.text_primary.opacity(share)
}

/// `tint` washed over the card, as an alert's ground.
fn wash(tint: Hsla, t: &Tokens, share: f32) -> Hsla {
    crate::see_through::mix_on_tier(tint, t.surface_raised, share).opacity(0.55)
}
