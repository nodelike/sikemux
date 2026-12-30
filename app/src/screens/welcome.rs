//! First-run setup: join a team or start on this host, then agents and projects.

mod agents;
mod layout;
mod naming;
mod nav;
mod poster;
mod projects;
mod running;
mod start;
mod team;

pub use nav::{opened, take_keys};
pub use running::strip_room;
pub use team::signed_in;

use std::cell::Cell;
use std::path::Path;
use std::time::Instant;

use gpui_kit::component::input::InputState;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, div, px, AnyElement, App, Context, Entity, FocusHandle, InteractiveElement,
    IntoElement, KeyBinding, MouseButton, ParentElement, ScrollHandle, Styled, Subscription,
    Window, WindowControlArea,
};
use sikemux_calls::new_project::NewProjectParams;
use sikemux_view::sessions::FoundProject;

use self::agents::agents_pane;
use self::layout::{ease_out, progress, Room, APPEAR_MILLIS, RESOLVE_MILLIS, STEP_MILLIS};
use self::naming::naming_pane;
use self::nav::{key_down, step, step_row};
use self::poster::{agents_poster, poster, privacy, projects_poster, start_poster, team_poster};
use self::projects::projects_pane;
use self::running::Work;
use self::start::start_pane;
use self::team::team_pane;
use crate::new_project::Making;
use crate::screens::experience::Experience;
use crate::theme::{self, Tokens};
use crate::ui;
use crate::ui::path::{this_home, tilde};
use crate::workbench::Workbench;

#[derive(Clone, Copy)]
enum Beat {
    Resolving(Instant),
    Done,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Start,
    Team,
    Agents,
    Projects,
}

#[derive(Clone, Copy, PartialEq)]
enum Stop {
    Row(usize),
    Field,
    Browse,
    /// On to naming a new project, and back to the folders found.
    Fresh,
    List,
    Name,
    Attach,
    Code,
    Repos,
    Folder,
    Local,
    Back,
    Recheck,
    Share,
}

struct Candidate {
    name: String,
    path: String,
    shown: String,
    ago: Option<String>,
    chats: u32,
    ticked: bool,
}

impl Candidate {
    fn found(project: FoundProject, home: Option<&str>) -> Self {
        Self {
            shown: tilde(&project.path, home),
            ago: Some(ui::time::ago(project.active_ms)),
            chats: project.chats,
            name: project.name,
            path: project.path,
            ticked: project.suggested,
        }
    }

    fn chosen_by_hand(path: String, home: Option<&str>) -> Self {
        Self {
            name: Path::new(&path)
                .file_name()
                .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned()),
            shown: tilde(&path, home),
            ago: None,
            chats: 0,
            path,
            ticked: true,
        }
    }
}

pub struct Welcome {
    root: FocusHandle,
    required: bool,
    stage: Stage,
    at: Option<Stop>,
    git_missing: bool,
    wsl_agents: Vec<String>,
    rows: Vec<Candidate>,
    looking: bool,
    partial: bool,
    path: Option<Entity<InputState>>,
    error: Option<String>,
    open_error: Option<String>,
    agent: Option<String>,
    chosen: Option<String>,
    work: Work,
    /// The project to start from its name, and whether it was asked for over the folders found.
    making: Option<Making>,
    fresh: bool,
    /// One already made, whose chat did not start, and what it was made from.
    made: Option<(String, NewProjectParams)>,
    opening: bool,
    was_busy: bool,
    scan_failed: bool,
    filter: String,
    beat: Beat,
    stage_at: Instant,
    /// Step fade progress passed explicitly to the dither shader, which paints outside element opacity.
    fade: Cell<f32>,
    scroll: ScrollHandle,
    /// Whether the person is joining a team rather than bringing folders.
    team: bool,
    /// A sign-in went through and its projects are not shown yet.
    signed_in: bool,
    joining: bool,
    join_failed: bool,
    /// Names of the organizations that would not show the person their projects.
    refused: Vec<String>,
    /// The team project to open.
    joined: Option<String>,
    /// The step this opened on, which has nothing before it.
    first: Stage,
    _typing: Option<Subscription>,
    _naming: Option<Subscription>,
    _activation: Option<Subscription>,
}

