//! Every agent Sikemux can run, one row each: the release it runs, whether a newer one is out,
//! which hosts have it, who it is signed in as, and the one thing it needs next. A row opens
//! to its hosts, its accounts and the program it runs.

use crate::ui::Clicks;
use gpui_kit::component::input::{InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_calls::agent_updates::Updating;
use sikemux_calls::call;
use sikemux_calls::custom_agents::RemoveParams;
use sikemux_view::agent_accounts::CliStatus as AgentStatus;
use sikemux_view::catalog::CatalogAgent;
use sikemux_view::custom_agents::CustomAgentConfig;
use std::collections::BTreeMap;

use crate::agents::setup::{
    install, installing, run, signing_in, update, update_everywhere, Found, Sheet,
};
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::settings::rows;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, SPACE_4, TEXT_2XS, TEXT_2XS_H, TEXT_XS,
};
use crate::ui;
use crate::ui::MenuRow;
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[crate::settings::index::Entry] = &[
    crate::settings::index::section(
        crate::settings::index::Page::Agents,
        "Ready",
        "agents install update upgrade reinstall uninstall version latest claude codex opencode hermes pi omp grok antigravity agy gemini google empryo sign in",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Ready",
        "Installed on",
        "hosts",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Ready",
        "Runs",
        "path executable program change cli",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Ready",
        "Add custom agent",
        "custom acp command arguments environment",
    ),
    crate::settings::index::section(
        crate::settings::index::Page::Agents,
        "Start with",
        "first run get started install claude code codex antigravity",
    ),
    crate::settings::index::section(
        crate::settings::index::Page::Agents,
        "Needs you",
        "sign in reinstall broken missing doesn't start failed update",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Needs you",
        "A custom agent that isn't found",
        "command not found remove custom",
    ),
    crate::settings::index::section(
        crate::settings::index::Page::Agents,
        MORE.title,
        "install not installed missing new agent",
    ),
];

/// The section that folds away the agents no host has.
pub(super) const MORE: super::Fold = super::Fold {
    key: "agents-more",
    title: n!("More agents"),
};

/// The agents a first run offers before the rest, while no host has any agent.
const STARTERS: [&str; 3] = ["claude", "codex", "antigravity"];

/// The row that is open, the program being written for the account it runs on, and the form
/// that adds an agent of the person's own.
pub struct Fields {
    open: Option<String>,
    accounts_host: Place,
    editing: Option<String>,
    program: Entity<InputState>,
    /// The form for a custom agent is showing.
    adding: bool,
    /// An add or a remove is on its way to the core.
    busy: bool,
    /// Why the form was refused.
    failure: Option<String>,
    /// Why a custom agent could not be removed, with its id.
    removal_failure: Option<(String, String)>,
    label: Entity<InputState>,
    id: Entity<InputState>,
    command: Entity<InputState>,
    args: Entity<InputState>,
    env: Entity<TextareaState>,
}

impl Fields {
    pub fn new(window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let program =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("Leave empty to use PATH")));
        let label = cx.new(|cx| InputState::new(window, cx).placeholder(t!("DimCode")));
        let id = cx.new(|cx| InputState::new(window, cx).placeholder(t!("From the name if empty")));
        let command = cx.new(|cx| {
            let hint = if cfg!(windows) {
                t!("dima or C:\\Users\\you\\.local\\bin\\dima.exe")
            } else {
                t!("dima or /Users/you/.local/bin/dima")
            };
            InputState::new(window, cx).placeholder(hint)
        });
        let args = cx.new(|cx| InputState::new(window, cx).placeholder(t!("acp")));
        let env = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .placeholder(t!("KEY=VALUE, one per line"))
        });
        Self {
            open: None,
            accounts_host: Place::This,
            editing: None,
            program,
            adding: false,
            busy: false,
            failure: None,
            removal_failure: None,
            label,
            id,
            command,
            args,
            env,
        }
    }
}

/// One agent, as each host that has it found it.
struct Agent<'a> {
    kind: &'a str,
    label: &'a str,
    here: Option<&'a Found>,
    /// Each other host that has it: its id, its name, and what it found.
    hosts: Vec<(&'a str, String, &'a Found)>,
}

impl Agent<'_> {
    /// Every host where it is installed, this one first, with what each found.
    fn installed(&self) -> impl Iterator<Item = &Found> {
        (self.here.into_iter())
            .chain(self.hosts.iter().map(|(_, _, found)| *found))
            .filter(|found| !matches!(found.status, AgentStatus::Missing))
    }
}

fn agents(bench: &Workbench) -> Vec<Agent<'_>> {
    let setup = &bench.agent_setup;
    let mut agents: Vec<Agent> = (setup.found.iter().flatten())
        .map(|found| Agent {
            kind: &found.kind,
            label: &found.label,
            here: Some(found),
            hosts: Vec::new(),
        })
        .collect();
    for host in &setup.elsewhere {
        for found in &host.found {
            let name = bench.host_name(&host.host).to_string();
            match agents.iter_mut().find(|agent| agent.kind == found.kind) {
                Some(agent) => agent.hosts.push((&host.host, name, found)),
                None => agents.push(Agent {
                    kind: &found.kind,
                    label: &found.label,
                    here: None,
                    hosts: vec![(&host.host, name, found)],
                }),
            }
        }
    }
    agents
}

