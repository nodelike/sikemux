//! Side rail masthead, project tree rows, face stacks, and surface rows.

use std::rc::Rc;

use gpui_kit::component::menu::{ContextMenuExt, PopupMenu};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, ClickEvent, ClipboardItem, Context, DismissEvent, FontWeight,
    InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Window,
};
use sikemux_calls::call;
use sikemux_calls::workspace::UpdateProjectParams;
use sikemux_view::device::AccountOrg;
use sikemux_view::layout::PaneKind;
use sikemux_view::prefs::{PreferenceChange, ProjectSort};
use sikemux_view::workspace::{ProjectInfo, ProjectStanding};
use sikemux_wire::protocol::{AgentGroup, AgentStatus};

use super::mark::{local_tip, PlaceMark};
use super::Rail;
use crate::agents::rows::AgentRow;
use crate::copies::{CopyRows, Folded, HostCopy};
use crate::hosts::Place;
use crate::icons::Icon;
use crate::org_projects::Access;
use crate::store::WindowScope;
use crate::theme::{
    radius_1, radius_2, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, TEXT_3XS, TEXT_SM, TEXT_XS,
    TEXT_XS_H,
};
use crate::toast;
use crate::ui::{self, Clicks, IconButton, Row};
use crate::workbench::{Strip, Workbench};
use crate::{keymap, tabs};

pub(super) fn masthead(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let (release, channel) = split_version(&bench.connection.version);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_1H)
        .h(px(40.))
        .pl(px(18.))
        .pr(SPACE_2)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .child(ui::icon(Icon::Logo, 14.).text_color(t.accent))
        .child(
            ui::text("Sikemux", TEXT_SM, FontWeight::SEMIBOLD)
                .text_color(t.text_primary)
                .ml(px(1.)),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .pt(px(1.))
                .child(ui::mono(format!("v{release}"), TEXT_3XS, cx))
                .children(channel.map(|channel| {
                    ui::text(channel, TEXT_3XS, FontWeight::MEDIUM)
                        .px(SPACE_1)
                        .py(px(1.))
                        .line_height(crate::theme::ui_text(TEXT_XS))
                        .border(crate::theme::border())
                        .border_color(t.line)
                        .rounded(radius_1())
                        .text_color(t.text_tertiary)
                })),
        )
        .child(
            div().ml_auto().flex_none().child(
                IconButton::new(
                    "hide-side-rail",
                    Icon::PanelLeft,
                    if bench.rails.side_open {
                        t!("Hide the side rail")
                    } else {
                        t!("Keep the side rail open")
                    },
                )
                .on_click(cx.listener(|bench, _, _, cx| bench.toggle_rail(Rail::Side, cx))),
            ),
        )
}

/// `0.4.0-nightly.10` as the release `0.4.0` and the channel `nightly 10`.
fn split_version(version: &str) -> (String, Option<String>) {
    match version.split_once('-') {
        Some((release, channel)) => (release.into(), Some(channel.replacen('.', " ", 1))),
        None => (version.into(), None),
    }
}

/// The menu that sorts the projects: the one worked in last first, the first added first, or
/// as the person drags them.
pub(super) fn project_sort(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let chosen = bench.project_sort();
    let choose = Rc::new(cx.listener(|bench, sort: &ProjectSort, _, _| {
        crate::settings::set(bench, PreferenceChange::ProjectSort(*sort));
    }));
    ui::menu_button(
        "project-sort",
        gpui_kit::Anchor::TopRight,
        IconButton::new("project-sort-button", Icon::Sort, t!("Sort projects")).small(),
        move |mut popup, _, cx| {
            popup = popup.label(t!("Sort projects"));
            for (sort, label) in [
                (ProjectSort::Recent, t!("Recent")),
                (ProjectSort::Created, t!("Created")),
                (ProjectSort::Manual, t!("Manual")),
            ] {
                let choose = choose.clone();
                let row = ui::MenuRow::new(label)
                    .when(sort == ProjectSort::Manual, |row| row.hint(t!("drag")));
                popup = popup.item(
                    row.item(cx)
                        .checked(sort == chosen)
                        .on_click(move |_, window, cx| choose(&sort, window, cx)),
                );
            }
            popup
        },
    )
    .into_any_element()
}

pub(super) fn actions<const N: usize>(
    keys: Option<SharedString>,
    buttons: [IconButton; N],
    cx: &App,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .children(keys.map(|keys| ui::kbd(keys, cx)))
        .children(buttons.map(IconButton::small))
}

