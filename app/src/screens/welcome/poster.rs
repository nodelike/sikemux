use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, AnyElement, App, Div, Entity, FontFeatures, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled,
};
use sikemux_view::agent_accounts::CliStatus as AgentStatus;
use sikemux_view::sessions::MAX_PROJECTS;

use super::agents::tile_state;
use super::layout::{
    Room, BACK_LINE, DOTS_WIDTH, EXTRAS_INLINE_WIDTH, MONO_CHAR, PRIVACY_LINE, SAID_CHAR, STEPS,
};
use super::nav::{
    activate, found_agent, go, keep_press, keyed_tile, leave, listed_agents, primary,
    recheck_offered, share, start_agent, team_recheck_offered, usable_agents,
};
use super::running;
use super::team::{needs_agent, settled, team_projects};
use super::{Stage, Stop, Welcome};
use crate::agents::setup::Found;
use crate::new_project::{Making, Start};
use crate::theme::{self, Tokens};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

pub(super) fn privacy(
    shares: bool,
    stage: Stage,
    lit: Option<Stop>,
    room: Room,
    this: &Entity<Workbench>,
    t: &Tokens,
) -> Div {
    let this = this.clone();
    let on = lit == Some(Stop::Share);
    div()
        .flex_none()
        .mt(px(room.privacy_top()))
        .h(px(room.privacy_height()))
        .flex()
        .items_start()
        .justify_between()
        .gap(px(room.fit(24., 14.)))
        .text_size(theme::ui_text(room.privacy_size()))
        .line_height(relative(PRIVACY_LINE))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(t.text_tertiary)
                .child(
                    div()
                        .text_color(if on { t.text_primary } else { t.text_secondary })
                        .child(t!("Share usage and crash reports")),
                )
                .when(stage == Stage::Agents, |words| {
                    words.child(t!("Plan limits are read with each agent's own sign-in."))
                }),
        )
        .child(
            div()
                .flex_none()
                .on_mouse_down(MouseButton::Left, keep_press)
                .child(Switch::new("welcome-share").checked(shares).on_change(
                    move |on: &bool, window, cx| {
                        let on = *on;
                        this.update(cx, |bench, cx| {
                            go(bench, Stop::Share, window, cx);
                            share(bench, on);
                        })
                    },
                )),
        )
}

pub(super) struct Poster {
    back: Option<AnyElement>,
    lines: Vec<AnyElement>,
    extras: Vec<AnyElement>,
    extras_inline: bool,
    primary: Option<AnyElement>,
    /// Which step this is, when there is more than one to count.
    step: Option<usize>,
}

fn said(text: impl Into<SharedString>, ink: Hsla, room: Room) -> AnyElement {
    div()
        .text_size(theme::ui_text(room.said_size()))
        .line_height(relative(room.said_line()))
        .text_color(ink)
        .child(text.into())
        .into_any_element()
}

fn said_mono(text: String, room: Room, t: &Tokens) -> AnyElement {
    div()
        .min_w_0()
        .truncate()
        .font_family(theme::mono_font())
        .font_features(FontFeatures::disable_ligatures())
        .text_size(theme::ui_text(room.mono_size()))
        .line_height(relative(1.3))
        .text_color(t.text_tertiary)
        .child(text)
        .into_any_element()
}

fn short_reason(reason: &str, agent: &Found) -> String {
    let line = reason.lines().next().unwrap_or(reason);
    let line = line
        .split_whitespace()
        .map(|word| match word.rsplit_once('/') {
            Some((_, last)) if !last.is_empty() => last,
            _ => word,
        })
        .collect::<Vec<_>>()
        .join(" ")
        .replace("exit status: ", "status ");
    match line.strip_prefix(&format!("{}:", agent.kind)) {
        Some(rest) => format!("{}{rest}", agent.label),
        None => line,
    }
}

fn dots_fit(label: &str, closes: bool, room: Room) -> bool {
    let button = label.chars().count() as f32 * 13.5 * 0.5 + 50.;
    let closing = if closes { 66. } else { 0. };
    !room.compact || 43. + closing + button <= room.text_width()
}

