//! Side rail masthead, project tree rows, face stacks, and surface rows.

use std::rc::Rc;

use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_calls::call;
use sikemux_calls::workspace::UpdateProjectParams;
use sikemux_view::layout::PaneKind;
use sikemux_view::prefs::{PreferenceChange, ProjectSort};
use sikemux_view::workspace::ProjectStanding;
use sikemux_wire::protocol::{AgentGroup, AgentStatus};

use super::hosts::project_glyph;
use super::Rail;
use crate::agents::rows::AgentRow;
use crate::copies::Folded;
use crate::icons::Icon;
use crate::theme::{
    radius_1, radius_2, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, TEXT_3XS, TEXT_SM, TEXT_XS,
    TEXT_XS_H,
};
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
    let active = !bench.settings.read(cx).is_open()
        && in_front
            .as_ref()
            .is_some_and(|copy| bench.strip() == Some(Strip::Project(copy.project.clone())));
    let agents = bench.agents_of_folded(folded);
    let key = folded.key();
    let menu = project_menu(bench, folded, cx);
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
    let shared = (front.as_ref()).and_then(|copy| {
        bench
            .project_on(&copy.place, &copy.project)?
            .shared
            .as_ref()
    });
    let mark = match shared.filter(|shared| !shared.name.is_empty()) {
        Some(shared) => ui::org_mark(&shared.name, &shared.org, 14., cx).into_any_element(),
        None => project_glyph(13., cx).into_any_element(),
    };
    let status = rollup(bench, folded, cx);
    let copy_note = crate::copies::copy_note(bench, folded, cx);
    let clone_note = crate::copies::clone_note(bench, folded, cx);
    let (held_tip, where_held) = crate::copies::where_held(bench, folded, named_alike, cx);
    let faces_budget = project_faces_budget(
        bench.rail_width(Rail::Side),
        status.is_some(),
        copy_note.is_some(),
        clone_note.is_some(),
        where_held.as_ref().map_or(0., |(_, width)| *width),
    );
    let go = {
        let (front, identity) = (front, folded.identity.clone());
        cx.listener(move |bench, _, _, cx| {
            if let Some(front) = &front {
                bench.go_to_copy(front, identity.as_deref(), cx)
            }
        })
    };
    let name = folded.name.clone();
    let row = Row::new(
        SharedString::from(format!("project-{key}")),
        folded.name.clone(),
    )
    .mark(16., mark)
    .quiet()
    .bold(active)
    .chosen(active)
    .padding_right(4.)
    .when(close.is_some(), |row| row.hover_padding(PROJECT_ROW, 28.))
    .tip(held_tip)
    .on_click(go)
    .children(faces(&agents, faces_budget, cx))
    .children(copy_note)
    .children(clone_note)
    .children(where_held.map(|(badge, _)| badge))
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

/// What right-clicking a project offers: the settings of the copy the person works on, its
/// copies and a copy on each host without one, and the space the rail lists this host's copy
/// under.
fn project_menu(
    bench: &Workbench,
    folded: &Folded,
    cx: &Context<Workbench>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let bench_entity = cx.weak_entity();
    let front = bench.front_copy(folded).cloned();
    let own = (folded.own.as_ref()).map(|own| own.id.clone());
    let clones: Vec<String> = folded.here().map(|project| project.id.clone()).collect();
    let identity = folded.identity.clone();
    let chosen = (bench.space_of(folded))
        .filter(|_| {
            folded.own.is_none()
                || (folded.here()).any(|project| project.space.is_some() && !project.space_followed)
        })
        .map(str::to_owned);
    let unchosen = bench.this_view().map_or_else(
        || t!("No Space").into(),
        |view| crate::space_editor::unchosen_label(&view.workspace, folded.here()),
    );
    let copies = crate::copies::copy_menu(bench, folded, cx);
    let spaces: Vec<(String, String, Option<Icon>)> =
        bench.this_view().map_or(Vec::new(), |view| {
            view.workspace
                .spaces
                .iter()
                .map(|space| {
                    (
                        space.id.clone(),
                        space.name.clone(),
                        Icon::named(&space.icon),
                    )
                })
                .collect()
        });
    move |popup, window, cx| {
        let act = |work: Rc<dyn Fn(&mut Workbench)>| {
            let bench = bench_entity.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = bench.update(cx, |bench, _| work(bench));
            }
        };
        let mut popup = match &front {
            Some(front) => {
                let front = front.clone();
                popup.item(
                    PopupMenuItem::new(t!("Project Home"))
                        .icon(Icon::Home)
                        .on_click(act(Rc::new(move |bench: &mut Workbench| {
                            bench.open_copy_settings(&front)
                        }))),
                )
            }
            None => popup,
        };
        popup = copies(popup.separator(), window, cx);
        if own.is_none() && identity.is_none() {
            return popup;
        }
        let move_to = |space: Option<String>| {
            let (own, identity, clones) = (own.clone(), identity.clone(), clones.clone());
            act(Rc::new(move |bench: &mut Workbench| {
                match (&own, &identity) {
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
                }
            }))
        };
        popup = popup.separator();
        for (space, name, glyph) in &spaces {
            let mut item = PopupMenuItem::new(name.clone())
                .checked(chosen.as_ref() == Some(space))
                .on_click(move_to(Some(space.clone())));
            if let Some(glyph) = glyph {
                item = item.icon(*glyph);
            }
            popup = popup.item(item);
        }
        if let Some(id) = &own {
            let new_space = {
                let (bench, id) = (bench_entity.clone(), id.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = bench.update(cx, |bench, cx| bench.new_space(Some(id.clone()), cx));
                }
            };
            popup = popup.item(
                PopupMenuItem::new(t!("New Workspace…"))
                    .icon(Icon::Plus)
                    .on_click(new_space),
            );
        }
        popup.separator().item(
            PopupMenuItem::new(unchosen.clone())
                .icon(Icon::Move)
                .checked(chosen.is_none())
                .on_click(move_to(None)),
        )
    }
}