pub(super) fn project_tree(
    bench: &Workbench,
    folded: &Folded,
    named_alike: bool,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let in_front = bench.copy_in_front(folded).cloned();
    let active = !bench.stage_covered(cx)
        && in_front
            .as_ref()
            .is_some_and(|copy| bench.strip() == Some(Strip::Project(copy.project.clone())));
    let mut agents = bench.agents_of_folded(folded);
    agents.retain(|agent| agent.reachable);
    let key = folded.key();
    let front = bench.front_copy(folded).cloned();
    let closing = (front.clone())
        .filter(|copy| {
            bench
                .view_at(&copy.place)
                .is_some_and(|view| view.workspace.projects.len() > 1)
        })
        .and_then(|copy| {
            let project = bench.project_on(&copy.place, &copy.project)?.clone();
            Some((copy.place, project))
        });
    let menu = project_menu(bench, folded, closing.clone(), cx);
    let menu_open = bench.rails.project_menu.clone();
    let menu = {
        let (menu_open, key, bench) = (menu_open.clone(), key.clone(), cx.weak_entity());
        move |popup, window: &mut Window, cx: &mut Context<PopupMenu>| {
            let set_open = {
                let (menu_open, key, bench) = (menu_open.clone(), key.clone(), bench.clone());
                move |open: bool, cx: &mut Context<PopupMenu>| {
                    let mut shown = menu_open.borrow_mut();
                    match open {
                        true => *shown = Some(key.clone()),
                        false if shown.as_ref() == Some(&key) => *shown = None,
                        false => return,
                    }
                    drop(shown);
                    bench.update(cx, |_, cx| cx.notify()).ok();
                }
            };
            set_open(true, cx);
            cx.subscribe_self(move |_, _: &DismissEvent, cx| set_open(false, cx))
                .detach();
            menu(popup, window, cx)
        }
    };
    let close = closing.map(|(place, project)| {
        ui::hover_actions(PROJECT_ROW)
            .top_0()
            .bottom_0()
            .child(ui::close_button(
                SharedString::from(format!("close-project-{key}")),
                t!("Close {name}", name = project.name),
                cx.listener(move |bench, _, _, cx| {
                    bench.close_project(place.clone(), project.clone(), cx)
                }),
                cx,
            ))
    });
    let project = (front.as_ref()).and_then(|copy| bench.project_on(&copy.place, &copy.project));
    let mark = PlaceMark::of_project(bench, project).draw(14., cx);
    let offline = project
        .and_then(|project| crate::servers::offline_for(bench, project))
        .map(|server| crate::servers::offline_ring(&key, server, cx));
    let status = sounding_desk(bench, folded, cx)
        .and_then(|desk| bench.sound_mark(format!("project-sound-{key}"), &desk, cx))
        .or_else(|| rollup(bench, folded, cx));
    let (offline, status) = match status {
        None => (None, offline),
        status => (offline, status),
    };
    let copy_note = crate::copies::copy_note(bench, folded, cx);
    let clone_note = crate::copies::clone_note(bench, folded, cx);
    let (held_tip, where_held) = crate::copies::where_held(bench, folded, named_alike, cx);
    let local = project.and_then(|project| local_tip(bench, project, bench.space_of(folded)));
    let tip = match (local, held_tip) {
        (Some(local), Some(held)) => Some(SharedString::from(format!("{local}\n{held}"))),
        (local, held) => local.or(held),
    };
    let ring = if offline.is_some() { 21. } else { 0. };
    let faces_budget = project_faces_budget(
        bench.rail_width(Rail::Side),
        status.is_some(),
        copy_note.is_some(),
        clone_note.is_some(),
        where_held.as_ref().map_or(0., |(_, width)| *width),
    ) - ring;
    let go = {
        let (front, identity) = (front.clone(), folded.identity.clone());
        cx.listener(move |bench, _, _, cx| {
            if let Some(front) = &front {
                bench.go_to_copy(front, identity.as_deref(), cx)
            }
        })
    };
    let in_window = (folded.here())
        .any(|held| {
            let scope = WindowScope::Project(held.id.clone());
            bench.window_on(&scope, cx).is_some()
        })
        .then(|| crate::fronts::in_another_window(format!("project-window-{key}"), cx));
    let lit = !bench.rails.lit.is_empty()
        && (front.as_ref()).is_some_and(|front| bench.rails.lit.contains(&front.project));
    let name = folded.name.clone();
    let naming = (bench.overlays.naming_project.as_ref())
        .filter(|naming| {
            (front.as_ref()).is_some_and(|front| naming.names(&front.place, &front.project))
        })
        .map(|naming| crate::rename_project::field(naming, cx));
    let row = Row::new(
        SharedString::from(format!("project-{key}")),
        folded.name.clone(),
    )
    .mark(16., mark)
    .title_view(naming)
    .quiet()
    .bold(active)
    .chosen(active)
    .padding_right(4.)
    .when(close.is_some(), |row| row.hover_padding(PROJECT_ROW, 28.))
    .tip(tip.filter(|_| menu_open.borrow().as_ref() != Some(&key)))
    .on_click(go)
    .children(in_window)
    .children(faces(&agents, faces_budget, cx))
    .children(copy_note)
    .children(clone_note)
    .children(where_held.map(|(badge, _)| badge))
    .children(offline)
    .status(status)
    .into_any_element();
    let row = crate::drag::project(
        row,
        crate::drag::DraggedProject {
            id: key.clone(),
            label: folded.name.clone().into(),
        },
        &cx.entity(),
        cx,
    )
    .into_any_element();
    let row = div()
        .id(SharedString::from(format!("project-menu-{key}")))
        .group(PROJECT_ROW)
        .relative()
        .rounded(radius_1())
        .when(lit, |row| {
            let accent = Tokens::get(cx).accent;
            row.bg(accent.opacity(0.13))
        })
        .children(ui::spot(|| format!("project-row-{name}")))
        .context_menu(ui::menu(menu))
        .child(row)
        .children(close);
    let row = (bench.rails.keyed(Rail::Side)).row(format!("project-{key}"), name, row, cx);
    div().flex().flex_col().child(row).when(active, |tree| {
        tree.pb(SPACE_1)
            .child(surfaces(bench, lit_surface(bench), cx))
    })
}