fn progress_dots(step: usize, room: Room, t: &Tokens) -> Div {
    let size = room.pick(9., 7.);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(room.pick(8., 6.)))
        .children((0..STEPS).map(|at| {
            let on = at == step;
            div()
                .h(px(size))
                .w(px(if on { size * 3.1 } else { size }))
                .rounded(px(size))
                .bg(if on { t.text_primary } else { t.border_strong })
        }))
}

/// Whether what is on the page needs git. On Windows the agents themselves do.
fn needs_git(welcome: &Welcome) -> bool {
    match welcome.stage {
        Stage::Start | Stage::Team => false,
        _ if cfg!(windows) => true,
        Stage::Agents => false,
        Stage::Projects if welcome.names() => {
            (welcome.making.as_ref()).is_some_and(|making| making.start != Start::NoRepo)
        }
        Stage::Projects => welcome.ticked().next().is_some(),
    }
}

pub(super) fn poster(
    poster: Poster,
    resolved: f32,
    welcome: &Welcome,
    sharing: Div,
    room: Room,
    this: &Entity<Workbench>,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx).clone();
    let Poster {
        back,
        mut lines,
        extras,
        extras_inline,
        primary,
        step,
    } = poster;
    let git_missing = welcome.git_missing && !welcome.team && needs_git(welcome);
    if git_missing {
        let warning = if cfg!(target_os = "macos") {
            t!("Git isn't set up. Run xcode-select --install.")
        } else if cfg!(windows) {
            t!("Agents and projects need Git for Windows. Run winget install Git.Git.")
        } else {
            t!("Git isn't installed. The Git view needs it.")
        };
        lines.push(said(warning, t.warn, room));
    }
    let (above, inline) = match extras_inline {
        true => (Vec::new(), extras),
        false => (extras, Vec::new()),
    };
    let dots = step.map(|step| progress_dots(step, room, &t));
    let closes = (!welcome.required).then(|| {
        let this = this.clone();
        let ink = t.text_primary;
        div()
            .id("welcome-close")
            .flex_none()
            .text_size(theme::ui_text(room.fit(14., 12.)))
            .text_color(t.text_tertiary)
            .hover(move |close| close.text_color(ink))
            .on_mouse_down(MouseButton::Left, keep_press)
            .clicks(move |_, _, cx| this.update(cx, leave))
            .child(t!("Esc closes"))
    });
    let size = room.mark_size(git_missing);
    let words = room.words_height(git_missing);
    let mark = ui::grain::poster_mark(resolved, room.fit(3., 2.), cx).map(|mark| {
        mark.absolute()
            .left(px(((room.poster_width() - size) / 2.).floor()))
            .top(px(room.mark_top()))
            .size(px(size))
    });
    div()
        .relative()
        .flex_none()
        .w(px(room.poster_width()))
        .h_full()
        .overflow_hidden()
        .border_r(crate::theme::border())
        .border_color(t.border)
        .bg(t.surface_sunken)
        .children(mark)
        .child(
            div()
                .absolute()
                .top(px(room.fit(26., 10.)))
                .right(px(room.pad()))
                .child(
                    ui::discord_link("welcome-discord", room.fit(14., 12.), cx)
                        .on_mouse_down(MouseButton::Left, keep_press),
                ),
        )
        .children(back.map(|back| {
            div()
                .absolute()
                .left(px(room.pad()))
                .bottom(px(room.poster_bottom() + words + room.back_gap()))
                .child(back)
        }))
        .child(
            div()
                .absolute()
                .left(px(room.pad()))
                .right(px(room.pad()))
                .bottom(px(room.poster_bottom()))
                .h(px(words))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .text_size(theme::ui_text(room.title_size()))
                        .font_weight(FontWeight(650.))
                        .letter_spacing(-0.04)
                        .line_height(relative(1.))
                        .text_color(t.text_primary)
                        .child(t!("Welcome to"))
                        .child(div().text_color(t.accent).child(t!("Sikemux"))),
                )
                .child(
                    div()
                        .flex_none()
                        .mt(px(room.copy_top()))
                        .h(px(room.copy_height(git_missing)))
                        .flex()
                        .flex_col()
                        .gap(px(room.line_gap()))
                        .children(lines)
                        .when(!above.is_empty(), |copy| {
                            copy.child(div().flex().gap(px(room.fit(14., 10.))).children(above))
                        }),
                )
                .child(sharing)
                .child(
                    div()
                        .flex_none()
                        .mt(px(room.foot_top()))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(room.fit(16., 8.)))
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(room.fit(14., 10.)))
                                .children(dots)
                                .children(closes),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(room.fit(14., 8.)))
                                .children(inline)
                                .children(primary),
                        ),
                ),
        )
}