impl Welcome {
    pub fn new(required: bool, signed_in: bool, cx: &mut Context<Workbench>) -> Self {
        let first = match signed_in && !required {
            true => Stage::Agents,
            false => Stage::Start,
        };
        Self {
            root: cx.focus_handle(),
            required,
            stage: first,
            at: None,
            git_missing: false,
            wsl_agents: Vec::new(),
            rows: Vec::new(),
            looking: true,
            partial: false,
            path: None,
            error: None,
            open_error: None,
            agent: None,
            chosen: None,
            work: Work::default(),
            making: None,
            fresh: false,
            made: None,
            opening: false,
            was_busy: false,
            scan_failed: false,
            filter: String::new(),
            beat: Beat::Resolving(Instant::now()),
            stage_at: Instant::now(),
            fade: Cell::new(1.),
            scroll: ScrollHandle::new(),
            team: false,
            signed_in: false,
            joining: false,
            join_failed: false,
            refused: Vec::new(),
            joined: None,
            first,
            _typing: None,
            _naming: None,
            _activation: None,
        }
    }

    /// Whether the last page names a project rather than listing the folders found.
    fn names(&self) -> bool {
        self.fresh || (self.rows.is_empty() && !self.looking)
    }

    fn ticked(&self) -> impl Iterator<Item = &Candidate> {
        self.rows.iter().filter(|row| row.ticked)
    }

    fn take_folder(&mut self, path: String) {
        let path = match path.trim_end_matches('/') {
            "" => path,
            trimmed => trimmed.to_owned(),
        };
        let at = match self
            .rows
            .iter_mut()
            .enumerate()
            .find(|(_, row)| row.path == path)
        {
            Some((at, row)) => {
                row.ticked = true;
                at
            }
            None => {
                let row = Candidate::chosen_by_hand(path, this_home().as_deref());
                self.rows.insert(0, row);
                0
            }
        };
        self.scroll.scroll_to_item(at);
    }
}

fn welcome_of(bench: &mut Workbench) -> Option<&mut Welcome> {
    match bench.overlays.experience.as_mut()? {
        Experience::Welcome(welcome) => Some(welcome),
        _ => None,
    }
}

fn welcome_in(bench: &Workbench) -> Option<&Welcome> {
    match bench.overlays.experience.as_ref()? {
        Experience::Welcome(welcome) => Some(welcome),
        _ => None,
    }
}

/// Whether the first run is up, which draws installs and sign-ins in its own tiles.
pub fn is_up(bench: &Workbench) -> bool {
    welcome_in(bench).is_some()
}

/// The project being named on the last page.
pub fn making(bench: &mut Workbench) -> Option<&mut Making> {
    welcome_of(bench)?.making.as_mut()
}

fn redraw(bench: &Workbench, cx: &mut Context<Workbench>) {
    bench.parts.redraw(&bench.parts.over, cx);
    cx.notify();
}

actions!(welcome, [Next, Previous, RowDown, RowUp]);

pub fn install(cx: &mut App) {
    let keys = Some("Onboarding && !Terminal");
    cx.bind_keys([
        KeyBinding::new("tab", Next, keys),
        KeyBinding::new("right", Next, keys),
        KeyBinding::new("shift-tab", Previous, keys),
        KeyBinding::new("left", Previous, keys),
        KeyBinding::new("down", RowDown, keys),
        KeyBinding::new("up", RowUp, keys),
    ]);
    cx.bind_keys([KeyBinding::new(
        "shift-tab",
        Previous,
        Some("Onboarding > Terminal"),
    )]);
    let field = Some("Onboarding > Input");
    cx.bind_keys([
        KeyBinding::new("tab", Next, field),
        KeyBinding::new("down", Next, field),
        KeyBinding::new("shift-tab", Previous, field),
        KeyBinding::new("up", Previous, field),
    ]);
}