/// Where an agent's row goes: it is ready, it needs the person, or no host has it.
#[derive(PartialEq)]
enum Group {
    Ready,
    NeedsYou,
    More,
}

fn group_of(bench: &Workbench, agent: &Agent) -> Group {
    let custom = (bench.reads.catalog.kind(agent.kind)).is_some_and(|entry| entry.custom);
    let installed = agent.installed().next().is_some();
    let troubled = (agent.here.into_iter())
        .chain(agent.hosts.iter().map(|(_, _, found)| *found))
        .any(|found| {
            matches!(found.updating, Some(Updating::Failed { .. }))
                || matches!(found.status, AgentStatus::Broken { .. })
        });
    let signed_out = agent
        .here
        .is_some_and(|found| matches!(found.status, AgentStatus::SignedOut { .. }));
    match (installed, custom) {
        (false, true) => Group::NeedsYou,
        (false, false) => Group::More,
        _ if troubled || signed_out => Group::NeedsYou,
        _ => Group::Ready,
    }
}

pub fn render(
    bench: &Workbench,
    fields: &Fields,
    more_open: bool,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let all = agents(bench);
    let add_custom = {
        let this = this.clone();
        ui::Button::new(
            "agent-add-custom",
            t!("Add custom agent"),
            ui::Variant::Outline,
        )
        .disabled(fields.busy || bench.agent_setup.found.is_none())
        .on_click(move |_, window, cx| this.update(cx, |bench, cx| toggle_form(bench, window, cx)))
        .into_any_element()
    };
    if bench.agent_setup.found.is_none() {
        let body = match bench.agent_setup.load_error.as_deref() {
            Some(error) => {
                let this = this.clone();
                let retry =
                    ui::Button::new("agent-setup-retry", t!("Try again"), ui::Variant::Outline)
                        .on_click(move |_, _, cx| this.update(cx, crate::agents::setup::read));
                rows::row_with(
                    None,
                    t!("Could not load agents"),
                    Some(SharedString::from(error.to_owned())),
                    retry,
                    cx,
                )
                .into_any_element()
            }
            None => rows::note(t!("Looking for agents…"), cx).into_any_element(),
        };
        return vec![rows::section_with(
            n!("Ready"),
            None,
            Some(add_custom),
            None,
            lit("Ready"),
            body,
            cx,
        )];
    }
    let first_run = !all
        .iter()
        .any(|agent| matches!(group_of(bench, agent), Group::Ready | Group::NeedsYou));
    let starter = |agent: &Agent| first_run && STARTERS.contains(&agent.kind);
    let draw = |agent: &Agent| {
        let open = fields.open.as_deref() == Some(agent.kind);
        div()
            .child(row(bench, agent, open, this, cx))
            .when(open, |shown| {
                shown.child(detail(bench, agent, fields, this, cx))
            })
            .into_any_element()
    };
    let listed = |group: Group| {
        all.iter()
            .filter(|agent| group_of(bench, agent) == group && !starter(agent))
            .map(&draw)
            .collect::<Vec<_>>()
    };
    let ready = listed(Group::Ready);
    let needs_you = listed(Group::NeedsYou);
    let more = listed(Group::More);
    let behind: Vec<&str> = all
        .iter()
        .filter(|agent| agent.installed().any(|found| found.update_to().is_some()))
        .map(|agent| agent.label)
        .collect();
    let updates = (!behind.is_empty()).then(|| {
        let this = this.clone();
        rows::row_with(
            None,
            t!("{count} updates ready", count = behind.len()),
            Some(behind.join(", ").into()),
            ui::Button::new("agent-update-all", t!("Update all"), ui::Variant::Outline)
                .on_click(move |_, _, cx| this.update(cx, update_everywhere)),
            cx,
        )
    });
    let starters: Vec<AnyElement> = STARTERS
        .iter()
        .filter_map(|kind| {
            all.iter()
                .find(|agent| agent.kind == *kind && starter(agent))
        })
        .map(&draw)
        .collect();
    let (title, meta) = match first_run {
        true => (n!("Start with"), None),
        false => (n!("Ready"), Some(ready.len().to_string().into())),
    };
    let mut sections = vec![rows::section_with(
        title,
        meta,
        Some(add_custom),
        None,
        lit(title) || (first_run && lit("Ready")),
        div()
            .children(fields.adding.then(|| form(fields, this, cx)))
            .children(updates)
            .children(starters)
            .children(ready),
        cx,
    )];
    if !needs_you.is_empty() {
        sections.push(rows::section(
            n!("Needs you"),
            Some(needs_you.len().to_string().into()),
            None,
            lit("Needs you"),
            div().children(needs_you),
            cx,
        ));
    }
    if !more.is_empty() {
        let names: Vec<&str> = (all.iter())
            .filter(|agent| group_of(bench, agent) == Group::More && !starter(agent))
            .map(|agent| agent.label)
            .collect();
        sections.push(super::fold(
            MORE,
            names.join(", ").into(),
            more_open,
            div().children(more),
            lit,
            this,
            cx,
        ));
    }
    sections
}