fn back_link(
    label: &'static str,
    lit: Option<Stop>,
    room: Room,
    this: &Entity<Workbench>,
    t: &Tokens,
) -> AnyElement {
    let this = this.clone();
    let ink = t.text_primary;
    div()
        .id("welcome-back")
        .role(Role::Button)
        .aria_label(SharedString::from(t!("Back")))
        .flex()
        .items_center()
        .gap(px(room.fit(9., 6.)))
        .cursor_pointer()
        .text_size(theme::ui_text(room.back_size()))
        .line_height(relative(BACK_LINE))
        .text_color(if lit == Some(Stop::Back) {
            t.text_primary
        } else {
            t.text_secondary
        })
        .hover(move |back| back.text_color(ink))
        .on_mouse_down(MouseButton::Left, keep_press)
        .clicks(move |_, window, cx| {
            this.update(cx, |bench, cx| {
                go(bench, Stop::Back, window, cx);
                activate(bench, false, window, cx);
            })
        })
        .child("‹")
        .child(label)
        .into_any_element()
}

pub(super) fn start_poster(room: Room, t: &Tokens) -> Poster {
    Poster {
        back: None,
        lines: vec![said(
            t!("Your agents, your team and the work, in one place."),
            t.text_secondary,
            room,
        )],
        extras: Vec::new(),
        extras_inline: true,
        primary: None,
        step: None,
    }
}

pub(super) fn team_poster(
    bench: &Workbench,
    welcome: &Welcome,
    lit: Option<Stop>,
    room: Room,
    this: &Entity<Workbench>,
    t: &Tokens,
) -> Poster {
    let empty = team_projects(bench).is_empty();
    let agent_first = needs_agent(bench, welcome);
    let words = match (empty, welcome.joining) {
        (true, true) => "",
        (true, false) if welcome.join_failed => {
            t!("Check your connection and try again, or start on your own.")
        }
        (true, false) if !welcome.refused.is_empty() => {
            t!("Ask an admin of your team for access, or start on your own.")
        }
        (true, false) => t!("Ask your team to add you to one, or start on your own."),
        (false, false) if welcome.join_failed => {
            t!("Some of your team's projects couldn't be read. Choose one of these, or check again.")
        }
        (false, _) => t!("Choose where to begin. The others stay in your project list."),
    };
    let label = match (empty, agent_first) {
        (true, _) => t!("Start on your own"),
        (false, true) => t!("Continue"),
        (false, false) => t!("Open Sikemux"),
    };
    let mut extras = Vec::new();
    if team_recheck_offered(bench, welcome) {
        extras.push(quiet(
            "welcome-team-check",
            t!("Check again").to_owned(),
            Stop::Recheck,
            lit,
            room,
            this,
            t,
        ));
    } else {
        extras.push(quiet(
            "welcome-local",
            format!("{} ›", t!("Start on your own instead")),
            Stop::Local,
            lit,
            room,
            this,
            t,
        ));
    }
    let counted = agent_first && !empty && settled(bench, welcome);
    Poster {
        back: Some(back_link(t!("Back"), lit, room, this, t)),
        lines: (!words.is_empty())
            .then(|| said(words, t.text_secondary, room))
            .into_iter()
            .collect(),
        extras,
        extras_inline: false,
        primary: Some(primary_button(
            label,
            settled(bench, welcome),
            room,
            this,
            t,
        )),
        step: (counted && dots_fit(label, !welcome.required, room)).then_some(0),
    }
}