/// The surface the project tree lights: the tab rail's page while it is open, unless it
/// lists no surface or the tab in front is a surface the tab rail has no page for, such as Git.
fn lit_surface(bench: &Workbench) -> Option<PaneKind> {
    let front = bench
        .tab()
        .and_then(|tab| tabs::first_view(&tab.pane))
        .map(|(kind, _)| kind);
    let paged = front.is_none_or(|kind| crate::pane_kind::page_of(kind).is_some());
    if !(bench.rails.tab_open && paged) {
        return front;
    }
    crate::pane_kind::listed_on(bench.rails.page).or(front)
}

/// The hover group of a project's row, whose × shows on hover.
const PROJECT_ROW: &str = "project-row";

use crate::copies::MenuItems;

type BenchWork = Rc<dyn Fn(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

/// A workspace the project can be listed under: its id, name, icon, and the org it belongs to.
struct SpaceRow {
    id: String,
    name: String,
    glyph: Option<Icon>,
    org: Option<(String, String)>,
}

/// What right-clicking a project offers: starting work in it and finding it on disk, then where
/// it is listed, kept and shared, then closing it.
fn project_menu(
    bench: &Workbench,
    folded: &Folded,
    closing: Option<(Place, ProjectInfo)>,
    cx: &Context<Workbench>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let this = cx.weak_entity();
    let front = bench.front_copy(folded).cloned();
    let identity = folded.identity.clone();
    let path = match &front {
        Some(front) if front.place == Place::This => Some(front.path.clone()),
        _ => folded.own.as_ref().map(|own| own.path.clone()),
    };
    let held = match &front {
        Some(front) if front.place == Place::This => {
            folded.here().find(|held| held.id == front.project)
        }
        _ => folded.own.as_ref(),
    };
    let kept = held.is_some_and(ProjectInfo::kept_by_sikemux);
    let steady = held.filter(|held| !held.space_home && held.cloning.is_none());
    let attaches = steady
        .filter(|held| Access::of(held) == Access::Open)
        .map(|held| held.id.clone());
    let relocates = steady.filter(|_| !kept).map(|held| held.id.clone());
    let named = (front.as_ref())
        .filter(|front| {
            (bench.project_on(&front.place, &front.project))
                .is_some_and(crate::rename_project::can_rename)
        })
        .map(|front| (front.place.clone(), front.project.clone()));
    let terminals = front.as_ref().is_some_and(|front| {
        bench.runs_there(&front.place, &front.project)
            && (bench.project_on(&front.place, &front.project))
                .is_some_and(crate::run_place::has_files)
    });
    let (joins, merge_into) = front.as_ref().map_or((None, None), |front| {
        crate::merge_projects::merge_menus(bench, &front.place, &front.project, cx)
    });
    let workspaces = workspace_menu(bench, folded, cx);
    let open_on = (folded.copies.len() > 1).then(|| crate::copies::open_on_menu(bench, folded, cx));
    let copy_to = (front.is_some() && !bench.copy_targets(folded).is_empty())
        .then(|| crate::copies::copy_to_menu(bench, folded, CopyRows::Host, cx));
    let team = team_menu(bench, front.as_ref(), cx);
    let own_window = (front.as_ref())
        .filter(|front| front.place == Place::This)
        .map(|front| WindowScope::Project(front.project.clone()))
        .filter(|scope| bench.scope != *scope)
        .map(|scope| (bench.window_on(&scope, cx).is_some(), scope));
    move |mut popup, window, cx| {
        let act = |work: BenchWork| {
            let this = this.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |bench, cx| work(bench, window, cx));
            }
        };
        let mut group = false;
        if let Some(front) = &front {
            let start = |front: &HostCopy| {
                let (front, identity) = (front.clone(), identity.clone());
                move |bench: &mut Workbench, cx: &mut Context<Workbench>| {
                    bench.go_to_copy(&front, identity.as_deref(), cx);
                    (front.place.clone(), front.project.clone())
                }
            };
            let chat = start(front);
            let terminal = start(front);
            let home = front.clone();
            popup = popup
                .item(
                    ui::MenuRow::new(t!("New chat"))
                        .icon(Icon::Plus)
                        .item(cx)
                        .on_click(act(Rc::new(move |bench, window, cx| {
                            let (place, project) = chat(bench, cx);
                            bench.start_chat_on(place, &project, window, cx)
                        }))),
                )
                .when(terminals, |popup| {
                    popup.item(
                        ui::MenuRow::new(t!("New terminal"))
                            .icon(Icon::Terminal)
                            .item(cx)
                            .on_click(act(Rc::new(move |bench, _, cx| {
                                let (place, project) = terminal(bench, cx);
                                bench.new_terminal_in(place, project, cx)
                            }))),
                    )
                })
                .item(
                    ui::MenuRow::new(t!("Project Home"))
                        .icon(Icon::Home)
                        .item(cx)
                        .on_click(act(Rc::new(move |bench, _, _| {
                            bench.open_copy_settings(&home)
                        }))),
                );
            if let Some((open, scope)) = own_window.clone() {
                popup = popup.item(
                    ui::MenuRow::new(crate::fronts::window_choice(open))
                        .icon(Icon::Window)
                        .item(cx)
                        .on_click(act(Rc::new(move |bench, window, cx| {
                            bench.open_scoped(scope.clone(), window, cx)
                        }))),
                );
            }
            group = true;
        }
        if let Some(path) = &path {
            if !kept {
                let (shown, copied) = (path.clone(), path.to_string_lossy().into_owned());
                popup = popup
                    .item(
                        ui::MenuRow::new(crate::i18n::tr(ui::REVEAL))
                            .icon(Icon::Folder)
                            .item(cx)
                            .on_click(move |_, _, cx| cx.reveal_path(&shown)),
                    )
                    .item(
                        ui::MenuRow::new(t!("Copy path"))
                            .icon(Icon::Copy)
                            .item(cx)
                            .on_click(act(Rc::new(move |bench, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                                bench.notify(toast::success(t!("Path copied")), cx)
                            }))),
                    );
            }
            if let Some(id) = attaches.clone() {
                popup = popup.item(
                    ui::MenuRow::new(t!("Attach repositories…"))
                        .icon(Icon::Git)
                        .item(cx)
                        .on_click(act(Rc::new(move |bench, _, cx| {
                            bench.choose_repos(&id, cx)
                        }))),
                );
            }
            if let Some(id) = attaches.clone() {
                popup = popup.item(
                    ui::MenuRow::new(t!("Attach folder…"))
                        .icon(Icon::FolderPlus)
                        .item(cx)
                        .on_click(act(Rc::new(move |bench, _, cx| {
                            bench.choose_folders(&id, cx)
                        }))),
                );
            }
            if let Some(id) = relocates.clone().filter(|_| !path.is_dir()) {
                popup = popup.item(
                    ui::MenuRow::new(t!("Relocate folder…"))
                        .icon(Icon::Search)
                        .item(cx)
                        .on_click(act(Rc::new(move |bench, _, cx| {
                            bench.relocate_folder(&id, cx)
                        }))),
                );
            }
            group = true;
        }
        let submenus = [
            workspaces
                .clone()
                .map(|items| (Icon::Move, t!("Move to Workspace"), items)),
            open_on
                .clone()
                .map(|items| (Icon::Swap, t!("Open on"), items)),
            copy_to
                .clone()
                .map(|items| (Icon::Laptop, t!("Copy to host"), items)),
        ];
        let organize = named.is_some()
            || joins.is_some()
            || merge_into.is_some()
            || submenus.iter().any(Option::is_some)
            || team.is_some();
        if group && organize {
            popup = popup.separator();
        }
        if let Some(joins) = &joins {
            popup = joins(popup, window, cx);
        }
        if let Some(items) = merge_into.clone() {
            popup = popup.submenu_with_icon(
                Some(Icon::Merge.into()),
                t!("Merge into…"),
                window,
                cx,
                ui::menu(move |popup, window, cx| items(popup, window, cx)),
            );
        }
        if let Some((place, project)) = named.clone() {
            popup = popup.item(
                ui::MenuRow::new(t!("Rename project…"))
                    .icon(Icon::Pencil)
                    .item(cx)
                    .on_click(act(Rc::new(move |bench, window, cx| {
                        bench.rename_project(place.clone(), &project, window, cx)
                    }))),
            );
        }
        for (icon, label, items) in submenus.into_iter().flatten() {
            popup = popup.submenu_with_icon(
                Some(icon.into()),
                label,
                window,
                cx,
                ui::menu(move |popup, window, cx| items(popup, window, cx)),
            );
        }
        if let Some(team) = &team {
            popup = team(popup, window, cx);
        }
        group |= organize;
        if let Some((place, project)) = &closing {
            let (place, project) = (place.clone(), project.clone());
            if group {
                popup = popup.separator();
            }
            popup = popup.item(
                ui::MenuRow::new(t!("Close project"))
                    .icon(Icon::Close)
                    .quiet_danger()
                    .item(cx)
                    .on_click(act(Rc::new(move |bench, _, cx| {
                        bench.close_project(place.clone(), project.clone(), cx)
                    }))),
            );
        }
        popup
    }
}

