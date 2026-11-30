//! The language the app speaks; the folders the person keeps projects in, and how deep each is
//! searched; sending the project in front, with its chats and tabs, to another host; and whether
//! the person's settings and skills follow them to their other hosts.

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    div, px, AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement,
    PathPromptOptions, SharedString, Styled, Subscription, Window,
};
use sikemux_calls::call;
use sikemux_calls::project_roots::ResolveParams;
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::prefs::{ProjectRoot, MAX_PROJECT_DEPTH};

use crate::core;
use crate::icons::Icon;
use crate::settings::index::Page::General;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::settings::Settings;
use crate::theme::{self, Tokens, SPACE_1, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, TEXT_XS};
use crate::ui;
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const NOTIFICATIONS: &[crate::settings::index::Entry] = &[
    crate::settings::index::section(
        crate::settings::index::Page::General,
        "Notifications",
        "notification alert badge dock permission finished",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::General,
        "Notifications",
        "Notify when an agent needs you",
        "notification alert badge dock permission finished",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::General,
        "Notifications",
        "Notify when a goal moves",
        "notification goal slice landed finished eta slipped progress",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::General,
        "Notifications",
        "Test notification",
        "notification sound permission send try",
    ),
];

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        General,
        "Project folders",
        "repos repositories directories roots scan depth index picker",
    ),
    section(
        General,
        "Language",
        "language locale translation español deutsch français 中文 日本語 한국어 русский português",
    ),
    section(General, "Startup", ""),
    row(
        General,
        "Startup",
        "Restore agent tabs",
        "resume reopen startup",
    ),
    section(
        General,
        "Session transfer",
        "send move copy host machine chats tabs another server transfer",
    ),
    section(
        General,
        "Sync settings and skills across your hosts",
        "sync settings skills themes shortcuts hosts machines follow",
    ),
];

/// How wide the project folders' "Index itself" and depth columns are.
const INDEX_COLUMN: f32 = 104.;
const DEPTH_COLUMN: f32 = 108.;

/// The folder being added: its path as typed, how deep to search it, and
/// whether it is a project itself.
pub struct Fields {
    path: Entity<InputState>,
    depth: u32,
    itself: bool,
    _entering: Subscription,
    transfer: Transfer,
    language: rows::Choice,
}

/// Where the project in front is to go, and how, and what came of the last send.
#[derive(Default)]
struct Transfer {
    host: Option<String>,
    moving: bool,
    uncommitted: bool,
    sending: bool,
    said: Option<SharedString>,
}

/// Notes that a send went out, with none, or came back, with what it said.
pub fn sent(bench: &mut Workbench, said: Option<SharedString>, cx: &mut App) {
    change_fields(bench, cx, |fields, _| {
        fields.transfer.sending = said.is_none();
        fields.transfer.said = said;
    });
}

pub(super) fn make(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let path =
        cx.new(|cx| InputState::new(window, cx).placeholder(t!("~/proj    or    /Users/me/work")));
    let entering = cx.subscribe_in(&path, window, |bench, _, event: &InputEvent, window, cx| {
        if matches!(event, InputEvent::PressEnter { .. }) {
            add_typed(bench, window, cx);
        }
    });
    let fields = Fields {
        language: language(bench, window, cx),
        path,
        depth: 1,
        itself: false,
        _entering: entering,
        transfer: Transfer::default(),
    };
    super::change_pages(bench, cx, |pages, _| pages.general = Some(fields));
}

/// The languages offered, the system's first, and a choice that speaks the one picked.
fn language(bench: &Workbench, window: &mut Window, cx: &mut Context<Workbench>) -> rows::Choice {
    let languages = crate::i18n::LANGUAGES;
    let labels = [t!("Same as the system"), "English"]
        .into_iter()
        .chain(languages.iter().map(|language| language.name))
        .collect::<Vec<_>>();
    let chosen = match bench.preferences().language.as_deref() {
        None => 0,
        Some(code) => (languages.iter())
            .position(|language| language.code == code)
            .map_or(1, |at| at + 2),
    };
    rows::Choice::new(
        labels,
        chosen,
        move |bench, at, _| {
            let code = match at {
                0 => None,
                1 => Some("en".to_owned()),
                at => languages
                    .get(at - 2)
                    .map(|language| language.code.to_owned()),
            };
            crate::settings::set(bench, PreferenceChange::Language(code))
        },
        window,
        cx,
    )
}

/// Changes the list of project folders in the core.
fn change(bench: &Workbench, edit: impl FnOnce(&mut Vec<ProjectRoot>)) {
    let mut roots = bench.preferences().project_roots.clone();
    edit(&mut roots);
    crate::settings::set(bench, PreferenceChange::ProjectRoots(roots));
}