const FACE_SIZE: f32 = 20.;
const FACE_STEP: f32 = 14.;
const CHIEF_FACE_STEP: f32 = 18.;
const MAX_PROJECT_FACES: usize = 5;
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

/// Up to five agents' faces, trimmed to keep the project name readable; `@Chief`'s bare mark
/// stays clear of neighboring faces while other faces overlap by 6px.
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

/// Quiet tail on the active project's Changes tree row (`5 ↑2 ↓1`), clicking syncs when ahead/behind.
fn changes_tail(bench: &Workbench, cx: &Context<Workbench>) -> Option<AnyElement> {
    let git = bench.project()?.git.as_ref()?;
    let files = match bench.feeds.in_front().git_status.as_ref() {
        Some(Ok(status)) => status.files.len() as u32,
        _ => git.files,
    };
    let (ahead, behind) = match bench.feeds.in_front().git_status.as_ref() {
        Some(Ok(status)) => (
            u32::try_from(status.ahead).unwrap_or(0),
            u32::try_from(status.behind).unwrap_or(0),
        ),
        _ => (git.ahead, git.behind),
    };
    if files == 0 && ahead == 0 && behind == 0 {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let can_sync = ahead > 0 || behind > 0;
    let tip = if can_sync {
        t!("Sync: pull, then push")
    } else {
        t!("Open Changes")
    };
    Some(
        div()
            .id("surface-changes-tail")
            .ml_auto()
            .flex_none()
            .h(px(17.))
            .px(px(5.))
            .rounded(radius_1())
            .flex()
            .items_center()
            .gap(px(5.))
            .cursor_pointer()
            .text_size(crate::theme::ui_text(TEXT_3XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_tertiary)
            .hover(move |style| style.bg(t.surface_hover).text_color(t.text_secondary))
            .tooltip(ui::tooltip(tip))
            .clicks(cx.listener(move |bench, _, _, cx| {
                cx.stop_propagation();
                if can_sync {
                    bench.sync_git(cx);
                } else {
                    bench.open_git(cx);
                }
            }))
            .when(files > 0, |tail| tail.child(files.to_string()))
            .when(ahead > 0, |tail| {
                tail.child(
                    div()
                        .flex()
                        .items_center()
                        .text_color(t.live)
                        .child(ui::icon(Icon::ArrowUp, 9.).text_color(t.live))
                        .child(ahead.to_string()),
                )
            })
            .when(behind > 0, |tail| {
                tail.child(
                    div()
                        .flex()
                        .items_center()
                        .text_color(t.warn)
                        .child(ui::icon(Icon::ArrowDown, 9.).text_color(t.warn))
                        .child(behind.to_string()),
                )
            })
            .into_any_element(),
    )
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
    for (index, surface) in crate::pane_kind::SURFACES.into_iter().enumerate() {
        let (kind, command) = (surface.kind, surface.command);
        let bench = bench.clone();
        let git_tail = (kind == PaneKind::Git)
            .then(|| changes_tail(workbench, cx))
            .flatten();
        let keys = if git_tail.is_some() {
            None
        } else {
            keymap::hint(command, cx)
        };
        let row = tree_row(
            SharedString::from(format!("surface-{index}")),
            crate::pane_kind::of(kind).icon,
            surface.label,
            Some(kind) == front,
            false,
            keys,
            cx,
        )
        .children(git_tail)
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
    let pages = crate::workbench::actions::FocusPages::ID;
    let pages = tree_row(
        "surface-pages".into(),
        Icon::Presentation,
        n!("Artifacts"),
        false,
        false,
        keymap::hint(pages, cx),
        cx,
    )
    .clicks(move |_, window, cx| keymap::dispatch(pages, window, cx));
    let pages = keyed.row("surface-pages", t!("Artifacts"), pages, cx);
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
