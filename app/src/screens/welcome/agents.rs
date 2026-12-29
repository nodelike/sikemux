use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, AnyElement, App, Context, Div, Entity, FontWeight, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Role, SharedString, StatefulInteractiveElement,
    Styled,
};
use sikemux_view::agent_accounts::{CliStatus as AgentStatus, FREE_MODELS};

use super::layout::{
    dots_anchor, dots_seed, luminance_fit, sized_mark, tile_brand, Room, LABEL_LINE,
    LEAST_DENSITY_FIT, MARK_BOX, MARK_TO_NAME, TILES_ACROSS,
};
use super::nav::{choose, go, keep_press, keyed_tile, listed_agents, run_step, start_agent};
use super::running::{self, Going};
use super::{welcome_in, Stop, Welcome};
use crate::agents::setup::{Doing, Found};
use crate::theme::{self, Tokens};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

#[derive(Clone, Copy)]
struct Density {
    roomy: f32,
    compact: f32,
}

const DENSITY_READY: Density = Density {
    roomy: 0.62,
    compact: 0.62,
};
const DENSITY_INSTALLED: Density = Density {
    roomy: 0.42,
    compact: 0.42,
};
const DENSITY_SIGNED_OUT: Density = Density {
    roomy: 0.34,
    compact: 0.,
};
const DENSITY_MISSING: Density = Density {
    roomy: 0.26,
    compact: 0.,
};
const DENSITY_FAILED: Density = Density {
    roomy: 0.,
    compact: 0.,
};
const DENSITY_RUNNING: Density = Density {
    roomy: 0.42,
    compact: 0.42,
};