/// The line under an agent's name, when there is more to say than its release.
fn trouble(agent: &Agent) -> Option<(SharedString, bool)> {
    for found in agent
        .here
        .into_iter()
        .chain(agent.hosts.iter().map(|(_, _, found)| *found))
    {
        match &found.updating {
            Some(Updating::Queued) => {
                return Some((t!("Waiting for another update").into(), false))
            }
            Some(Updating::Running { .. }) => return Some((t!("Updating…").into(), false)),
            Some(Updating::Failed { .. }) => return Some((t!("Its update failed").into(), true)),
            None => {}
        }
    }
    (agent
        .installed()
        .any(|found| matches!(found.status, AgentStatus::Broken { .. })))
    .then(|| {
        (
            t!("It doesn't start. Open it for what it said.").into(),
            true,
        )
    })
}

fn row(
    bench: &Workbench,
    agent: &Agent,
    open: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let shown = agent
        .here
        .filter(|found| found.version.is_some())
        .or_else(|| agent.installed().find(|found| found.version.is_some()));
    let newest = agent.installed().find_map(Found::update_to);
    let places: Vec<SharedString> = (agent.here.iter())
        .filter(|found| !matches!(found.status, AgentStatus::Missing))
        .map(|_| SharedString::from(t!("This host")))
        .chain(
            (agent.hosts.iter())
                .filter(|(_, _, found)| !matches!(found.status, AgentStatus::Missing))
                .map(|(_, host, _)| SharedString::from(host.clone())),
        )
        .collect();
    let where_: Option<SharedString> = match places.len() {
        0 => None,
        1 => places.into_iter().next(),
        count => Some(t!("{count} hosts", count = count).into()),
    };
    let signed_in: Vec<_> = (bench.accounts.of(agent.kind).into_iter())
        .filter(|profile| {
            crate::accounts::status(bench, profile)
                .and_then(|status| status.as_ref().ok())
                .is_some_and(|status| status.signed_in)
        })
        .take(3)
        .collect();
    let faces = div()
        .flex()
        .children(signed_in.iter().enumerate().map(|(at, profile)| {
            div()
                .when(at > 0, |face| face.ml(px(-5.)))
                .rounded_full()
                .border_1()
                .border_color(t.surface)
                .child(crate::accounts::avatar(bench.accounts.avatar(profile), 16.))
        }));
    let custom = bench
        .reads
        .catalog
        .kind(agent.kind)
        .is_some_and(|entry| entry.custom);
    let label = div()
        .flex()
        .items_baseline()
        .gap(SPACE_2)
        .child(agent.label.to_owned())
        .children(custom.then(|| {
            div()
                .px(SPACE_1H)
                .rounded(theme::radius_1())
                .border_1()
                .border_color(t.line_soft)
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(t!("Custom"))
        }))
        .children(
            shown
                .and_then(|found| found.version.clone())
                .map(|version| {
                    div()
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(version)
                }),
        )
        .children(newest.map(|newest| {
            div()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.accent)
                .child(format!("↑ {newest}"))
        }));
    let about = trouble(agent)
        .map(|(line, bad)| rows::about_line(line, if bad { t.danger } else { t.text_tertiary }));
    let control = div()
        .flex()
        .items_center()
        .gap(SPACE_3)
        .children(where_.map(|where_| {
            div()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(where_)
        }))
        .child(faces)
        .child(
            div()
                .min_w(px(78.))
                .flex()
                .justify_end()
                .child(state(bench, agent, this, cx)),
        )
        .child(rows::chevron(
            format!("agent-chevron-{}", agent.kind),
            open,
            cx,
        ))
        .children(menu(agent, this));
    let kind = agent.kind.to_owned();
    let toggle = this.clone();
    let missing = agent.installed().next().is_none();
    div()
        .id(SharedString::from(format!("agent-row-{kind}")))
        .aria_label(SharedString::from(agent.label.to_owned()))
        .test_support()
        .cursor_pointer()
        .hover(|row| row.bg(t.surface_hover))
        .when(missing, |row| row.opacity(0.7))
        .child(rows::row_parts(
            Some(ui::mark(agent.kind, 16., cx)),
            label,
            about,
            control,
            cx,
        ))
        .clicks(move |_, _, cx| {
            let kind = kind.clone();
            toggle.update(cx, |bench, cx| {
                super::change_fields(bench, cx, |fields, _| {
                    let fields = &mut fields.setup;
                    fields.editing = None;
                    fields.open = (fields.open.as_deref() != Some(kind.as_str())).then_some(kind);
                });
            })
        })
        .into_any_element()
}

