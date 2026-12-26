//! The Swarm page: every agent on every host as a living map of who spawned whom, or on one wall,
//! under the brake, the spend and the spawn limits that hold them.

mod bar;
mod brake;
mod canvas;
mod model;
mod physics;
mod slot;
mod wall;

pub(crate) use bar::chip;

use std::cell::Cell;
use std::rc::Rc;

use crate::stage_screen::Screen;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, div, px, AnyElement, App, Context, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, StatefulInteractiveElement, Styled, Window,
};
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_calls::swarm_safety::{
    FreezeAllParams, QueuedSpawnParams, SwarmSafetyConfigParams, UnfreezeAllParams,
};
use sikemux_calls::worktree::SyncAllWorktreesParams;
use sikemux_view::swarm_safety::{SwarmAgentView, SwarmSafetyView};

use crate::agents::rows::AgentRow;
use crate::core::{Ask, ChatAsk, Target};
use crate::icons::Icon;
use crate::reads::Read;
use crate::theme::{Tokens, SPACE_1H, SPACE_2, SPACE_3, SPACE_3H, TEXT_SM, TEXT_XS};
use crate::toast;
use crate::ui::{self, Button, Segmented, Variant};
use crate::workbench::Workbench;

actions!(swarm_page, [Leave]);

const CONTEXT: &str = "SwarmPage";

pub fn install(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Leave, Some(CONTEXT))]);
}

/// What this window keeps of the Swarm page: what the core last said of the swarm, how it is
/// shown, and what is on its way to the core.
pub struct Page {
    pub view: Option<SwarmSafetyView>,
    /// The map, which the page opens on, in place of the wall.
    pub canvas: bool,
    /// The wall's bands are projects, not hosts.
    pub by_project: bool,
    /// Holds the keys while the page is in front, so Escape reaches it.
    pub focus: FocusHandle,
    pub map: canvas::Map,
    /// How many tiles the wall had room for across when it was last drawn.
    columns: Rc<Cell<u16>>,
    /// How many projects' checkouts are being brought up to their base now.
    syncing: usize,
    /// When Sync all was last pressed here, in Unix milliseconds: runs since then are said.
    synced_since: Option<u64>,
    /// The press of Freeze all being held, by its number.
    hold: Option<u64>,
    holds: u64,
    /// A freeze or a resume is on its way to the core.
    braking: bool,
    watching: bool,
}

impl Page {
    pub fn new(cx: &mut Context<Workbench>) -> Self {
        Self {
            view: None,
            canvas: true,
            by_project: false,
            focus: cx.focus_handle(),
            map: canvas::Map::default(),
            columns: Rc::new(Cell::new(4)),
            syncing: 0,
            synced_since: None,
            hold: None,
            holds: 0,
            braking: false,
            watching: false,
        }
    }
}

pub fn pane(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let page = &bench.swarm;
    let body = match &page.view {
        None => quiet(t!("Reading the swarm"), &t),
        Some(view) if view.agents.is_empty() && view.governor.queued_spawns.is_empty() => {
            ui::EmptyState::new(Icon::Agent, t!("No agents are open"))
                .why(t!(
                    "Every agent you start, on this host and the ones linked to it, shows here."
                ))
                .action(
                    ui::Button::new("swarm-new-agent", t!("New agent"), ui::Variant::Outline)
                        .on_click(cx.listener(|bench, _, window, cx| bench.new_chat(window, cx))),
                )
                .filling()
                .into_any_element()
        }
        Some(view) if page.canvas && view.agents.is_empty() => {
            ui::EmptyState::new(Icon::Agent, t!("Nothing running"))
                .why(t!("What waits in line starts when there is room."))
                .filling()
                .into_any_element()
        }
        Some(view) if page.canvas => canvas::map(bench, view, cx),
        Some(view) => wall::wall(bench, view, cx),
    };
    ui::pane(cx)
        .child(
            div()
                .key_context(CONTEXT)
                .track_focus(&page.focus)
                .on_action(
                    cx.listener(|bench, _: &Leave, window, cx| bench.leave_swarm_page(window, cx)),
                )
                .size_full()
                .flex()
                .flex_col()
                .child(header(bench, &t, cx))
                .children((page.view.as_ref()).map(|view| slot::slot(bench, view, cx)))
                .children((page.view.as_ref()).and_then(|view| notices(bench, view, &t, cx)))
                .child(body),
        )
        .into_any_element()
}