/// Changes the add row and the project's move, and draws the pages again.
fn change_fields<R>(
    bench: &Workbench,
    cx: &mut App,
    change: impl FnOnce(&mut Fields, &mut Context<Settings>) -> R,
) -> Option<R> {
    super::change_form(bench, cx, |pages| pages.general.as_mut(), change)
}

/// Adds a folder with the depth and choice the add row holds, and clears it.
fn add(bench: &mut Workbench, path: String, window: &mut Window, cx: &mut Context<Workbench>) {
    let Some((depth, itself)) = change_fields(bench, cx, |fields, cx| {
        let chosen = (fields.depth, fields.itself);
        fields.depth = 1;
        fields.itself = false;
        fields
            .path
            .update(cx, |input, cx| input.set_value("", window, cx));
        chosen
    }) else {
        return;
    };
    change(bench, |roots| {
        if !roots.iter().any(|root| root.path == path) {
            roots.push(ProjectRoot {
                path,
                depth,
                self_index: itself,
            });
        }
    });
}

/// Adds the typed folder once the core says it is one.
fn add_typed(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let typed = super::state(bench, cx).and_then(|pages| pages.general.as_ref());
    let Some(typed) = typed.map(|fields| fields.path.read(cx).value().trim().to_owned()) else {
        return;
    };
    if typed.is_empty() {
        return;
    }
    let asks = bench.asks.clone();
    cx.spawn_in(window, async move |bench, cx| {
        let asked = core::Target::here(&asks)
            .request_typed::<call::ResolvePath>(ResolveParams { path: typed });
        let Ok(resolved) = asked.await else {
            return;
        };
        if resolved.kind.as_deref() != Some("dir") {
            return;
        }
        let path = resolved.path;
        let _ = bench.update_in(cx, |bench, window, cx| add(bench, path, window, cx));
    })
    .detach();
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(fields) = &pages.general else {
        return Vec::new();
    };
    let t = Tokens::get(cx).clone();
    let roots = bench.preferences().project_roots.clone();
    let listed = roots.iter().map(|root| {
        let key: SharedString = root.path.clone().into();
        let (itself, deeper, remove) = (this.clone(), this.clone(), this.clone());
        let (path_a, path_b, path_c) = (root.path.clone(), root.path.clone(), root.path.clone());
        div()
            .flex()
            .items_center()
            .gap(SPACE_3)
            .px(SPACE_4)
            .py(SPACE_2)
            .border_b(crate::theme::border())
            .border_color(t.line_soft)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::mono_font())
                    .text_size(crate::theme::ui_text(TEXT_XS))
                    .text_color(t.text_primary)
                    .child(crate::ui::path::tilde(
                        &root.path,
                        crate::ui::path::this_home().as_deref(),
                    )),
            )
            .child(
                div().w(px(INDEX_COLUMN)).flex().justify_center().child(
                    Checkbox::new(SharedString::from(format!("root-itself-{key}")))
                        .accessibility_label(t!("Index itself"))
                        .checked(root.self_index)
                        .on_click(move |on: &bool, _, cx| {
                            let (on, path) = (*on, path_a.clone());
                            itself.update(cx, |bench, _| {
                                change(bench, |roots| {
                                    roots
                                        .iter_mut()
                                        .filter(|root| root.path == path)
                                        .for_each(|root| root.self_index = on)
                                })
                            })
                        }),
                ),
            )
            .child(
                div()
                    .w(px(DEPTH_COLUMN))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(ui::stepper(
                        format!("root-depth-{key}"),
                        root.depth,
                        MAX_PROJECT_DEPTH,
                        move |depth, _, cx| {
                            let path = path_b.clone();
                            deeper.update(cx, |bench, _| {
                                change(bench, |roots| {
                                    roots
                                        .iter_mut()
                                        .filter(|root| root.path == path)
                                        .for_each(|root| root.depth = depth)
                                })
                            })
                        },
                        cx,
                    ))
                    .child(
                        ui::IconButton::new(
                            SharedString::from(format!("root-remove-{key}")),
                            Icon::Close,
                            t!("Remove"),
                        )
                        .small()
                        .on_click(move |_, _, cx| {
                            let path = path_c.clone();
                            remove.update(cx, |bench, _| {
                                change(bench, |roots| roots.retain(|root| root.path != path))
                            })
                        }),
                    ),
            )
    });
    let adding = {
        let (depth_this, itself_this, browse, add_this) =
            (this.clone(), this.clone(), this.clone(), this.clone());
        let empty = fields.path.read(cx).value().trim().is_empty();
        div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .p(SPACE_4)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(div().flex_1().child(ui::Field::new(&fields.path).mono()))
                    .child(ui::stepper(
                        "add-depth",
                        fields.depth,
                        MAX_PROJECT_DEPTH,
                        move |depth, _, cx| {
                            depth_this.update(cx, |bench, cx| {
                                change_fields(bench, cx, |fields, _| fields.depth = depth);
                            })
                        },
                        cx,
                    ))
                    .child(
                        ui::IconButton::new("root-browse", Icon::Folder, t!("Browse…")).on_click(
                            move |_, window, cx| {
                                browse.update(cx, |_, cx| {
                                    let picked = cx.prompt_for_paths(PathPromptOptions {
                                        files: false,
                                        directories: true,
                                        multiple: false,
                                        prompt: None,
                                    });
                                    cx.spawn_in(window, async move |bench, cx| {
                                        if let Ok(Ok(Some(paths))) = picked.await {
                                            if let Some(path) = paths.first() {
                                                let path = path.to_string_lossy().into_owned();
                                                let _ = bench.update_in(cx, |bench, window, cx| {
                                                    add(bench, path, window, cx)
                                                });
                                            }
                                        }
                                    })
                                    .detach();
                                })
                            },
                        ),
                    )
                    .child(
                        ui::Button::new("root-add", t!("Add"), ui::Variant::Outline)
                            .icon(Icon::Plus)
                            .disabled(empty)
                            .on_click(move |_, window, cx| {
                                add_this.update(cx, |bench, cx| add_typed(bench, window, cx))
                            }),
                    ),
            )
            .child(
                Checkbox::new("root-add-itself")
                    .label(t!("Index the folder itself as a project"))
                    .checked(fields.itself)
                    .on_click(move |on: &bool, _, cx| {
                        let on = *on;
                        itself_this.update(cx, |bench, cx| {
                            change_fields(bench, cx, |fields, _| fields.itself = on);
                        })
                    }),
            )
    };
    let count = roots.len();
    let heads = (count > 0).then(|| {
        div()
            .flex()
            .items_center()
            .gap(SPACE_3)
            .px(SPACE_4)
            .pt(SPACE_2H)
            .pb(SPACE_1)
            .border_b(crate::theme::border())
            .border_color(t.line_soft)
            .child(div().flex_1().child(ui::caps(t!("Folder"), cx)))
            .child(
                div()
                    .w(px(INDEX_COLUMN))
                    .flex()
                    .justify_center()
                    .child(ui::caps(t!("Index itself"), cx)),
            )
            .child(div().w(px(DEPTH_COLUMN)).child(ui::caps(t!("Depth"), cx)))
    });
    let body = div()
        .children(heads)
        .children(listed)
        .child(adding)
        .child(rows::note(
            t!("Indexing a folder itself offers it in the picker even when it is not a repo — useful for a scratch directory."),
            cx,
        ));
    vec![
        rows::section(
            n!("Project folders"),
            Some(match count {
                1 => t!("1 folder").into(),
                count => t!("{count} folders", count = count).into(),
            }),
            Some(t!("Each folder is scanned for git repos, as deep as its depth allows.").into()),
            lit("Project folders"),
            body,
            cx,
        ),
        rows::card(
            lit("Language"),
            rows::row(
                t!("Language"),
                Some(t!(
                    "The language Sikemux's own words are in. What agents write stays as they wrote it."
                )),
                fields.language.view(),
                cx,
            ),
            cx,
        ),
        rows::section(
            n!("Startup"),
            None,
            None,
            lit("Startup"),
            rows::row(
                t!("Restore agent tabs"),
                Some(t!(
                    "Resumable tabs come back asleep and start only when selected."
                )),
                rows::switch(
                    "restore-agent-tabs",
                    PreferenceChange::RestoreAgentTabs,
                    bench.preferences().restore_agent_tabs,
                    this,
                ),
                cx,
            ),
            cx,
        ),
        rows::section(
            n!("Session transfer"),
            None,
            Some(t!("Send the project in front to another host, with its chats and tabs.").into()),
            lit("Session transfer"),
            transfer(bench, &fields.transfer, this, cx),
            cx,
        ),
        rows::card(
            lit("Sync settings and skills across your hosts"),
            rows::row(
                t!("Sync settings and skills across your hosts"),
                Some(t!(
                    "Your shortcuts, chat and agent choices, skills and saved themes follow you to every linked host. Each host keeps the theme it shows."
                )),
                rows::switch(
                    "sync-across-hosts",
                    PreferenceChange::SyncAcrossHosts,
                    bench.preferences().sync_across_hosts,
                    this,
                ),
                cx,
            ),
            cx,
        ),
        notifications(bench, lit, this, cx),
    ]
}