/// The ⋯ menu of an agent: update it wherever a newer release is out, or install it again here.
fn menu(agent: &Agent, this: &Entity<Workbench>) -> Option<AnyElement> {
    let kind = agent.kind.to_owned();
    let behind: Vec<Place> = (agent.here.iter())
        .filter(|found| found.update_to().is_some())
        .map(|_| Place::This)
        .chain(
            (agent.hosts.iter())
                .filter(|(_, _, found)| found.update_to().is_some())
                .map(|(host, _, _)| Place::Account((*host).to_owned())),
        )
        .collect();
    let newest = agent
        .installed()
        .find_map(Found::update_to)
        .map(str::to_owned);
    let reinstall = (agent.here)
        .filter(|found| !matches!(found.status, AgentStatus::Missing))
        .and_then(installing);
    if newest.is_none() && reinstall.is_none() {
        return None;
    }
    let busy = agent.installed().any(Found::updating_now);
    let this = this.clone();
    let trigger = ui::IconButton::new(
        SharedString::from(format!("agent-more-{kind}")),
        Icon::More,
        t!("More"),
    );
    let menu = ui::menu_button(
        SharedString::from(format!("agent-menu-{kind}")),
        Anchor::BottomRight,
        trigger,
        move |mut popup, _, cx| {
            if let Some(newest) = &newest {
                let (updating, kind, behind) = (this.clone(), kind.clone(), behind.clone());
                popup = popup.item(
                    MenuRow::new(t!("Update to {version}", version = newest))
                        .icon(Icon::Download)
                        .item(cx)
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            let (kind, behind) = (kind.clone(), behind.clone());
                            updating.update(cx, |bench, cx| {
                                for place in behind {
                                    update(bench, place, vec![kind.clone()], cx);
                                }
                            })
                        }),
                );
            }
            if let Some(sheet) = &reinstall {
                let (installing, sheet) = (this.clone(), sheet.clone());
                popup = popup.item(
                    MenuRow::new(t!("Reinstall"))
                        .icon(Icon::Refresh)
                        .item(cx)
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            let sheet = sheet.clone();
                            installing.update(cx, |bench, cx| run(bench, sheet, cx))
                        }),
                );
            }
            popup
        },
    );
    Some(super::kept_menu(
        format!("agent-menu-holder-{}", agent.kind),
        menu,
    ))
}

/// The one word or button that says what the agent needs: nothing, a sign-in, an install, or a
/// reinstall because it doesn't start.
fn state(bench: &Workbench, agent: &Agent, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let sheet_button = |id: String, label: &'static str, sheet: Sheet| {
        let this = this.clone();
        ui::Button::new(SharedString::from(id), label, ui::Variant::Outline)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let sheet = sheet.clone();
                this.update(cx, |bench, cx| run(bench, sheet, cx))
            })
            .into_any_element()
    };
    let worded = |tone: ui::Tone, word: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_secondary)
            .child(ui::dot(tone, cx))
            .child(word)
            .into_any_element()
    };
    let any_busy = (agent.here.into_iter())
        .chain(agent.hosts.iter().map(|(_, _, found)| *found))
        .any(|found| found.updating_now());
    if any_busy {
        return ui::sign_in::spinner("agent-updating", cx);
    }
    let custom = (bench.reads.catalog.kind(agent.kind)).is_some_and(|entry| entry.custom);
    match agent.here.map(|found| (found, &found.status)) {
        Some((_, AgentStatus::Missing)) if custom && agent.installed().next().is_none() => {
            worded(ui::Tone::Failed, t!("Command not found"))
        }
        Some((found, AgentStatus::Broken { .. })) => match installing(found) {
            Some(sheet) => sheet_button(
                format!("agent-install-{}", agent.kind),
                t!("Reinstall"),
                sheet,
            ),
            None => worded(ui::Tone::Failed, t!("Not working")),
        },
        Some((found, AgentStatus::SignedOut { .. })) => {
            let folder = (bench.accounts.current(agent.kind))
                .and_then(|profile| profile.config_path.clone());
            match signing_in(&bench.reads.catalog, found, folder.as_deref()) {
                Some(sheet) => sheet_button(
                    format!("agent-sign-in-{}", agent.kind),
                    t!("Sign in"),
                    sheet,
                ),
                None => worded(ui::Tone::Pending, t!("Signed out")),
            }
        }
        Some((found, AgentStatus::Missing)) if agent.installed().next().is_none() => {
            match installing(found) {
                Some(sheet) => sheet_button(
                    format!("agent-install-{}", agent.kind),
                    t!("Install"),
                    sheet,
                ),
                None => worded(ui::Tone::Idle, t!("Not installed")),
            }
        }
        _ if agent
            .installed()
            .any(|found| matches!(found.status, AgentStatus::Broken { .. })) =>
        {
            worded(ui::Tone::Failed, t!("Not working"))
        }
        _ => worded(ui::Tone::Ok, t!("Ready")),
    }
}