/// The workspaces the rail can list `folded` under, the one it is listed under ticked, then a
/// new workspace and none.
fn workspace_menu(
    bench: &Workbench,
    folded: &Folded,
    cx: &Context<Workbench>,
) -> Option<MenuItems> {
    let own = (folded.own.as_ref()).map(|own| own.id.clone());
    let identity = folded.identity.clone();
    if own.is_none() && identity.is_none() {
        return None;
    }
    let this = cx.weak_entity();
    let clones: Vec<String> = folded.here().map(|project| project.id.clone()).collect();
    let chosen = bench.space_of(folded).map(str::to_owned);
    let view = bench.this_view();
    let inherited_from =
        view.and_then(|view| crate::spaces::inherited_parent_name(&view.workspace, folded.here()));
    let orgs = crate::servers::orgs(bench);
    let spaces: Vec<SpaceRow> = view.map_or(Vec::new(), |view| {
        (view.workspace.spaces.iter())
            .map(|space| {
                let org = (space.org_id.as_ref())
                    .and_then(|id| orgs.iter().find(|org| org.id == *id))
                    .map(|org| (org.name.clone(), org.id.clone()));
                SpaceRow {
                    id: space.id.clone(),
                    name: space.name.clone(),
                    glyph: Icon::named(&space.icon),
                    org,
                }
            })
            .collect()
    });
    Some(Rc::new(move |mut popup, _, cx| {
        let move_to = |space: Option<String>| {
            let (this, own, identity, clones) =
                (this.clone(), own.clone(), identity.clone(), clones.clone());
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |bench, _| match (&own, &identity) {
                    (Some(_), _) => {
                        for id in &clones {
                            crate::core::Target::here(&bench.asks)
                                .call_typed::<call::UpdateProject>(UpdateProjectParams::space(
                                    id.clone(),
                                    space.clone(),
                                ))
                        }
                    }
                    (None, Some(identity)) => bench.set_elsewhere_space(identity, space.clone()),
                    (None, None) => {}
                });
            }
        };
        for SpaceRow {
            id: space,
            name,
            glyph,
            org,
        } in &spaces
        {
            let checked = chosen.as_ref() == Some(space);
            let mut row = match (org, glyph) {
                (Some((org, id)), _) => {
                    ui::MenuRow::new(name.clone()).org_mark(org.clone(), id.clone())
                }
                (None, Some(glyph)) => ui::MenuRow::new(name.clone()).icon(*glyph),
                (None, None) => ui::MenuRow::new(name.clone()).icon(Icon::Briefcase),
            };
            if checked {
                if let Some(parent) = &inherited_from {
                    row = row.hint(t!("from {parent}", parent = parent));
                }
            }
            popup = popup.item(
                row.item(cx)
                    .checked(checked)
                    .on_click(move_to(Some(space.clone()))),
            );
        }
        if !spaces.is_empty() {
            popup = popup.separator();
        }
        if let Some(id) = &own {
            let (this, id) = (this.clone(), id.clone());
            popup = popup.item(
                ui::MenuRow::new(t!("New Workspace…"))
                    .icon(Icon::Plus)
                    .item(cx)
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |bench, cx| bench.new_space_for(id.clone(), cx));
                    }),
            );
        }
        popup.item(
            ui::MenuRow::new(t!("No Workspace"))
                .icon(Icon::CircleSlash)
                .item(cx)
                .checked(chosen.is_none())
                .on_click(move_to(None)),
        )
    }))
}