/// What both views need said over them: clashes, how Sync all went and, over the map, what waits
/// in line, which the wall keeps under each band.
fn notices(
    bench: &Workbench,
    view: &SwarmSafetyView,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let mut lines = wall::callouts(bench, view, t, cx);
    let queued: Vec<_> = view.governor.queued_spawns.iter().collect();
    if bench.swarm.canvas && !queued.is_empty() {
        lines.push(wall::queue(view, &queued, t, cx));
    }
    if lines.is_empty() {
        return None;
    }
    Some(
        div()
            .id("swarm-notices")
            .flex_none()
            .max_h(px(168.))
            .overflow_y_scroll()
            .px(SPACE_3H)
            .pb(SPACE_3)
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .children(lines)
            .into_any_element(),
    )
}

/// An agent's mark as the rail draws it: the chief's, else its face, else the mark of its CLI.
/// It is held still, since a page of faces moving would cost more than it says.
fn mark(agent: &SwarmAgentView, row: Option<&AgentRow>, size: f32, cx: &App) -> AnyElement {
    match (row, agent.is_chief) {
        (_, true) => ui::chief_mark(size),
        (Some(row), _) => ui::still_mark(&row.provider, row.face.as_ref(), row.group, size, cx),
        (None, _) => ui::mark(&agent.cli, size, cx),
    }
}

/// A line in the middle of the page while it has nothing to draw.
fn quiet(words: &'static str, t: &Tokens) -> AnyElement {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .items_center()
        .justify_center()
        .child(ui::text(words, TEXT_SM, FontWeight::MEDIUM).text_color(t.text_secondary))
        .into_any_element()
}

/// The page's head: Wall or Canvas, how the swarm stands, how it is grouped, and Sync all.
fn header(bench: &Workbench, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let page = &bench.swarm;
    let shows = Segmented::words(
        "swarm-shows",
        vec![(t!("Wall").into(), None), (t!("Canvas").into(), None)],
        usize::from(page.canvas),
    )
    .on_select(cx.listener(|bench, at: &usize, _, cx| {
        bench.swarm.canvas = *at == 1;
        bench.swarm.map.chosen = None;
        bench.parts.redraw_stage(cx);
    }));
    let grouping = match page.canvas {
        true if !page.map.many_hosts() => None,
        true => Some(
            Segmented::words(
                "swarm-map-grouping",
                vec![(t!("By host").into(), None), (t!("By lead").into(), None)],
                usize::from(page.map.by_lead),
            )
            .on_select(cx.listener(|bench, at: &usize, _, cx| {
                let page = &mut bench.swarm;
                if let Some(view) = &page.view {
                    page.map.regroup(*at == 1, view);
                }
                bench.parts.redraw_stage(cx);
            })),
        ),
        false => Some(
            Segmented::words(
                "swarm-wall-grouping",
                vec![(t!("Host").into(), None), (t!("Project").into(), None)],
                usize::from(page.by_project),
            )
            .on_select(cx.listener(|bench, at: &usize, _, cx| {
                bench.swarm.by_project = *at == 1;
                bench.parts.redraw_stage(cx);
            })),
        ),
    };
    div()
        .flex_none()
        .h(px(46.))
        .px(SPACE_3H)
        .flex()
        .items_center()
        .gap(SPACE_3)
        .child(ui::icon(Icon::Agent, 15.).text_color(t.accent))
        .child(shows)
        .children((page.view.as_ref()).map(|view| counts(view, t)))
        .child(div().flex_1())
        .children(grouping)
        .children((page.view.as_ref()).map(|view| sync_button(bench, view, t, cx)))
        .child(close_button(cx))
        .into_any_element()
}

