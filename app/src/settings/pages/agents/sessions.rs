//! What agents may do, and how chats behave while they run and after.

use crate::core::Target;
use crate::ui::Clicks;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Window,
};
use sikemux_calls::names::NameTheme;
use sikemux_calls::names::NameThemeParams;
use sikemux_calls::params::NoParams;
use sikemux_view::prefs::MidTurnSend;
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::prefs::ReactionGifs;
use sikemux_wire::protocol::PermissionMode;

use crate::settings::rows::{self, Choice};
use crate::settings::Sub;
use crate::theme::Tokens;
use crate::ui;
use crate::workbench::Workbench;
use sikemux_calls::call;
use sikemux_calls::workspace::DefaultsParams;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[crate::settings::index::Entry] = &[
    crate::settings::index::section(
        crate::settings::index::Page::Agents,
        "Permissions",
        "permission permissions launch boundary ask first auto full access normal yolo bypass sandbox safety approval",
    ),
    crate::settings::index::section(crate::settings::index::Page::Agents, "Chats", "sessions"),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Chats",
        "Pressing ↵ while an agent works",
        "sending while an agent works steer queue send interrupt enter",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Chats",
        "Agent names",
        "name theme anime nature naruto one piece characters words",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Chats",
        "Reaction GIFs",
        "gif gifs reaction personality org projects klipy",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Chats",
        "Reopen chats at startup",
        "restore agent tabs startup resume restore tabs",
    ),
    crate::settings::index::section(
        crate::settings::index::Page::Agents,
        "Advanced",
        "heavy commands idle chats",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Advanced",
        "Heavy commands at once",
        "cargo build compile test queue line memory jobs parallel limit",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Advanced",
        "Idle chats",
        "sleep now memory process agents",
    ),
];

pub struct Fields {
    builds: Choice,
    /// What new agents are called, once the core has said.
    names: Option<Choice>,
}

/// How many builds agents start may run at once; 0 lets the host size it.
const BUILD_RUNS: [u32; 9] = [0, 1, 2, 3, 4, 6, 8, 12, 16];

/// The themes new agents' names come from: the core's word, and how the menu shows it.
const NAMES: [(NameTheme, &str); 2] = [
    (NameTheme::Anime, n!("Anime: Luffy, Gojo, Frieren")),
    (NameTheme::Nature, n!("Nature: Otter, Maple, Flint")),
];

/// Asks the core what new agents are called, and offers the themes once it says.
pub fn read_names(bench: &Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let asks = bench.asks.clone();
    cx.spawn_in(window, async move |bench, cx| {
        let asked =
            crate::core::Target::here(&asks).request_typed::<call::AgentNameTheme>(NoParams {});
        let Ok(answer) = asked.await else {
            return;
        };
        let chosen = NAMES
            .iter()
            .position(|(theme, _)| answer.theme == *theme)
            .unwrap_or(0);
        let _ = bench.update_in(cx, |bench, window, cx| {
            let names = Choice::new(
                NAMES
                    .iter()
                    .map(|(_, label)| crate::i18n::tr(label))
                    .collect(),
                chosen,
                |bench, at, _| {
                    let Some(&(theme, _)) = NAMES.get(at) else {
                        return;
                    };
                    Target::here(&bench.asks)
                        .call_typed::<call::SetAgentNameTheme>(NameThemeParams { theme });
                },
                window,
                cx,
            );
            super::change_fields(bench, cx, |fields, _| fields.sessions.names = Some(names));
        });
    })
    .detach();
}

impl Fields {
    pub fn new(bench: &Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let preferences = bench.preferences();
        let builds = Choice::new(
            BUILD_RUNS
                .iter()
                .map(|runs| match runs {
                    0 => t!("Automatic").to_owned(),
                    runs => runs.to_string(),
                })
                .collect(),
            BUILD_RUNS
                .iter()
                .position(|runs| *runs == preferences.build_runs)
                .unwrap_or(0),
            |bench, at, _| {
                if let Some(&runs) = BUILD_RUNS.get(at) {
                    crate::settings::set(bench, PreferenceChange::BuildRuns(runs))
                }
            },
            window,
            cx,
        );
        Self {
            builds,
            names: None,
        }
    }
}

/// Each mode agents can start in: its word in the core, its name, and what it does.
const MODES: [(PermissionMode, &str, &str); 3] = [
    (
        PermissionMode::WorkspaceWrite,
        n!("Ask first"),
        n!("Agents ask before changing anything outside the project or running something risky."),
    ),
    (
        PermissionMode::Auto,
        n!("Auto"),
        n!("Agents do safe steps themselves and ask you about risky ones."),
    ),
    (
        PermissionMode::Bypass,
        n!("Full access"),
        n!("Agents never ask. Only for folders you can afford to lose."),
    ),
];