/// An opened row: each host with its release, the agent's accounts, and the program it runs.
fn detail(
    bench: &Workbench,
    agent: &Agent,
    fields: &Fields,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let part = |name: &'static str, body: AnyElement| {
        div()
            .flex()
            .items_start()
            .gap(SPACE_3)
            .py(SPACE_2)
            .child(
                div()
                    .w(px(72.))
                    .flex_none()
                    .pt(px(2.))
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(name),
            )
            .child(div().flex_1().min_w_0().child(body))
    };
    let meta = |text: SharedString| {
        div()
            .text_size(theme::ui_text(TEXT_2XS_H))
            .text_color(t.text_tertiary)
            .child(text)
    };
    let place_row = |place: Place, host_id: &str, name: SharedString, found: &Found| {
        let tone = match found.status {
            AgentStatus::Ready { .. } | AgentStatus::Unknown => None,
            AgentStatus::SignedOut { .. } => Some((ui::Tone::Pending, t!("signed out"))),
            AgentStatus::Missing => Some((ui::Tone::Idle, t!("not installed"))),
            AgentStatus::Broken { .. } => Some((ui::Tone::Failed, t!("doesn't start"))),
        };
        let action: Option<AnyElement> = if let Some(Updating::Running { said }) = &found.updating {
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(ui::sign_in::spinner("host-busy", cx))
                    .child(meta(
                        said.clone()
                            .unwrap_or_else(|| t!("Working…").to_owned())
                            .into(),
                    ))
                    .into_any_element(),
            )
        } else if matches!(found.updating, Some(Updating::Queued)) {
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(ui::sign_in::spinner("host-queued", cx))
                    .child(meta(t!("Queued…").into()))
                    .into_any_element(),
            )
        } else {
            match &found.status {
                AgentStatus::Missing | AgentStatus::Broken { .. } if found.has_install() => {
                    let label = match found.status {
                        AgentStatus::Missing => t!("Install"),
                        _ => t!("Reinstall"),
                    };
                    let btn_id =
                        SharedString::from(format!("agent-host-install-{}-{host_id}", agent.kind));
                    match &place {
                        Place::This => installing(found).map(|sheet| {
                            let this = this.clone();
                            ui::Button::new(btn_id, label, ui::Variant::Outline)
                                .sized(22., 8., 11.)
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let sheet = sheet.clone();
                                    this.update(cx, |bench, cx| run(bench, sheet, cx));
                                })
                                .into_any_element()
                        }),
                        Place::Account(_) => {
                            let (this, place, kind) =
                                (this.clone(), place.clone(), agent.kind.to_owned());
                            Some(
                                ui::Button::new(btn_id, label, ui::Variant::Outline)
                                    .sized(22., 8., 11.)
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let (place, kind) = (place.clone(), kind.clone());
                                        this.update(cx, |bench, cx| {
                                            install(bench, place, kind, cx);
                                        });
                                    })
                                    .into_any_element(),
                            )
                        }
                    }
                }
                AgentStatus::SignedOut { .. } => {
                    let (this, place, kind) = (this.clone(), place.clone(), agent.kind.to_owned());
                    Some(
                        ui::Button::new(
                            SharedString::from(format!(
                                "agent-host-signin-{}-{host_id}",
                                agent.kind
                            )),
                            t!("Sign in"),
                            ui::Variant::Outline,
                        )
                        .sized(22., 8., 11.)
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let (place, kind) = (place.clone(), kind.clone());
                            this.update(cx, |bench, cx| {
                                crate::accounts::sign_in_harness_on(
                                    bench, &place, &kind, true, None, window, cx,
                                );
                            });
                        })
                        .into_any_element(),
                    )
                }
                _ => None,
            }
        };
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .py(px(2.))
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_primary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(ui::dot(tone.map_or(ui::Tone::Ok, |(tone, _)| tone), cx))
                    .child(name)
                    .children(found.version.clone().map(|version| meta(version.into())))
                    .children(tone.map(|(_, word)| meta(word.into()))),
            )
            .children(action)
    };
    let places = div()
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .children(
            agent
                .here
                .map(|found| place_row(Place::This, "this", t!("This host").into(), found)),
        )
        .children((agent.hosts.iter()).map(|(host_id, host, found)| {
            place_row(
                Place::Account((*host_id).to_owned()),
                host_id,
                host.clone().into(),
                found,
            )
        }));
    let reasons: Vec<String> = (agent.here.into_iter())
        .chain(agent.hosts.iter().map(|(_, _, found)| *found))
        .filter_map(|found| match (&found.status, &found.updating) {
            (
                AgentStatus::Broken { reason }
                | AgentStatus::SignedOut {
                    reason: Some(reason),
                },
                _,
            ) => Some(reason.clone()),
            (_, Some(Updating::Failed { reason })) => Some(reason.clone()),
            _ => None,
        })
        .collect();
    let hosts = div()
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(places)
        .children(reasons.into_iter().map(|reason| {
            div()
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS))
                .text_color(t.text_tertiary)
                .child(reason)
        }));
    let signs_in =
        (bench.reads.catalog.agents()).any(|kind| kind.kind == agent.kind && kind.accounts);
    let accounts = signs_in.then(|| {
        let mut host_places: Vec<(Place, SharedString)> =
            vec![(Place::This, SharedString::from(t!("This host")))];
        for (host_id, host_name, _) in &agent.hosts {
            host_places.push((
                Place::Account((*host_id).to_owned()),
                SharedString::from(host_name.clone()),
            ));
        }
        let chosen_index = host_places
            .iter()
            .position(|(place, _)| *place == fields.accounts_host)
            .unwrap_or(0);
        let active_place = host_places
            .get(chosen_index)
            .map(|(place, _)| place.clone())
            .unwrap_or(Place::This);
        let picker = (host_places.len() > 1).then(|| {
            let options: Vec<(SharedString, Option<u64>)> = host_places
                .iter()
                .map(|(_, label)| (label.clone(), None))
                .collect();
            let places_for_click: Vec<Place> =
                host_places.iter().map(|(place, _)| place.clone()).collect();
            let this = this.clone();
            div().pb(SPACE_1H).child(
                ui::Segmented::words(
                    SharedString::from(format!("accounts-host-{}", agent.kind)),
                    options,
                    chosen_index,
                )
                .on_select(move |at: &usize, _, cx| {
                    let Some(place) = places_for_click.get(*at).cloned() else {
                        return;
                    };
                    this.update(cx, |bench, cx| {
                        crate::accounts::read_on(bench, &place, cx);
                        super::change_fields(bench, cx, |fields, _| {
                            fields.setup.accounts_host = place;
                        });
                    });
                }),
            )
        });
        div()
            .flex()
            .flex_col()
            .children(picker)
            .child(super::accounts::list_on(
                bench,
                &active_place,
                agent.kind,
                this,
                cx,
            ))
            .into_any_element()
    });
    let runs_row = match (bench.reads.catalog.kind(agent.kind)).filter(|entry| entry.custom) {
        Some(own) => custom_command(agent, own, fields, this, cx),
        None => runs(bench, agent, fields, this, cx),
    };
    div()
        .pl(px(48.))
        .pr(SPACE_4)
        .pb(SPACE_2)
        .border_b(theme::border())
        .border_color(t.line_soft)
        .child(part(t!("Installed on"), hosts.into_any_element()))
        .children(accounts.map(|accounts| part(t!("Accounts"), accounts)))
        .child(part(t!("Runs"), runs_row))
        .into_any_element()
}