pub(super) struct TileState {
    word: &'static str,
    ink: Hsla,
    /// What its button says, and the command that runs when there is one.
    pub(super) action: Option<(&'static str, Option<String>)>,
    density: Density,
    running: bool,
    pub(super) sentence: String,
}

fn on_free_models(agent: &Found) -> bool {
    match &agent.status {
        AgentStatus::Missing => agent.free_models,
        AgentStatus::Ready { account } => account.as_deref() == Some(FREE_MODELS),
        _ => false,
    }
}

pub(super) fn tile_state(bench: &Workbench, agent: &Found, t: &Tokens) -> TileState {
    let label = &agent.label;
    let running = |word, sentence| TileState {
        word,
        ink: t.text_primary,
        action: None,
        density: DENSITY_RUNNING,
        running: true,
        sentence,
    };
    let going = running::going(bench).filter(|(kind, _)| *kind == agent.kind);
    match going.map(|(_, going)| going) {
        Some(Going::Installing) => {
            let word = match agent.status {
                AgentStatus::Broken { .. } => t!("Reinstalling…"),
                _ if running::signs_in(agent) => t!("Installing, sign-in comes next"),
                _ => t!("Installing…"),
            };
            return running(word, t!("Downloading {agent}…", agent = label));
        }
        Some(Going::OnPage) => {
            return running(
                t!("Continue in your browser"),
                t!("Sign in on the page that opened in your browser.").to_owned(),
            );
        }
        Some(Going::Asking) => {
            return running(
                t!("Waiting for sign-in…"),
                t!("Finish in the terminal below, or the browser if one opened.").to_owned(),
            );
        }
        None => {}
    }
    let next = running::next(bench, agent);
    if let Some(doing) = running::trouble(bench, agent) {
        let (word, sentence) = match doing {
            Doing::Installing => (
                t!("Install failed"),
                t!(
                    "{agent} did not install. Try again, or choose another agent.",
                    agent = label
                ),
            ),
            Doing::SigningIn => (
                t!("Sign-in did not finish"),
                t!("Sign-in did not finish. Try again, or choose another agent.").to_owned(),
            ),
        };
        return TileState {
            word,
            ink: t.warn,
            action: next.map(|(_, command)| (t!("Try again"), command)),
            density: DENSITY_FAILED,
            running: false,
            sentence,
        };
    }
    let (word, density, state) = match &agent.status {
        AgentStatus::Ready { account } if account.as_deref() == Some(FREE_MODELS) => (
            t!("Ready · free models"),
            DENSITY_READY,
            t!("{agent} is ready on its free models.", agent = label),
        ),
        AgentStatus::Ready { .. } => (
            t!("Ready"),
            DENSITY_READY,
            t!("{agent} is ready.", agent = label),
        ),
        AgentStatus::Unknown => (
            t!("Installed"),
            DENSITY_INSTALLED,
            t!("{agent} is installed.", agent = label),
        ),
        AgentStatus::Broken { .. } => (
            t!("Won't start"),
            DENSITY_FAILED,
            match next {
                Some(_) => t!(
                    "{agent} won't start. Reinstall it, or choose another agent.",
                    agent = label
                ),
                None => t!(
                    "{agent} won't start. Reinstall it yourself, then Check again.",
                    agent = label
                ),
            },
        ),
        AgentStatus::SignedOut { .. } => (
            t!("Signed out"),
            DENSITY_SIGNED_OUT,
            match next {
                Some(_) => t!("Signed out. Return opens {agent}'s sign-in.", agent = label),
                None => t!(
                    "Signed out. Sign in from inside {agent}, then Check again.",
                    agent = label
                ),
            },
        ),
        AgentStatus::Missing if agent.free_models => (
            t!("Not installed · free"),
            DENSITY_MISSING,
            match next {
                Some(_) => t!(
                    "Free with no account. Return installs {agent}.",
                    agent = label
                ),
                None => t!(
                    "Free with no account. Install {agent} yourself, then Check again.",
                    agent = label
                ),
            },
        ),
        AgentStatus::Missing => (
            t!("Not installed"),
            DENSITY_MISSING,
            match next {
                Some(_) => t!("Not installed. Return runs its installer.").to_owned(),
                None => t!(
                    "Not installed. Install {agent} yourself, then Check again.",
                    agent = label
                ),
            },
        ),
    };
    TileState {
        word,
        ink: match &agent.status {
            AgentStatus::Ready { .. } | AgentStatus::Unknown => t.live,
            AgentStatus::Broken { .. } => t.warn,
            _ => t.text_secondary,
        },
        action: next,
        density,
        running: false,
        sentence: state,
    }
}

/// The line round a tile.
#[derive(Clone, Copy, PartialEq)]
enum Marked {
    No,
    /// It starts the first chat.
    Chosen,
    /// The arrow keys are on it.
    Keyed,
}

/// The least height that keeps a tile's mark clear of its two lines.
fn least_height(room: Room) -> f32 {
    let labels = (room.fit(30., 16.) + room.fit(17., 13.)) * LABEL_LINE;
    room.fit(40., 10.) * 2. + labels + MARK_TO_NAME + room.fit(40., 20.) * MARK_BOX
}

#[allow(clippy::too_many_arguments)]
fn agent_tile(
    bench: &Workbench,
    agent: &Found,
    at: usize,
    marked: Marked,
    room: Room,
    size: (f32, f32),
    spans: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let welcome_fade = welcome_in(bench).map_or(1., |welcome| welcome.fade.get());
    let state = tile_state(bench, agent, &t);
    let going_here = running::going(bench)
        .filter(|(kind, _)| *kind == agent.kind)
        .map(|(_, going)| going);
    let brand = tile_brand(&agent.kind, cx);
    let busy = running::busy(bench);
    let (edge, left) = (room.fit(40., 10.), room.fit(44., 14.));
    let (name_size, word_size) = (room.fit(30., 16.), room.fit(17., 13.));
    let note = on_free_models(agent).then(|| t!("Free models may keep your prompts"));
    let note_size = room.fit(14., 11.);
    let labels = (name_size + word_size + note.map_or(0., |_| note_size)) * LABEL_LINE;
    let target = room
        .fit(46., 28.)
        .min((size.1 - edge * 2. - labels - MARK_TO_NAME) / MARK_BOX);
    let (slot, slot_width, slot_height) = sized_mark(&agent.kind, target, cx);
    let widest = (agent.label.chars().count() as f32 * name_size)
        .max(state.word.chars().count() as f32 * word_size)
        * 0.56;
    let pill_size = room.fit(15., 12.);
    let pill_label = state.action.as_ref().map(|(label, _)| *label);
    let fit = luminance_fit(brand);
    let density = room.pick(state.density.roomy, state.density.compact);
    let field = density * fit.clamp(LEAST_DENSITY_FIT, 1.25);
    let dots = ui::grain::WallDots {
        colour: brand,
        density: field,
        opacity: match agent.status {
            AgentStatus::Ready { .. } => 0.74,
            AgentStatus::Unknown => 0.6,
            AgentStatus::SignedOut { .. } => 0.5,
            _ => 0.44,
        } * fit.min(1.)
            * welcome_fade,
        seed: dots_seed(&agent.kind),
        feather: room.fit(48., 30.),
        anchor: dots_anchor(&agent.kind),
        mark_right: left + slot_width,
        mark_bottom: edge + slot_height,
        label_right: left + widest,
        label_height: edge + labels,
        pill_width: if spans {
            0.
        } else if state.running && running::asks_code(bench) {
            size.0 - left - slot_width
        } else if state.running {
            room.fit(36., 10.) + room.fit(200., 170.)
        } else {
            pill_label.map_or(0., |label| {
                room.fit(36., 10.) + label.len() as f32 * pill_size * 0.6 + room.fit(28., 20.)
            })
        },
        pill_bottom: match state.running || pill_label.is_some() {
            true => room.fit(36., 8.) + room.fit(34., 26.),
            false => 0.,
        },
        running: state.running,
    };
    let said = match note {
        Some(note) => format!("{}, {}, {note}", agent.label, state.word),
        None => format!("{}, {}", agent.label, state.word),
    };
    let screen_reader = match pill_label {
        Some(label) => format!("{said}, {label}"),
        None => said,
    };
    let pill = state.action.map(|(label, _)| {
        let this = this.clone();
        ui::Button::new(
            SharedString::from(format!("welcome-step-{}", agent.kind)),
            label,
            ui::Variant::Outline,
        )
        .solid(t.text_primary.opacity(0.09), t.text_primary.opacity(0.14))
        .sized(room.fit(34., 26.), room.fit(14., 10.), pill_size)
        .disabled(busy)
        .on_click(move |_, window, cx| {
            this.update(cx, |bench, cx| {
                go(bench, Stop::Row(at), window, cx);
                run_step(bench, at, cx);
            })
        })
    });
    let controls = running::controls(bench, agent, room, this, cx);
    let corner = (pill.is_some() || !controls.is_empty()).then(|| {
        div()
            .absolute()
            .top(px(room.fit(36., 8.)))
            .right(px(room.fit(36., 10.)))
            .max_w(px(size.0 - left - slot_width - room.fit(36., 10.) - 12.))
            .min_h(px(room.fit(34., 26.)))
            .flex()
            .when(!running::asks_code(bench), Styled::flex_wrap)
            .items_center()
            .justify_end()
            .gap_x(px(room.fit(14., 10.)))
            .gap_y(px(2.))
            .children(controls)
            .children(pill)
    });
    let spins = state.running && going_here != Some(Going::Installing);
    let bar = (going_here == Some(Going::Installing)).then(|| {
        let width = if spans { room.pane_width() } else { size.0 };
        div()
            .absolute()
            .left_0()
            .bottom_0()
            .child(ui::sign_in::sliding_bar("welcome-install", width, cx))
    });
    let picked = this.clone();
    div()
        .id(SharedString::from(format!("welcome-agent-{}", agent.kind)))
        .role(Role::Button)
        .aria_label(SharedString::from(screen_reader))
        .test_support()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .flex()
        .flex_col()
        .justify_between()
        .pt(px(edge))
        .pb(px(edge))
        .pl(px(left))
        .pr(px(edge))
        .bg(t.surface_sunken)
        .on_mouse_down(MouseButton::Left, keep_press)
        .clicks(move |_, window, cx| {
            picked.update(cx, |bench, cx| {
                go(bench, Stop::Row(at), window, cx);
                choose(bench, at, cx);
            })
        })
        .children((field > 0.).then(|| {
            ui::grain::wall_dots(dots, cx)
                .absolute()
                .top_0()
                .left_0()
                .w(px(size.0))
                .h_full()
        }))
        .child(slot)
        .child(
            div()
                .relative()
                .child(
                    div()
                        .text_size(theme::ui_text(name_size))
                        .font_weight(FontWeight::SEMIBOLD)
                        .letter_spacing(-0.02)
                        .line_height(relative(LABEL_LINE))
                        .whitespace_nowrap()
                        .text_color(t.text_primary)
                        .child(agent.label.clone()),
                )
                .child(
                    div()
                        .mt(px(room.fit(3., 1.)))
                        .text_size(theme::ui_text(word_size))
                        .line_height(relative(LABEL_LINE))
                        .whitespace_nowrap()
                        .text_color(state.ink)
                        .flex()
                        .items_center()
                        .gap(px(room.fit(8., 6.)))
                        .children(spins.then(|| ui::sign_in::spinner("welcome-signing-in", cx)))
                        .child(state.word),
                )
                .children(note.map(|note| {
                    div()
                        .text_size(theme::ui_text(note_size))
                        .line_height(relative(LABEL_LINE))
                        .whitespace_nowrap()
                        .text_color(t.text_secondary)
                        .child(note)
                })),
        )
        .children(corner)
        .children(bar)
        .when(marked != Marked::No, |tile| {
            tile.child(
                div()
                    .absolute()
                    .inset_0()
                    .border_2()
                    .border_color(match marked {
                        Marked::Keyed => t.border_selected,
                        _ => t.accent,
                    }),
            )
        })
        .into_any_element()
}

fn agents_grid(
    bench: &Workbench,
    welcome: &Welcome,
    keyboard: bool,
    room: Room,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let listed = listed_agents(bench);
    let keyed = keyed_tile(bench, welcome)
        .map(|(row, _)| row)
        .filter(|_| keyboard);
    let row_count = listed.len().div_ceil(TILES_ACROSS).max(1);
    let chosen = start_agent(bench).map(|agent| agent.kind.clone());
    let size = (
        (room.pane_width() - 1.) / TILES_ACROSS as f32,
        ((room.height - (row_count - 1) as f32) / row_count as f32).max(least_height(room)),
    );
    let mut grid = div()
        .id("welcome-agents")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&welcome.scroll)
        .flex()
        .flex_col()
        .gap(px(1.))
        .bg(t.border);
    if listed.is_empty() {
        let looking =
            bench.agent_setup.found.is_none().then(|| {
                ui::shimmer::shimmer("welcome-agents-looking", t!("Looking on your PATH…"))
            });
        return grid
            .child(
                div()
                    .flex_1()
                    .bg(t.surface_sunken)
                    .flex()
                    .items_center()
                    .pl(px(room.list_edge()))
                    .text_size(theme::ui_text(room.fit(16., 13.)))
                    .children(looking),
            )
            .into_any_element();
    }
    for (row, agents) in listed.chunks(TILES_ACROSS).enumerate() {
        let spans = agents.len() < TILES_ACROSS;
        let tiles: Vec<AnyElement> = agents
            .iter()
            .enumerate()
            .map(|(column, agent)| {
                let at = row * TILES_ACROSS + column;
                agent_tile(
                    bench,
                    agent,
                    at,
                    match (keyed == Some(at), chosen.as_ref() == Some(&agent.kind)) {
                        (true, _) => Marked::Keyed,
                        (false, true) => Marked::Chosen,
                        (false, false) => Marked::No,
                    },
                    room,
                    size,
                    spans,
                    this,
                    cx,
                )
            })
            .collect();
        let strip = (agents.iter()).find_map(|agent| running::strip(bench, agent, room, this, cx));
        grid = grid.child(
            div()
                .flex_1()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_1()
                        .min_h(px(least_height(room)))
                        .flex()
                        .gap(px(1.))
                        .children(tiles),
                )
                .children(strip),
        );
    }
    grid.into_any_element()
}

pub(super) fn agents_pane(
    bench: &Workbench,
    welcome: &Welcome,
    keyboard: bool,
    room: Room,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(agents_grid(bench, welcome, keyboard, room, this, cx))
}