/// The ring before a choice of one.
fn radio(on: bool, t: &Tokens) -> AnyElement {
    div()
        .size(px(13.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border(crate::theme::border())
        .border_color(if on { t.text_primary } else { t.text_disabled })
        .when(on, |ring| {
            ring.child(div().size(px(7.)).rounded_full().bg(t.text_primary))
        })
        .into_any_element()
}

pub fn boundary(
    bench: &Workbench,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let current = bench
        .this_view()
        .map_or(PermissionMode::WorkspaceWrite, |view| {
            view.workspace.permission_mode
        });
    let options = div().children(MODES.iter().map(|(mode, name, detail)| {
        let chosen = *mode == current;
        let risky = *mode == PermissionMode::Bypass;
        let this = this.clone();
        let label = div()
            .when(chosen && risky, |label| label.text_color(t.danger))
            .child(crate::i18n::tr(name));
        let about = rows::about_line(crate::i18n::tr(detail).into(), t.text_tertiary);
        div()
            .id(SharedString::from(format!("launch-mode-{}", mode.as_str())))
            .cursor_pointer()
            .when(!chosen, |row| row.hover(|style| style.bg(t.surface_hover)))
            .child(rows::row_parts(
                Some(radio(chosen, &t)),
                label,
                Some(about),
                div(),
                cx,
            ))
            .clicks(move |_, _, cx| {
                this.update(cx, |bench, _| {
                    Target::here(&bench.asks).call_typed::<call::SetAgentDefaults>(
                        DefaultsParams {
                            permission_mode: *mode,
                        },
                    );
                })
            })
    }));
    rows::section(
        n!("Permissions"),
        None,
        None,
        lit("Permissions"),
        options,
        cx,
    )
}

pub fn render(
    bench: &Workbench,
    fields: &Fields,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let keys = if cfg!(target_os = "macos") {
        "⌘↵"
    } else {
        "Ctrl+↵"
    };
    let archived = crate::settings::pages::settled::count(bench);
    const SENDS: [MidTurnSend; 2] = [MidTurnSend::Steer, MidTurnSend::Queue];
    let mid_turn = {
        let this = this.clone();
        ui::Segmented::words(
            "mid-turn-send",
            vec![
                (SharedString::from(t!("Sends now")), None),
                (SharedString::from(t!("Waits for the turn")), None),
            ],
            usize::from(bench.preferences().mid_turn_send == MidTurnSend::Queue),
        )
        .on_select(move |at, _, cx| {
            if let Some(&send) = SENDS.get(*at) {
                this.update(cx, |bench, _| {
                    crate::settings::set(bench, PreferenceChange::MidTurnSend(send))
                })
            }
        })
    };
    const GIFS: [ReactionGifs; 3] = [
        ReactionGifs::PersonalOnly,
        ReactionGifs::Always,
        ReactionGifs::Off,
    ];
    let reaction_gifs = {
        let this = this.clone();
        let current = bench.preferences().reaction_gifs;
        let chosen = GIFS.iter().position(|mode| *mode == current).unwrap_or(0);
        ui::Segmented::words(
            "reaction-gifs",
            vec![
                (SharedString::from(t!("Personal")), None),
                (SharedString::from(t!("Always")), None),
                (SharedString::from(t!("Off")), None),
            ],
            chosen,
        )
        .on_select(move |at, _, cx| {
            if let Some(&mode) = GIFS.get(*at) {
                this.update(cx, |bench, _| {
                    crate::settings::set(bench, PreferenceChange::ReactionGifs(mode))
                })
            }
        })
    };
    let body = div()
        .child(rows::row_with(
            None,
            t!("Pressing ↵ while an agent works"),
            Some(t!("{keys} does the other.", keys = keys).into()),
            mid_turn,
            cx,
        ))
        .children(fields.names.as_ref().map(|names| {
            rows::row(
                t!("Agent names"),
                Some(t!(
                    "What new agents are called. Open agents keep their names."
                )),
                names.view(),
                cx,
            )
        }))
        .child(rows::row(
            t!("Reaction GIFs"),
            Some(t!(
                "Inline GIFs in agent replies. Off by default in org projects."
            )),
            reaction_gifs,
            cx,
        ))
        .child(super::accounts::switching(bench, this, cx))
        .child(rows::row(
            t!("Reopen chats at startup"),
            Some(t!("They come back asleep and wake when you select them.")),
            rows::switch(
                "restore-agent-tabs",
                PreferenceChange::RestoreAgentTabs,
                bench.preferences().restore_agent_tabs,
                this,
            ),
            cx,
        ))
        .child(rows::nav(
            t!("Archived chats"),
            None,
            (archived > 0).then(|| archived.to_string().into()),
            Sub::Archived,
            this,
            cx,
        ));
    rows::section(n!("Chats"), None, None, lit("Chats"), body, cx)
}

pub(super) const ADVANCED: super::Fold = super::Fold {
    key: "agents-advanced",
    title: n!("Advanced"),
};

/// The rows few people change, folded away under their names.
pub fn advanced(
    fields: &Fields,
    open: bool,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let sleep = {
        let this = this.clone();
        ui::Button::new("sleep-idle", t!("Sleep now"), ui::Variant::Outline).on_click(
            move |_, _, cx| {
                this.update(cx, |bench, _| {
                    Target::here(&bench.asks).call_typed::<call::SleepIdleChats>(NoParams {});
                })
            },
        )
    };
    let body = div()
        .child(rows::row(
            t!("Heavy commands at once"),
            Some(t!(
                "Builds and test suites your agents run side by side. The rest wait in line."
            )),
            fields.builds.view(),
            cx,
        ))
        .child(rows::row(
            t!("Idle chats"),
            Some(t!("Put every idle chat to sleep now, freeing its memory.")),
            sleep,
            cx,
        ));
    super::fold(
        ADVANCED,
        t!("Heavy commands, idle chats").into(),
        open,
        body,
        lit,
        this,
        cx,
    )
}