/// The program the agent's account in use starts, with the way to point it at another.
fn runs(
    bench: &Workbench,
    agent: &Agent,
    fields: &Fields,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let Some(profile) = bench.accounts.current(agent.kind).cloned() else {
        return div()
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_secondary)
            .child(t!("{program} from PATH", program = agent.kind))
            .into_any_element();
    };
    if fields.editing.as_deref() == Some(profile.id.as_str()) {
        let (save, cancel) = (this.clone(), this.clone());
        let input = fields.program.clone();
        return div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(ui::Field::new(&fields.program)),
            )
            .child(
                ui::Button::new("agent-program-save", t!("Save"), ui::Variant::Primary).on_click(
                    move |_, _, cx| {
                        let path = input.read(cx).value().trim().to_owned();
                        let mut profile = profile.clone();
                        profile.executable_path = (!path.is_empty()).then_some(path);
                        save.update(cx, |bench, cx| {
                            crate::accounts::save(bench, &profile, cx);
                            super::change_fields(bench, cx, |fields, _| {
                                fields.setup.editing = None
                            });
                        })
                    },
                ),
            )
            .child(
                ui::Button::new("agent-program-cancel", t!("Cancel"), ui::Variant::Ghost).on_click(
                    move |_, _, cx| {
                        cancel.update(cx, |bench, cx| {
                            super::change_fields(bench, cx, |fields, _| {
                                fields.setup.editing = None
                            });
                        })
                    },
                ),
            )
            .into_any_element();
    }
    let shown: SharedString = match &profile.executable_path {
        Some(path) => path.clone().into(),
        None => t!("{program} from PATH", program = agent.kind).into(),
    };
    let change = {
        let this = this.clone();
        ui::Button::new(
            SharedString::from(format!("agent-program-{}", agent.kind)),
            t!("Change…"),
            ui::Variant::Ghost,
        )
        .on_click(move |_, window, cx| {
            let profile = profile.clone();
            this.update(cx, |bench, cx| {
                super::change_fields(bench, cx, |fields, cx| {
                    let value = profile.executable_path.clone().unwrap_or_default();
                    fields
                        .setup
                        .program
                        .update(cx, |input, cx| input.set_value(value, window, cx));
                    fields.setup.editing = Some(profile.id.clone());
                });
            })
        })
    };
    div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_secondary)
                .child(shown),
        )
        .child(change)
        .into_any_element()
}