/// The orgs this host shows that the account holds a seat in.
/// Who sees the board of the copy in front: `Connected to <org> ›` with Pause and Disconnect
/// while an org does, else `Connect to <org>` for each org whose Team plan is paid.
fn team_menu(
    bench: &Workbench,
    front: Option<&HostCopy>,
    cx: &Context<Workbench>,
) -> Option<MenuItems> {
    let front = front?;
    let project = bench.project_on(&front.place, &front.project)?;
    let (place, folder) = (
        front.place.clone(),
        project.path.to_string_lossy().into_owned(),
    );
    let this = cx.weak_entity();
    let shared = (project.shared.clone()).filter(|shared| !shared.name.is_empty());
    let orgs: Vec<AccountOrg> = crate::servers::orgs(bench)
        .into_iter()
        .filter(|org| org.active)
        .collect();
    if shared.is_none() && (orgs.is_empty() || project.org_project.is_some()) {
        return None;
    }
    let share = {
        let (this, place, folder) = (this.clone(), place.clone(), folder.clone());
        move |org: Option<String>| {
            let (this, place, folder) = (this.clone(), place.clone(), folder.clone());
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let (place, folder, org) = (place.clone(), folder.clone(), org.clone());
                let _ = this.update(cx, |bench, cx| {
                    crate::task_share::share_project(bench, place, folder, org, None, cx)
                });
            }
        }
    };
    let pause = {
        let (this, place, folder) = (this.clone(), place.clone(), folder.clone());
        move |paused: bool, org: String| {
            let (this, place, folder) = (this.clone(), place.clone(), folder.clone());
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let (place, folder, org) = (place.clone(), folder.clone(), org.clone());
                let _ = this.update(cx, |bench, cx| {
                    crate::task_share::pause_project(bench, place, folder, paused, org, cx)
                });
            }
        }
    };
    let known = (project.org_match_hint.as_ref()).map(|hint| hint.org_id.clone());
    let project = project.id.clone();
    Some(Rc::new(move |mut popup, window, cx| match &shared {
        Some(shared) => {
            let (share, pause, shared) = (share.clone(), pause.clone(), shared.clone());
            popup.submenu_with_icon(
                Some(Icon::Users.into()),
                t!("Connected to {org}", org = shared.name),
                window,
                cx,
                ui::menu(move |popup, _, cx| {
                    popup
                        .item(
                            ui::MenuRow::new(match shared.paused {
                                true => t!("Resume"),
                                false => t!("Pause"),
                            })
                            .icon(match shared.paused {
                                true => Icon::Run,
                                false => Icon::Pause,
                            })
                            .item(cx)
                            .on_click(pause(!shared.paused, shared.name.clone())),
                        )
                        .item(
                            ui::MenuRow::new(t!("Disconnect"))
                                .icon(Icon::Unlink)
                                .item(cx)
                                .on_click(share(None)),
                        )
                }),
            )
        }
        None => {
            for org in &orgs {
                let known = known.as_ref() == Some(&org.id);
                let label = match known {
                    true => t!("Connect to {org}…", org = org.name),
                    false => t!("Connect to {org}", org = org.name),
                };
                let row = ui::MenuRow::new(label)
                    .org_mark(org.name.clone(), org.id.clone())
                    .item(cx);
                popup = popup.item(match known {
                    true => {
                        let (this, place, project) = (this.clone(), place.clone(), project.clone());
                        row.on_click(move |_, _, cx| {
                            let place = place.clone();
                            let _ =
                                this.update(cx, |bench, cx| bench.ask_connect(place, &project, cx));
                        })
                    }
                    false => row.on_click(share(Some(org.id.clone()))),
                });
            }
            popup
        }
    }))
}