pub fn render(
    bench: &Workbench,
    this: &Entity<Workbench>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let Some(welcome) = welcome_in(bench) else {
        return div().into_any_element();
    };
    let t = Tokens::get(cx).clone();
    let room = Room::of(window);
    let lit = welcome
        .root
        .is_focused(window)
        .then_some(welcome.at)
        .flatten();
    let (resolved, appeared) = match welcome.beat {
        Beat::Resolving(since) => {
            let spent = progress(since, RESOLVE_MILLIS + APPEAR_MILLIS, window, cx)
                * (RESOLVE_MILLIS + APPEAR_MILLIS) as f32;
            (
                ease_out((spent / RESOLVE_MILLIS as f32).min(1.)),
                ((spent - RESOLVE_MILLIS as f32) / APPEAR_MILLIS as f32).clamp(0., 1.),
            )
        }
        Beat::Done => (1., 1.),
    };
    let step_fade = progress(welcome.stage_at, STEP_MILLIS, window, cx).min(ease_out(appeared));
    welcome.fade.set(step_fade);
    let keyboard = welcome.root.is_focused(window) && window.last_input_was_keyboard();
    let (left, pane) = match welcome.stage {
        Stage::Start => (
            start_poster(room, &t),
            start_pane(welcome, lit, keyboard, room, this, cx),
        ),
        Stage::Team => (
            team_poster(bench, welcome, lit, room, this, &t),
            team_pane(bench, welcome, room, this, cx),
        ),
        Stage::Agents => (
            agents_poster(bench, welcome, lit, keyboard, room, this, cx),
            agents_pane(bench, welcome, keyboard, room, this, cx),
        ),
        Stage::Projects if welcome.names() => (
            projects_poster(welcome, lit, room, this, &t),
            naming_pane(welcome, lit, room, this, cx),
        ),
        Stage::Projects => (
            projects_poster(welcome, lit, room, this, &t),
            projects_pane(welcome, lit, room, this, cx),
        ),
    };
    let shares = bench.preferences().share_usage_data;
    let sharing = privacy(shares, welcome.stage, lit, room, this, &t);
    let keys = this.clone();
    let next = this.clone();
    let previous = this.clone();
    let row_down = this.clone();
    let row_up = this.clone();
    div()
        .id("welcome")
        .key_context("Modal Onboarding")
        .track_focus(&welcome.root)
        .on_action(move |_: &Next, window, cx| {
            next.update(cx, |bench, cx| step(bench, true, window, cx))
        })
        .on_action(move |_: &Previous, window, cx| {
            previous.update(cx, |bench, cx| step(bench, false, window, cx))
        })
        .on_action(move |_: &RowDown, window, cx| {
            row_down.update(cx, |bench, cx| step_row(bench, true, window, cx))
        })
        .on_action(move |_: &RowUp, window, cx| {
            row_up.update(cx, |bench, cx| step_row(bench, false, window, cx))
        })
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(t.surface_sunken)
        .occlude()
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            // GPUI's TestWindow panics `unimplemented!()` on `start_window_move`.
            if !cx.is_test() {
                window.start_window_move();
            }
        })
        .on_key_down(move |event, window, cx| {
            keys.update(cx, |bench, cx| key_down(bench, event, window, cx))
        })
        .when(cfg!(target_os = "windows"), |el| {
            el.child(
                div()
                    .flex_none()
                    .w_full()
                    .h(px(crate::tabs::bar_height()))
                    .bg(t.surface_sunken)
                    .window_control_area(WindowControlArea::Drag),
            )
        })
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .when(cfg!(target_os = "windows"), |el| {
                    el.border_t(theme::border()).border_color(t.border)
                })
                .child(poster(left, resolved, welcome, sharing, room, this, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .opacity(step_fade)
                        .child(pane),
                ),
        )
        .into_any_element()
}