/// What a custom agent starts, and the way to take it away again.
fn custom_command(
    agent: &Agent,
    own: &CatalogAgent,
    fields: &Fields,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let shown: SharedString = std::iter::once(own.command.as_str())
        .chain(own.args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
        .into();
    let missing = agent.installed().next().is_none();
    let failure = (fields.removal_failure.as_ref())
        .filter(|(kind, _)| kind == agent.kind)
        .map(|(_, message)| message.clone());
    let kind = agent.kind.to_owned();
    let this = this.clone();
    let remove = ui::Button::new(
        SharedString::from(format!("agent-remove-{kind}")),
        t!("Remove"),
        ui::Variant::Outline,
    )
    .disabled(fields.busy)
    .on_click(move |_, _, cx| {
        let kind = kind.clone();
        this.update(cx, |bench, cx| remove_custom(bench, kind, cx))
    });
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(theme::mono_font())
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_secondary)
                        .child(shown),
                )
                .child(remove),
        )
        .children(missing.then(|| {
            div()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.danger)
                .child(t!(
                    "Its command was not found on this host. Check the path or remove it."
                ))
        }))
        .children(failure.map(|message| {
            div()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.danger)
                .child(message)
        }))
        .into_any_element()
}

/// Shows or hides the form for a custom agent, starting it empty.
fn toggle_form(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    if bench.agent_setup.found.is_none() {
        return;
    }
    super::change_fields(bench, cx, |fields, cx| {
        let fields = &mut fields.setup;
        if fields.busy {
            return;
        }
        fields.adding = !fields.adding;
        fields.failure = None;
        if !fields.adding {
            return;
        }
        for (input, value) in [
            (&fields.label, ""),
            (&fields.id, ""),
            (&fields.command, ""),
            (&fields.args, "acp"),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        fields
            .env
            .update(cx, |input, cx| input.set_value("", window, cx));
        fields.label.update(cx, |input, cx| input.focus(window, cx));
    });
}

/// The labelled boxes that describe a custom agent, with what went wrong and the buttons.
fn form(fields: &Fields, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let boxed = |name: &'static str, state: &Entity<InputState>, mono: bool| {
        let field = ui::Field::new(state);
        div()
            .flex()
            .flex_col()
            .gap(SPACE_1)
            .child(
                div()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(name),
            )
            .child(if mono { field.mono() } else { field })
    };
    let env_box = div()
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .child(
            div()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(t!("Environment")),
        )
        .child(
            div()
                .border(theme::border())
                .border_color(t.line)
                .rounded(theme::radius_2())
                .bg(crate::see_through::field_fill(&t))
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_primary)
                .child(Textarea::new(&fields.env).bordered(false)),
        );
    let (save, cancel) = (this.clone(), this.clone());
    div()
        .px(SPACE_4)
        .py(SPACE_3)
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .border_b(theme::border())
        .border_color(t.line_soft)
        .child(
            div()
                .flex()
                .gap(SPACE_3)
                .child(
                    div()
                        .flex_1()
                        .child(boxed(t!("Name"), &fields.label, false)),
                )
                .child(div().flex_1().child(boxed(t!("ID"), &fields.id, true))),
        )
        .child(boxed(t!("Command"), &fields.command, true))
        .child(boxed(t!("Arguments"), &fields.args, true))
        .child(env_box)
        .children(fields.failure.clone().map(|message| {
            div()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.danger)
                .child(message)
        }))
        .child(
            div()
                .flex()
                .justify_end()
                .gap(SPACE_2)
                .child(
                    ui::Button::new("agent-custom-cancel", t!("Cancel"), ui::Variant::Ghost)
                        .disabled(fields.busy)
                        .on_click(move |_, window, cx| {
                            cancel.update(cx, |bench, cx| {
                                super::change_fields(bench, cx, |fields, _| {
                                    fields.setup.adding = false;
                                    fields.setup.failure = None;
                                });
                                window.refresh();
                            })
                        }),
                )
                .child(
                    ui::Button::new(
                        "agent-custom-add",
                        if fields.busy {
                            t!("Adding…")
                        } else {
                            t!("Add")
                        },
                        ui::Variant::Primary,
                    )
                    .disabled(fields.busy)
                    .on_click(move |_, _, cx| save.update(cx, add_custom)),
                ),
        )
        .into_any_element()
}

/// Sends the form to the core, which keeps the agent and tells every client.
fn add_custom(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(fields) = super::fields(bench, cx).map(|fields| &fields.setup) else {
        return;
    };
    if fields.busy {
        return;
    }
    let typed = |input: &Entity<InputState>| input.read(cx).value().to_string();
    let env = fields.env.read(cx).value().to_string();
    let built = config_of(
        &typed(&fields.label),
        &typed(&fields.id),
        &typed(&fields.command),
        &typed(&fields.args),
        &env,
    );
    let config = match built {
        Ok(config) => config,
        Err(message) => {
            super::change_fields(bench, cx, |fields, _| fields.setup.failure = Some(message));
            return;
        }
    };
    super::change_fields(bench, cx, |fields, _| {
        fields.setup.busy = true;
        fields.setup.failure = None;
    });
    let asked = Target::here(&bench.asks).request_typed::<call::CustomAgentAdd>(config);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            super::change_fields(bench, cx, |fields, _| {
                let fields = &mut fields.setup;
                fields.busy = false;
                match &answer {
                    Ok(added) => {
                        fields.adding = false;
                        fields.failure = None;
                        fields.open = Some(added.r#type.clone());
                    }
                    Err(error) => fields.failure = Some(error.to_string()),
                }
            });
        });
    })
    .detach();
}