pub(super) fn projects_poster(
    welcome: &Welcome,
    lit: Option<Stop>,
    room: Room,
    this: &Entity<Workbench>,
    t: &Tokens,
) -> Poster {
    let ticked = welcome.ticked().count();
    let older = if welcome.partial {
        t!("Older ones may be missing.")
    } else {
        ""
    };
    let mut lines = vec![match (ticked > MAX_PROJECTS, welcome.names()) {
        (_, true) => said(
            match welcome.scan_failed && !welcome.fresh {
                true => {
                    t!("Couldn't read your agents' history. Name a project, or attach a folder.")
                }
                false => t!("Name what you're working on, or go straight in."),
            },
            t.text_secondary,
            room,
        ),
        (true, false) => said(
            t!(
                "{count} selected. At most {most} can come with you.",
                count = ticked,
                most = MAX_PROJECTS
            ),
            t.warn,
            room,
        ),
        (false, false) => said(
            match older {
                "" => comes_with_you(welcome),
                older => format!("{} {older}", comes_with_you(welcome)),
            },
            t.text_secondary,
            room,
        ),
    }];
    lines.extend(
        welcome
            .open_error
            .as_ref()
            .map(|error| said(error.clone(), t.danger, room)),
    );
    let label = if welcome.opening {
        t!("Opening…")
    } else {
        t!("Open Sikemux")
    };
    let enabled = can_continue_projects(welcome) && !welcome.opening;
    Poster {
        back: Some(back_link(t!("Agents"), lit, room, this, t)),
        lines,
        extras: Vec::new(),
        extras_inline: true,
        primary: Some(primary_button(label, enabled, room, this, t)),
        step: dots_fit(label, !welcome.required, room).then_some(1),
    }
}

fn quiet(
    id: &'static str,
    label: String,
    stop: Stop,
    lit: Option<Stop>,
    room: Room,
    this: &Entity<Workbench>,
    t: &Tokens,
) -> AnyElement {
    let this = this.clone();
    let ink = t.text_primary;
    div()
        .id(id)
        .flex_none()
        .whitespace_nowrap()
        .cursor_pointer()
        .text_size(theme::ui_text(room.pick(16., 13.)))
        .text_color(if lit == Some(stop) {
            t.text_primary
        } else {
            t.text_secondary
        })
        .hover(move |words| words.text_color(ink))
        .on_mouse_down(MouseButton::Left, keep_press)
        .clicks(move |_, window, cx| {
            this.update(cx, |bench, cx| {
                go(bench, stop, window, cx);
                activate(bench, false, window, cx);
            })
        })
        .child(label)
        .into_any_element()
}

fn primary_button(
    label: impl Into<SharedString>,
    enabled: bool,
    room: Room,
    this: &Entity<Workbench>,
    t: &Tokens,
) -> AnyElement {
    let this = this.clone();
    let button = ui::Button::new(
        "welcome-primary",
        label,
        match enabled {
            true => ui::Variant::Primary,
            false => ui::Variant::Outline,
        },
    )
    .sized(
        room.primary_height(),
        room.fit(22., 14.),
        room.fit(18., 13.5),
    )
    .when(!enabled, |button| {
        button
            .solid(t.surface_raised, t.surface_raised)
            .ink(t.text_disabled)
    })
    .when(enabled, |button| button.keys(Some("↩".into())))
    .disabled(!enabled)
    .on_click(move |_, window, cx| this.update(cx, |bench, cx| primary(bench, window, cx)));
    button.into_any_element()
}

fn agents_say(
    bench: &Workbench,
    welcome: &Welcome,
    keyboard: bool,
    t: &Tokens,
) -> (String, Option<String>) {
    let keyed = keyed_tile(bench, welcome)
        .filter(|_| keyboard && !running::busy(bench))
        .map(|(_, agent)| tile_state(bench, agent, t))
        .filter(|state| state.action.is_some());
    let told = match running::going(bench) {
        Some((kind, _)) => found_agent(bench, kind),
        None => (welcome.agent.as_deref())
            .and_then(|kind| found_agent(bench, kind))
            .filter(|agent| running::trouble(bench, agent).is_some()),
    };
    let sentence = match told.or_else(|| start_agent(bench)) {
        Some(agent) => tile_state(bench, agent, t).sentence,
        None => match &keyed {
            Some(state) => state.sentence.clone(),
            None if !welcome.wsl_agents.is_empty() => {
                let detected = welcome.wsl_agents.join(", ");
                match listed_agents(bench).iter().find(|agent| agent.free_models) {
                    Some(free) => t!(
                        "Found {agents} in WSL. Install a native Windows agent to continue ({free} is free with no account).",
                        agents = detected,
                        free = free.label
                    ),
                    None => t!(
                        "Found {agents} in WSL. Install a native Windows agent to continue.",
                        agents = detected
                    ),
                }
            }
            None => match listed_agents(bench).iter().find(|agent| agent.free_models) {
                Some(free) => t!(
                    "Install or sign in to one agent to continue. {agent} is free with no account.",
                    agent = free.label
                ),
                None => t!("Install or sign in to one agent to continue.").to_owned(),
            },
        },
    };
    let command =
        keyed.and_then(|state| Some(t!("Return runs: {command}", command = state.action?.1?)));
    (sentence, command)
}