fn close_button(cx: &mut Context<Workbench>) -> AnyElement {
    let keys = crate::keymap::hint(crate::workbench::actions::CloseTab::ID, cx)
        .map_or_else(|| "Esc".to_owned(), |keys| t!("Esc / {keys}", keys = keys));
    ui::IconButton::new(
        "swarm-close",
        Icon::Close,
        t!("Close Swarm ({close_keys})", close_keys = keys),
    )
    .on_click(cx.listener(|bench, _, window, cx| bench.leave_screen(window, cx)))
    .into_any_element()
}

/// How the swarm stands, in counts: "5 working · 1 needs you · 2 done · 1 in line".
fn counts(view: &SwarmSafetyView, t: &Tokens) -> AnyElement {
    let counts = model::counts(view);
    let said = [
        (counts.frozen, t!("frozen"), t.accent),
        (counts.working, t!("working"), t.live),
        (counts.needs_you, t!("need you"), t.warn),
        (counts.done, t!("done"), t.accent),
        (counts.in_line, t!("in line"), t.warn),
    ];
    let mut line = div().min_w_0().flex().items_center().gap(SPACE_1H);
    let mut first = true;
    for (count, word, tint) in said {
        if count == 0 {
            continue;
        }
        if !first {
            line =
                line.child(ui::text("·", TEXT_XS, FontWeight::NORMAL).text_color(t.text_disabled));
        }
        first = false;
        line = line
            .child(
                ui::text(count.to_string(), TEXT_XS, FontWeight::SEMIBOLD)
                    .font_features(crate::theme::tabular())
                    .text_color(tint),
            )
            .child(ui::text(word, TEXT_XS, FontWeight::NORMAL).text_color(t.text_secondary));
    }
    if first {
        line = line.child(
            ui::text(t!("Nothing running"), TEXT_XS, FontWeight::NORMAL)
                .text_color(t.text_tertiary),
        );
    }
    line.into_any_element()
}

/// The projects on this host whose agents work in checkouts of their own.
fn projects_with_checkouts(view: &SwarmSafetyView) -> Vec<String> {
    let mut projects: Vec<String> = (view.agents.iter())
        .filter(|agent| !agent.is_remote && agent.worktree.is_some())
        .map(|agent| agent.project.clone())
        .collect();
    projects.sort();
    projects.dedup();
    projects
}

/// Sync all, with how many checkouts it reaches and how many of them are snapshots.
fn sync_button(
    bench: &Workbench,
    view: &SwarmSafetyView,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let own = |agent: &&sikemux_view::swarm_safety::SwarmAgentView| agent.worktree.is_some();
    let checkouts = view.agents.iter().filter(own).count();
    let snapshots = (view.agents.iter())
        .filter(|agent| agent.worktree.as_ref().is_some_and(|tree| tree.is_snapshot))
        .count();
    let clashes = view.clashes.len();
    let syncing = bench.swarm.syncing > 0;
    let fact = match (checkouts, snapshots) {
        (0, _) => None,
        (checkouts, 0) => Some(t!("{count} checkouts", count = checkouts)),
        (checkouts, snapshots) => Some(t!(
            "{count} checkouts · {snapshots} snapshots",
            count = checkouts,
            snapshots = snapshots
        )),
    };
    let button = Button::new(
        "swarm-sync",
        match syncing {
            true => t!("Syncing"),
            false => t!("Sync all"),
        },
        Variant::Outline,
    )
    .sized(24., 9., TEXT_XS)
    .disabled(syncing || projects_with_checkouts(view).is_empty())
    .tooltip(t!(
        "Bring every agent's checkout up to its project's base branch. Snapshots of folders outside Git are left as they are."
    ))
    .map(|button| match syncing {
        true => button.lead(ui::working(11., t.text_tertiary)),
        false => button.icon(Icon::Refresh),
    })
    .on_click(cx.listener(|bench, _, _, cx| bench.sync_all(cx)));
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(clashes > 0, |row| {
            row.child(
                ui::text(
                    match clashes {
                        1 => t!("1 clash").to_owned(),
                        clashes => t!("{count} clashes", count = clashes),
                    },
                    TEXT_XS,
                    FontWeight::MEDIUM,
                )
                .text_color(t.danger),
            )
        })
        .children(fact.map(|fact| {
            ui::text(fact, TEXT_XS, FontWeight::NORMAL)
                .font_features(crate::theme::tabular())
                .text_color(t.text_tertiary)
        }))
        .child(button)
        .into_any_element()
}