/// Takes a custom agent away and closes its row.
fn remove_custom(bench: &mut Workbench, kind: String, cx: &mut Context<Workbench>) {
    if super::fields(bench, cx).is_some_and(|fields| fields.setup.busy) {
        return;
    }
    super::change_fields(bench, cx, |fields, _| {
        fields.setup.busy = true;
        fields.setup.removal_failure = None;
    });
    let asked = Target::here(&bench.asks)
        .request_typed::<call::CustomAgentRemove>(RemoveParams { kind: kind.clone() });
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            super::change_fields(bench, cx, |fields, _| {
                let fields = &mut fields.setup;
                fields.busy = false;
                match &answer {
                    Ok(_) => {
                        if fields.open.as_deref() == Some(kind.as_str()) {
                            fields.open = None;
                            fields.editing = None;
                        }
                    }
                    Err(error) => fields.removal_failure = Some((kind.clone(), error.to_string())),
                }
            });
        });
    })
    .detach();
}

/// What the form says, as the agent the core adds: an empty id is made from the name.
fn config_of(
    label: &str,
    id: &str,
    command: &str,
    args: &str,
    env: &str,
) -> Result<CustomAgentConfig, String> {
    let (label, id, command) = (label.trim(), id.trim(), command.trim());
    let id = match id.is_empty() {
        true => slug(label),
        false => id.to_owned(),
    };
    if id.is_empty() {
        return Err(t!("Give it a name or an ID").to_owned());
    }
    if command.is_empty() {
        return Err(t!("Enter the command that starts it").to_owned());
    }
    let env = parse_env(env)?;
    Ok(CustomAgentConfig {
        r#type: id,
        label: (!label.is_empty()).then(|| label.to_owned()),
        command: command.to_owned(),
        args: Some(split_args(args)),
        env: (!env.is_empty()).then_some(env),
        ..CustomAgentConfig::default()
    })
}

/// `text` as an ID: lowercase letters and digits, with `-` between the words.
fn slug(text: &str) -> String {
    let mut slug = String::new();
    for character in text.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(slug.trim_end_matches('-').len());
    slug.chars().take(64).collect()
}

/// The words of `text`, split at spaces; a quoted run is one word.
fn split_args(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    for character in text.chars() {
        match (quote, character) {
            (Some(open), character) if character == open => quote = None,
            (Some(_), character) => word.push(character),
            (None, '"' | '\'') => {
                quote = Some(character);
                started = true;
            }
            (None, character) if character.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (None, character) => {
                word.push(character);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// `KEY=VALUE` pairs, one per line.
fn parse_env(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for pair in text.lines().map(str::trim).filter(|pair| !pair.is_empty()) {
        match pair.split_once('=') {
            Some((name, value)) if !name.trim().is_empty() => {
                env.insert(name.trim().to_owned(), value.trim().to_owned());
            }
            _ => {
                return Err(t!("{pair} is not KEY=VALUE", pair = pair));
            }
        }
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_made_from_the_name() {
        assert_eq!(slug("DimCode"), "dimcode");
        assert_eq!(slug("  My  Agent: v2! "), "my-agent-v2");
        assert_eq!(slug("日本語"), "");
    }

    #[test]
    fn arguments_split_at_spaces_and_keep_quotes() {
        assert_eq!(split_args("acp"), ["acp"]);
        assert_eq!(split_args("  acp   --fast "), ["acp", "--fast"]);
        assert_eq!(
            split_args(r#"serve --name "two words" '' x"#),
            ["serve", "--name", "two words", "", "x"]
        );
        assert!(split_args("   ").is_empty());
    }

    #[test]
    fn variables_are_pairs_one_per_line() {
        let env = parse_env("A=1\n B = two\nNO_PROXY=localhost,127.0.0.1\nC=x=y\n\n").unwrap();
        assert_eq!(env["A"], "1");
        assert_eq!(env["B"], "two");
        assert_eq!(env["NO_PROXY"], "localhost,127.0.0.1");
        assert_eq!(env["C"], "x=y");
        assert!(parse_env("A").is_err());
        assert!(parse_env("=x").is_err());
        assert!(parse_env("").unwrap().is_empty());
    }

    #[test]
    fn the_form_becomes_a_custom_agent() {
        let config = config_of("DimCode", " ", " dima ", "acp", "K=V").unwrap();
        assert_eq!(config.r#type, "dimcode");
        assert_eq!(config.label.as_deref(), Some("DimCode"));
        assert_eq!(config.command, "dima");
        assert_eq!(config.args, Some(vec!["acp".to_owned()]));
        assert_eq!(config.env.unwrap()["K"], "V");
        let by_id = config_of("", "dima", "dima", "", "").unwrap();
        assert_eq!((by_id.r#type.as_str(), by_id.label), ("dima", None));
        assert_eq!(by_id.args, Some(Vec::new()));
        assert!(config_of("", "", "dima", "", "").is_err());
        assert!(config_of("x", "", "  ", "", "").is_err());
    }
}