const FACE_SIZE: f32 = 20.;
const FACE_STEP: f32 = 14.;
const CHIEF_FACE_STEP: f32 = 18.;
const MAX_PROJECT_FACES: usize = 3;
const MIN_PROJECT_TITLE_WIDTH: f32 = 76.;

pub(super) fn face_step(prev_chief: bool, curr_chief: bool) -> f32 {
    if prev_chief || curr_chief {
        CHIEF_FACE_STEP
    } else {
        FACE_STEP
    }
}

pub(super) fn faces_stack_width(agents: &[AgentRow], shown: usize) -> f32 {
    let mut prev_chief: Option<bool> = None;
    let mut width = 0.;
    for agent in agents.iter().take(shown) {
        width = match prev_chief {
            Some(prev) => width + face_step(prev, agent.chief),
            None => FACE_SIZE,
        };
        prev_chief = Some(agent.chief);
    }
    width
}

pub(super) fn faces_more_width(more: usize) -> f32 {
    if more == 0 {
        return 0.;
    }
    let digits = (more.checked_ilog10().unwrap_or(0) + 1) as f32;
    3. + 6.5 * (1. + digits)
}

pub(super) fn project_faces_budget(
    rail_width: f32,
    has_status: bool,
    has_copy_note: bool,
    has_clone_note: bool,
    where_held_width: f32,
) -> f32 {
    let row_width = (rail_width - 20.).max(0.);
    let left = 6. + 16. + 8.;
    let right = if has_status { 28. } else { 4. };
    let mut reserved = left + right + MIN_PROJECT_TITLE_WIDTH;
    if has_copy_note {
        reserved += 8. + 72.;
    }
    if has_clone_note {
        reserved += 8. + 72.;
    }
    if where_held_width > 0. {
        reserved += 8. + where_held_width;
    }
    (row_width - reserved - 8.).max(0.)
}