impl Workbench {
    /// Shows the Swarm page in the stage's place, without a tab.
    pub fn open_swarm(&mut self, cx: &mut Context<Self>) {
        self.show_screen(Screen::Swarm, cx);
    }

    /// Opens the Swarm page, or closes it while it is shown.
    pub fn toggle_swarm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.swarm_in_front() {
            true => self.leave_screen(window, cx),
            false => self.open_swarm(cx),
        }
    }

    pub fn swarm_in_front(&self) -> bool {
        self.screen() == Some(Screen::Swarm)
    }

    /// Keeps the swarm watched while its page is in front and lets go of it once it is not:
    /// the core samples what each agent uses only while it is watched.
    pub fn watch_swarm(&mut self) {
        let wanted = self.swarm_in_front();
        if wanted == self.swarm.watching {
            return;
        }
        self.swarm.watching = wanted;
        let here = Target::here(&self.asks);
        match wanted {
            true => here.watch::<call::SwarmSafety>(Read::SwarmSafety, NoParams {}),
            false => here.unwatch(Read::SwarmSafety),
        }
    }

    /// Takes in what the core said of the swarm.
    pub(crate) fn swarm_read(&mut self, view: SwarmSafetyView, cx: &mut Context<Self>) {
        if self.swarm.view.as_ref() == Some(&view) {
            return;
        }
        self.swarm.map.heard(&view);
        self.swarm.view = Some(view);
        if self.swarm_in_front() {
            self.parts.redraw_stage(cx);
        }
    }

    /// What Escape does on the page: puts an agent's card away while one is up on the map, then
    /// closes the page.
    fn leave_swarm_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.swarm.map.chosen.take().is_some() {
            return self.parts.redraw_stage(cx);
        }
        self.leave_screen(window, cx);
    }

    /// Opens agent `id`'s chat, on the host it runs on.
    pub(crate) fn open_swarm_agent(&mut self, id: &str, cx: &mut Context<Self>) {
        match self.agent_by_id(id) {
            Some(row) => self.open_agent_at(id, row.place, cx),
            None => self.open_agent(id, cx),
        }
    }

    /// Stops the turn agent `id` is in, on the host it runs on.
    pub(crate) fn stop_swarm_agent(&mut self, id: &str) {
        let place = (self.agent_by_id(id)).map_or_else(|| self.place(), |row| row.place);
        Target::new(&self.asks, place).ask(Ask::Chat(ChatAsk::Cancel {
            agent: id.to_owned(),
        }));
    }

    /// Whether the swarm is frozen, as this host's core says on every view.
    pub(crate) fn swarm_frozen(&self) -> bool {
        (self.this_view())
            .and_then(|view| view.swarm_safety.as_ref())
            .is_some_and(|swarm| swarm.frozen)
    }

    /// Freezes the swarm when it runs, and resumes it when it is frozen.
    pub fn toggle_freeze(&mut self, cx: &mut Context<Self>) {
        match self.swarm_frozen() {
            true => self.resume_all(UnfreezeAllParams::default(), cx),
            false => self.freeze_all(cx),
        }
    }

    /// Stops every agent's turn on every host and holds new spawns until Resume all.
    pub fn freeze_all(&mut self, cx: &mut Context<Self>) {
        if self.swarm.braking {
            return;
        }
        self.swarm.braking = true;
        self.parts.redraw_stage(cx);
        let asked = Target::here(&self.asks)
            .request_typed::<call::FreezeAll>(Some(FreezeAllParams::default()));
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.swarm.braking = false;
                bench.parts.redraw_stage(cx);
                let note = match answer {
                    Ok(frozen) => {
                        let reached = (frozen.remote_hosts.iter()).filter(|h| h.error.is_none());
                        let hosts = 1 + reached.clone().count();
                        let stopped = frozen.stopped_agents
                            + reached.map(|host| host.stopped_agents).sum::<u32>();
                        toast::success(match (stopped, hosts) {
                            (0, _) => t!("Frozen: nothing was running").to_owned(),
                            (stopped, 1) => t!("Frozen: {count} agents stopped", count = stopped),
                            (stopped, hosts) => t!(
                                "Frozen: {count} agents stopped on {hosts} hosts",
                                count = stopped,
                                hosts = hosts
                            ),
                        })
                    }
                    Err(error) => {
                        toast::error(t!("Freeze all: {error}", error = error)).autohide(false)
                    }
                };
                bench.notify(note, cx);
            });
        })
        .detach();
    }

    /// Lifts the freeze, as `params` say of the hosts and the spend cap.
    pub fn resume_all(&mut self, params: UnfreezeAllParams, cx: &mut Context<Self>) {
        if self.swarm.braking {
            return;
        }
        self.swarm.braking = true;
        self.parts.redraw_stage(cx);
        let asked = Target::here(&self.asks).request_typed::<call::UnfreezeAll>(Some(params));
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.swarm.braking = false;
                bench.parts.redraw_stage(cx);
                match answer {
                    Ok(view) => {
                        bench.swarm_read(view, cx);
                        bench.notify(
                            toast::success(t!("Resumed: agents can work and spawn again")),
                            cx,
                        );
                    }
                    Err(error) => bench.notify(
                        toast::error(t!("Resume all: {error}", error = error)).autohide(false),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    /// Changes the swarm's limits: how many workers run at once, and where spend warns and
    /// pauses.
    pub(crate) fn set_swarm_limits(
        &mut self,
        params: SwarmSafetyConfigParams,
        cx: &mut Context<Self>,
    ) {
        let asked = Target::here(&self.asks).request_typed::<call::SetSwarmSafetyConfig>(params);
        self.report(asked, t!("Swarm limits"), Self::swarm_read, cx);
    }

    /// Starts the spawn `id` waiting in line now, past the limit that holds it.
    pub(crate) fn force_spawn(&mut self, id: String, cx: &mut Context<Self>) {
        let asked = Target::here(&self.asks)
            .request_typed::<call::ForceQueuedSpawn>(QueuedSpawnParams { id });
        self.report(asked, t!("Start now"), Self::swarm_read, cx);
    }

    /// Takes the spawn `id` out of the line; the agent that asked for it is told.
    pub(crate) fn cancel_spawn(&mut self, id: String, cx: &mut Context<Self>) {
        let asked = Target::here(&self.asks)
            .request_typed::<call::CancelQueuedSpawn>(QueuedSpawnParams { id });
        self.report(asked, t!("Cancel spawn"), Self::swarm_read, cx);
    }

    /// Brings every agent's checkout on this host up to its project's base branch, leaving
    /// those mid-turn or with changes not yet committed as they are.
    pub(crate) fn sync_all(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.swarm.view.as_ref() else {
            return;
        };
        let projects = projects_with_checkouts(view);
        if projects.is_empty() || self.swarm.syncing > 0 {
            return;
        }
        self.swarm.syncing = projects.len();
        self.swarm.synced_since = Some(ui::time::now_ms());
        self.parts.redraw_stage(cx);
        for project in projects {
            let asked = Target::here(&self.asks).request_typed::<call::SyncAllWorktrees>(
                SyncAllWorktreesParams {
                    project,
                    skip_dirty: true,
                    include_busy: false,
                    fetch: false,
                },
            );
            cx.spawn(async move |bench, cx| {
                let answer = asked.await;
                let _ = bench.update(cx, |bench, cx| {
                    bench.swarm.syncing = bench.swarm.syncing.saturating_sub(1);
                    bench.parts.redraw_stage(cx);
                    if let Err(error) = answer {
                        bench.notify(
                            toast::error(t!("Sync all: {error}", error = error)).autohide(false),
                            cx,
                        );
                    }
                });
            })
            .detach();
        }
    }
}