pub(super) fn agents_poster(
    bench: &Workbench,
    welcome: &Welcome,
    lit: Option<Stop>,
    keyboard: bool,
    room: Room,
    this: &Entity<Workbench>,
    cx: &App,
) -> Poster {
    let t = Tokens::get(cx).clone();
    let progress = &bench.agent_setup;
    let (sentence, command) = agents_say(bench, welcome, keyboard, &t);
    let action = match welcome.team {
        true => t!("Open Sikemux"),
        false => t!("Continue"),
    }
    .to_owned();
    let enabled = usable_agents(bench) > 0;
    let reason = (welcome.agent.as_deref())
        .and_then(|kind| found_agent(bench, kind))
        .filter(|_| running::going(bench).is_none())
        .and_then(|agent| match &agent.status {
            AgentStatus::Broken { reason } => Some(short_reason(reason, agent)),
            _ => None,
        });
    let check_words = if progress.checking {
        t!("Checking…")
    } else {
        t!("Check again")
    };
    let mut quiet_lengths = Vec::new();
    let mut extras = Vec::new();
    if recheck_offered(bench) {
        quiet_lengths.push(check_words.chars().count());
        extras.push(quiet(
            "welcome-check",
            check_words.to_owned(),
            Stop::Recheck,
            lit,
            room,
            this,
            &t,
        ));
    }
    let mut lines = vec![said(sentence, t.text_secondary, room)];
    if let Some(reason) = reason {
        lines.push(
            div()
                .truncate()
                .text_size(theme::ui_text(room.fit(15., 13.)))
                .line_height(relative(1.3))
                .text_color(t.warn)
                .child(reason)
                .into_any_element(),
        );
    }
    let command_fits = |command: &String| {
        command.chars().count() as f32 * room.mono_size() * MONO_CHAR <= room.text_width()
    };
    lines.extend(
        command
            .filter(command_fits)
            .map(|command| said_mono(command, room, &t)),
    );
    let quiet_words: usize = quiet_lengths.iter().sum();
    let beside_button = quiet_words as f32 * room.fit(16., 13.) * SAID_CHAR
        + quiet_lengths.len() as f32 * room.fit(14., 8.)
        + action.chars().count() as f32 * room.fit(18., 13.5) * SAID_CHAR
        + room.fit(68., 50.)
        + DOTS_WIDTH;
    let extras_inline =
        room.text_width() >= EXTRAS_INLINE_WIDTH && beside_button <= room.text_width();
    let back = (welcome.first != Stage::Agents).then(|| {
        let before = match welcome.team {
            true => t!("Projects"),
            false => t!("Back"),
        };
        back_link(before, lit, room, this, &t)
    });
    Poster {
        back,
        lines,
        step: dots_fit(&action, !welcome.required, room).then_some(usize::from(welcome.team)),
        extras,
        extras_inline,
        primary: Some(primary_button(action, enabled, room, this, &t)),
    }
}

fn comes_with_you(welcome: &Welcome) -> String {
    let projects = welcome.ticked().count();
    let chats: u32 = welcome.ticked().map(|row| row.chats).sum();
    match (projects, chats) {
        (0, _) => t!("Tick what should come with you.").to_owned(),
        (1, 0) => t!("1 project comes with you.").to_owned(),
        (projects, 0) => t!("{count} projects come with you.", count = projects),
        (_, 1) => t!("1 past chat will appear under Recent.").to_owned(),
        (_, chats) => t!(
            "{count} past chats will appear under Recent.",
            count = chats
        ),
    }
}

pub(super) fn can_continue_projects(welcome: &Welcome) -> bool {
    match welcome.names() {
        true => (welcome.making.as_ref()).is_some_and(Making::has_its_code),
        false => (1..=MAX_PROJECTS).contains(&welcome.ticked().count()),
    }
}