pub(super) fn visible_faces(agents: &[AgentRow], max_width: f32) -> usize {
    let cap = agents.len().min(MAX_PROJECT_FACES);
    for shown in (1..=cap).rev() {
        let width =
            faces_stack_width(agents, shown) + faces_more_width(agents.len().saturating_sub(shown));
        if width <= max_width {
            return shown;
        }
    }
    0
}

/// Up to three agents' faces, then how many more there are, trimmed to keep the project name
/// readable; `@Chief`'s bare mark stays clear of neighboring faces while other faces overlap by 6px.
pub(super) fn faces(agents: &[AgentRow], max_width: f32, cx: &App) -> Option<AnyElement> {
    let shown = visible_faces(agents, max_width);
    if shown == 0 {
        return None;
    }
    let more = agents.len().saturating_sub(shown);
    let t = Tokens::get(cx);
    let mut x = 0.;
    let mut prev_chief: Option<bool> = None;
    let mut marks = Vec::with_capacity(shown);
    for agent in agents.iter().take(shown) {
        if let Some(prev) = prev_chief {
            x += face_step(prev, agent.chief);
        }
        prev_chief = Some(agent.chief);
        marks.push(
            ui::mark_box(FACE_SIZE, agent.mark(FACE_SIZE, cx))
                .absolute()
                .top_0()
                .left(px(x)),
        );
    }
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(3.))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .h(px(FACE_SIZE))
                    .w(px(x + FACE_SIZE))
                    .children(marks),
            )
            .when(more > 0, |faces| {
                faces.child(
                    ui::text(format!("+{more}"), TEXT_3XS, FontWeight::MEDIUM)
                        .font_features(crate::theme::tabular())
                        .text_color(t.text_tertiary),
                )
            })
            .into_any_element(),
    )
}

/// A desk of the project's agents, on any host that holds it, with a page making sound.
fn sounding_desk(bench: &Workbench, folded: &Folded, cx: &App) -> Option<String> {
    let audible = bench.desks.read(cx).audible_desks();
    audible.into_iter().find(|desk| {
        bench.agent_by_id(desk).is_some_and(|agent| {
            (folded.copies.iter())
                .any(|copy| copy.place == agent.place && copy.project == agent.project)
        })
    })
}

/// How a project's open agents stand together on every host that holds it: at work while any of
/// them works, else amber while the core says it needs the person, else done; none while all idle.
fn rollup(bench: &Workbench, folded: &Folded, cx: &App) -> Option<gpui_kit::AnyElement> {
    let key = format!("project:{}", folded.key());
    let working = (folded.copies.iter()).any(|copy| {
        bench.view_at(&copy.place).is_some_and(|view| {
            (view.inbox.projects.get(&copy.project)).is_some_and(|rolled| rolled.working)
        })
    });
    if working {
        return ui::status_mark(&key, AgentStatus::Working, cx);
    }
    let needs_you = (folded.copies.iter())
        .filter_map(|copy| bench.project_on(&copy.place, &copy.project))
        .any(|project| project.standing == ProjectStanding::NeedsYou);
    if needs_you {
        return ui::status_mark(&key, AgentStatus::Blocked, cx);
    }
    let done = (folded.copies.iter()).any(|copy| {
        bench.view_at(&copy.place).is_some_and(|view| {
            (view.inbox.projects.get(&copy.project))
                .is_some_and(|rolled| rolled.group == AgentGroup::Done)
        })
    });
    done.then(|| ui::status_mark(&key, AgentStatus::Done, cx))
        .flatten()
}