fn set_transfer(this: &Entity<Workbench>, change: impl FnOnce(&mut Transfer), cx: &mut App) {
    this.update(cx, |bench, cx| {
        change_fields(bench, cx, |fields, _| change(&mut fields.transfer));
    })
}

fn transfer(
    bench: &Workbench,
    transfer: &Transfer,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let Some(project) = bench.project().cloned() else {
        return rows::note(t!("Open a project to send it to another host."), cx);
    };
    let hosts: Vec<_> = bench
        .other_hosts()
        .into_iter()
        .filter(|(.., reached, _)| *reached)
        .collect();
    let chosen = transfer
        .host
        .as_ref()
        .and_then(|key| hosts.iter().position(|(host, ..)| host == key))
        .unwrap_or(0);
    let Some((host, label, _, after)) = hosts.get(chosen).cloned() else {
        return rows::note(
            t!("Sign in to your account on another Sikemux host to link it, then send projects there."),
            cx,
        );
    };
    let keys: Vec<String> = hosts.iter().map(|(key, ..)| key.clone()).collect();
    let (pick_host, pick_way, pick_changes, send) =
        (this.clone(), this.clone(), this.clone(), this.clone());
    let moving = transfer.moving;
    let name = project.name.clone();
    let body = div()
        .flex()
        .flex_col()
        .gap(SPACE_2H)
        .p(SPACE_4)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .flex_wrap()
                .child(
                    ui::Segmented::words(
                        "transfer-host",
                        hosts.iter().map(|(_, label, ..)| (label.clone(), None)).collect(),
                        chosen,
                    )
                    .on_select(move |at: &usize, _, cx| {
                        let key = keys.get(*at).cloned();
                        set_transfer(&pick_host, |transfer| transfer.host = key, cx)
                    }),
                )
                .child(
                    ui::Segmented::words(
                        "transfer-way",
                        vec![(t!("Copy").into(), None), (t!("Move").into(), None)],
                        usize::from(moving),
                    )
                    .on_select(move |at: &usize, _, cx| {
                        let moving = *at == 1;
                        set_transfer(&pick_way, |transfer| transfer.moving = moving, cx)
                    }),
                ),
        )
        .child(
            Checkbox::new("transfer-uncommitted")
                .label(t!("Bring uncommitted changes"))
                .checked(transfer.uncommitted)
                .on_click(move |on: &bool, _, cx| {
                    let on = *on;
                    set_transfer(&pick_changes, |transfer| transfer.uncommitted = on, cx)
                }),
        )
        .child(
            div().flex().child(
                ui::Button::new(
                    "transfer-send",
                    match moving {
                        true => t!("Move {name} to {host}", name = name, host = label),
                        false => t!("Copy {name} to {host}", name = name, host = label),
                    },
                    ui::Variant::Primary,
                )
                .disabled(transfer.sending)
                .on_click({
                    let uncommitted = transfer.uncommitted;
                    move |_, _, cx| {
                        let from = send.read(cx).place();
                        let sending = crate::hosts::Sending {
                            from,
                            project: project.id.clone(),
                            name: project.name.clone(),
                            host: host.clone(),
                            label: label.clone(),
                            after: Some(after.clone()),
                            moving,
                            uncommitted,
                        };
                        send.update(cx, |bench, cx| match sending.moving {
                            true => bench.move_session_asking(sending, cx),
                            false => bench.send_session(sending, cx),
                        })
                    }
                }),
            ),
        )
        .children(transfer.said.clone().map(|said| rows::note(said, cx)))
        .child(rows::note(
            t!("Chats come along when their agent keeps them in files, as Claude and Codex do; the others stay here. A chat that came along starts on the other host's sign-in when you next send to it."),
            cx,
        ));
    body.into_any_element()
}