/// The project's surfaces, its pages and its Playbook, hung off a spine with a tick to each, the
/// one in front lit.
fn surfaces(
    workbench: &Workbench,
    front: Option<PaneKind>,
    cx: &Context<Workbench>,
) -> impl IntoElement {
    let keyed = workbench.rails.keyed(Rail::Side);
    let bench = cx.entity().downgrade();
    let mut rows: Vec<AnyElement> = Vec::new();
    let has_repos = (workbench.project())
        .is_none_or(|project| project.has_local_repos() || project.cloning.is_some());
    for (index, surface) in crate::pane_kind::SURFACES.into_iter().enumerate() {
        let (kind, command) = (surface.kind, surface.command);
        let nothing_here = match kind {
            PaneKind::Git => !has_repos,
            PaneKind::Files => !workbench.shows_files(),
            _ => false,
        };
        if nothing_here && front != Some(kind) {
            continue;
        }
        let bench = bench.clone();
        let keys = keymap::hint(command, cx);
        let row = tree_row(
            SharedString::from(format!("surface-{index}")),
            crate::pane_kind::of(kind).icon,
            surface.label,
            Some(kind) == front,
            false,
            keys,
            cx,
        )
        .clicks(move |_, window, cx| {
            if let Some(page) = crate::pane_kind::page_of(kind) {
                let _ = bench.update(cx, |bench, cx| {
                    if bench.rails.tab_open {
                        bench.show_rail_page(page, cx);
                    }
                });
            }
            keymap::dispatch(command, window, cx);
        });
        rows.push(
            keyed
                .row(
                    format!("surface-{index}"),
                    crate::i18n::tr(surface.label),
                    row,
                    cx,
                )
                .into_any_element(),
        );
    }
    let in_library = workbench.screen() == Some(crate::stage_screen::Screen::Library);
    let library = bench.clone();
    let pages = tree_row(
        "surface-library".into(),
        Icon::Library,
        n!("Library"),
        in_library,
        false,
        None,
        cx,
    )
    .clicks(move |_, _, cx| {
        let _ = library.update(cx, |bench, cx| bench.show_library(cx));
    });
    let pages = keyed.row("surface-library", t!("Library"), pages, cx);
    let playbook = crate::workbench::actions::FocusPlaybook::ID;
    let playbook = tree_row(
        "surface-playbook".into(),
        Icon::Home,
        n!("Home"),
        front == Some(PaneKind::ProjectSettings),
        true,
        keymap::hint(playbook, cx),
        cx,
    )
    .clicks(move |_, window, cx| keymap::dispatch(playbook, window, cx));
    let playbook = keyed.row("surface-playbook", t!("Home"), playbook, cx);
    div()
        .flex()
        .flex_col()
        .ml(px(13.5))
        .py(SPACE_0)
        .pr(SPACE_1H)
        .children(rows)
        .child(pages)
        .child(playbook)
}

const TREE_ROW_HEIGHT: f32 = 25.;
const TREE_BRANCH_WIDTH: f32 = 9.;
const TREE_ELBOW_RADIUS: f32 = 4.;
const TREE_ICON_SLOT: f32 = 16.;

pub(super) fn tree_branch(left: f32, row_height: f32, tail: bool, t: &Tokens) -> Vec<AnyElement> {
    let mid = (row_height - 1.) / 2.;
    let spine = div().absolute().left(px(left)).top_0();
    if tail {
        vec![spine
            .w(px(TREE_BRANCH_WIDTH))
            .h(px(mid + 1.))
            .border_l(crate::theme::border())
            .border_b(crate::theme::border())
            .border_color(t.tree_spine)
            .rounded_bl(px(TREE_ELBOW_RADIUS))
            .into_any_element()]
    } else {
        vec![
            spine
                .bottom_0()
                .w(px(1.))
                .bg(t.tree_spine)
                .into_any_element(),
            div()
                .absolute()
                .left(px(left))
                .top(px(mid))
                .w(px(TREE_BRANCH_WIDTH))
                .h(px(1.))
                .bg(t.tree_tick)
                .into_any_element(),
        ]
    }
}

/// One row of a project's tree; the `tail` ends the spine.
pub(super) fn tree_row(
    id: SharedString,
    glyph: Icon,
    label: &'static str,
    lit: bool,
    tail: bool,
    keys: Option<SharedString>,
    cx: &Context<Workbench>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let t = Tokens::get(cx).clone();
    div()
        .id(id)
        .relative()
        .h(px(TREE_ROW_HEIGHT))
        .pr(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .rounded(radius_2())
        .text_color(if lit { t.accent } else { t.text_tertiary })
        .when(!lit, |row| {
            row.hover(move |style| style.text_color(t.text_primary))
        })
        .children(tree_branch(0., TREE_ROW_HEIGHT, tail, &t))
        .child(div().w(px(TREE_BRANCH_WIDTH)).flex_none())
        .child(ui::mark_box(
            TREE_ICON_SLOT,
            ui::icon(glyph, 13.).text_color(if lit { t.live } else { t.text_tertiary }),
        ))
        .child(ui::text(crate::i18n::tr(label), TEXT_XS_H, FontWeight::MEDIUM).letter_spacing(0.01))
        .when_some(keys, |row, keys| {
            let keys = ui::kbd(keys, cx).when(lit, |keys| keys.text_color(t.accent));
            row.child(
                div()
                    .ml_auto()
                    .when(!lit, |keys| keys.opacity(0.5))
                    .child(keys),
            )
        })
}