/// Whether Sikemux says when an agent needs the person, and a test of it.
pub fn notifications(
    bench: &Workbench,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let preferences = bench.preferences();
    let body = div()
        .child(rows::row(
            t!("Notify when an agent needs you"),
            Some(t!("While Sikemux is in the background, a notification says when an agent asks for input or finishes.")),
            rows::switch(
                "agent-notifications",
                PreferenceChange::AgentNotifications,
                preferences.agent_notifications,
                this,
            ),
            cx,
        ))
        .child(rows::row(
            t!("Notify when a goal moves"),
            Some(t!("A short notification when slices land, a goal finishes or its ETA slips, and never for what you're looking at. What needs you always notifies.")),
            rows::switch(
                "goal-notifications",
                PreferenceChange::GoalNotifications,
                preferences.goal_notifications,
                this,
            ),
            cx,
        ))
        .child(rows::row(
            t!("Test notification"),
            Some(t!("Sends one now, with its sound. The first one also has macOS ask whether Sikemux may notify you.")),
            {
                let this = this.clone();
                ui::Button::new("notification-test", t!("Send test"), ui::Variant::Outline)
                    .on_click(move |_, _, cx| this.update(cx, |_, cx| crate::notifications::test(cx)))
            },
            cx,
        ));
    rows::section(
        n!("Notifications"),
        None,
        None,
        lit("Notifications"),
        body,
        cx,
    )
}
