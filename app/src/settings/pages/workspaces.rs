//! Settings → Workspaces: one row per workspace, dragged into order and opened in place to
//! change its icon, name, org, browser profile and read-only overlap, or to delete it.

use std::collections::HashMap;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window,
};
use sikemux_view::device::AccountOrg;
use sikemux_view::workspace::SpaceInfo;

use crate::browser_profiles::{flat_input, PickerMode};
use crate::icons::Icon;
use crate::settings::index::Page::Workspaces;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::settings::Settings;
use crate::spaces::SPACE_ICONS;
use crate::theme::{
    self, radius_2, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_4, TEXT_3XS_H, TEXT_SM, TEXT_XS,
    TEXT_XS_H,
};
use crate::ui::{self, Button, Clicks, Variant};
use crate::workbench::Workbench;

pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        Workspaces,
        "Workspaces",
        "workspace spaces new reorder drag group projects",
    ),
    row(Workspaces, "Workspaces", "Icon", "workspace icon symbol"),
    row(Workspaces, "Workspaces", "Name", "rename workspace name"),
    row(
        Workspaces,
        "Workspaces",
        "Org",
        "org organization link team",
    ),
    row(
        Workspaces,
        "Workspaces",
        "Browser profile",
        "browser profile cookies sign-ins",
    ),
    row(
        Workspaces,
        "Workspaces",
        "Read-only overlap",
        "overlap context share read only",
    ),
    row(
        Workspaces,
        "Workspaces",
        "Shared context",
        "shared context project cards mission owns chief playbook memory",
    ),
    row(
        Workspaces,
        "Workspaces",
        "Delete workspace",
        "delete remove workspace",
    ),
];

/// What the page keeps between frames: the row open, each name field, and a delete asked about.
#[derive(Default)]
pub struct Fields {
    open: Option<String>,
    names: HashMap<String, (Entity<InputState>, Subscription)>,
    confirm_delete: Option<String>,
    /// A workspace just made here, whose name field takes the keys once it exists.
    focus_name: Option<String>,
}

fn spaces(bench: &Workbench) -> Vec<SpaceInfo> {
    bench
        .this_view()
        .map_or_else(Vec::new, |view| view.workspace.spaces.clone())
}

/// Whether a workspace has no name field yet, or a field is left for one deleted.
pub(super) fn stale(fields: &Fields, bench: &Workbench) -> bool {
    let spaces = spaces(bench);
    fields.names.len() != spaces.len()
        || spaces
            .iter()
            .any(|space| !fields.names.contains_key(&space.id))
}

pub(super) fn make_names(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let spaces = spaces(bench);
    let missing: Vec<SpaceInfo> = super::state(bench, cx)
        .map(|pages| {
            spaces
                .iter()
                .filter(|space| !pages.workspaces.names.contains_key(&space.id))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let made: Vec<_> = missing
        .iter()
        .map(|space| (space.id.clone(), name_field(space, window, cx)))
        .collect();
    let focus = change_fields(bench, cx, |fields, _| {
        fields
            .names
            .retain(|id, _| spaces.iter().any(|space| &space.id == id));
        fields.names.extend(made);
        let wanted = fields.focus_name.clone()?;
        let (field, _) = fields.names.get(&wanted)?;
        fields.focus_name = None;
        Some(field.clone())
    })
    .flatten();
    if let Some(field) = focus {
        field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.focus(window, cx);
        });
    }
}

fn name_field(
    space: &SpaceInfo,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> (Entity<InputState>, Subscription) {
    let field = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("Workspace name"))
            .default_value(space.name.clone())
    });
    let id = space.id.clone();
    let saving = cx.subscribe_in(&field, window, move |bench, field, event, _, cx| {
        if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
            let typed = field.read(cx).value().to_string();
            bench.name_space(&id, &typed);
        }
    });
    (field, saving)
}

fn change_fields<R>(
    bench: &Workbench,
    cx: &mut App,
    change: impl FnOnce(&mut Fields, &mut Context<Settings>) -> R,
) -> Option<R> {
    super::change_pages(bench, cx, |pages, cx| change(&mut pages.workspaces, cx))
}

/// Opens the row of `space`, or closes it when it is open.
fn toggle(bench: &Workbench, space: String, cx: &mut App) {
    change_fields(bench, cx, |fields, _| {
        fields.confirm_delete = None;
        fields.open = match fields.open.as_deref() == Some(space.as_str()) {
            true => None,
            false => Some(space),
        };
    });
}

/// Opens Settings → Workspaces with the row of `space` open.
pub fn show(
    bench: &mut Workbench,
    space: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    crate::settings::open(bench, Workspaces, window, cx);
    change_fields(bench, cx, |fields, _| {
        fields.confirm_delete = None;
        fields.open = space;
    });
}

/// Makes a workspace with a name to type over, and opens its row with the keys in its name.
pub fn add(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    crate::settings::open(bench, Workspaces, window, cx);
    let id = bench.add_space(t!("New workspace"));
    change_fields(bench, cx, |fields, _| {
        fields.confirm_delete = None;
        fields.open = Some(id.clone());
        fields.focus_name = Some(id);
    });
}

pub(super) fn header_action(this: &Entity<Workbench>) -> AnyElement {
    let this = this.clone();
    Button::new("workspaces-new", t!("New workspace"), Variant::Outline)
        .icon(Icon::Plus)
        .on_click(move |_, window, cx| {
            this.update(cx, |bench, cx| add(bench, window, cx));
        })
        .into_any_element()
}

#[derive(Clone)]
struct DraggedSpace {
    id: String,
    name: SharedString,
}

impl Render for DraggedSpace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx);
        div()
            .px(SPACE_2)
            .py(SPACE_1)
            .rounded(radius_2())
            .bg(t.surface_raised)
            .border(theme::border())
            .border_color(t.border)
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_primary)
            .child(self.name.clone())
    }
}

/// The workspace's mark: its org's logo when it is linked to one, else its icon.
fn mark(space: &SpaceInfo, orgs: &[AccountOrg], cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    if let Some(org) =
        (space.org_id.as_deref()).and_then(|wanted| orgs.iter().find(|org| org.id == wanted))
    {
        return ui::org_mark(&org.name, &org.id, 18., cx).into_any_element();
    }
    div()
        .size(px(18.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            ui::icon(Icon::named(&space.icon).unwrap_or(Icon::Folder), 14.)
                .text_color(t.text_secondary),
        )
        .into_any_element()
}

fn profile_name(bench: &Workbench, space: &SpaceInfo) -> String {
    space
        .browser_profile
        .as_deref()
        .and_then(|id| bench.browser_profile_by_id(id))
        .map(|profile| profile.name)
        .unwrap_or_else(|| bench.global_default_browser_profile().name)
}

fn project_count(bench: &Workbench, space: &str) -> usize {
    let home = sikemux_view::workspace::space_home_project_id(space);
    bench.this_view().map_or(0, |view| {
        view.workspace
            .projects
            .iter()
            .filter(|project| {
                !project.space_home && project.id != home && project.space.as_deref() == Some(space)
            })
            .count()
    })
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let fields = &pages.workspaces;
    let t = Tokens::get(cx).clone();
    let spaces = spaces(bench);
    let orgs: Vec<AccountOrg> = sikemux_corekit::accounts::shown_orgs(
        bench.this_view().and_then(|view| view.account.as_deref()),
    )
    .cloned()
    .collect();
    let rows: Vec<AnyElement> = spaces
        .iter()
        .enumerate()
        .map(|(at, space)| {
            let open = fields.open.as_deref() == Some(space.id.as_str());
            let count = project_count(bench, &space.id);
            let projects = match count {
                1 => t!("1 project").to_owned(),
                _ => t!("{count} projects", count = count),
            };
            let dragged = DraggedSpace {
                id: space.id.clone(),
                name: space.name.clone().into(),
            };
            let (toggled, id) = (this.clone(), space.id.clone());
            let dropped = this.clone();
            let header = div()
                .id(SharedString::from(format!("workspace-row-{}", space.id)))
                .role(Role::Button)
                .aria_label(SharedString::from(space.name.clone()))
                .test_support()
                .h(px(40.))
                .pl(SPACE_2)
                .pr(SPACE_4)
                .flex()
                .items_center()
                .gap(px(10.))
                .when(at > 0, |row| {
                    row.border_t(theme::border()).border_color(t.line_soft)
                })
                .cursor_pointer()
                .when(open, |row| row.bg(t.surface_chosen))
                .when(!open, |row| row.hover(move |row| row.bg(t.surface_hover)))
                .drag_over::<DraggedSpace>(move |row, _, _, _| row.bg(t.surface_hover))
                .on_drop(move |dragged: &DraggedSpace, _, cx| {
                    dropped.update(cx, |bench, _| bench.move_space_to(&dragged.id, at));
                })
                .clicks(move |_, _, cx| {
                    let id = id.clone();
                    toggled.update(cx, |bench, cx| toggle(bench, id, cx));
                })
                .child(
                    div()
                        .id(SharedString::from(format!("workspace-grip-{}", space.id)))
                        .w(px(14.))
                        .h(px(24.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_grab()
                        .child(ui::icon(Icon::Grip, 12.).text_color(t.text_tertiary))
                        .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone())),
                )
                .child(mark(space, &orgs, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(space.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(ui::icon(Icon::Globe, 12.).text_color(t.icon_quiet))
                        .child(profile_name(bench, space)),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(76.))
                        .text_right()
                        .whitespace_nowrap()
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(projects),
                )
                .child(rows::chevron(
                    format!("workspace-chevron-{}", space.id),
                    open,
                    cx,
                ));
            if !open {
                return header.into_any_element();
            }
            div()
                .flex()
                .flex_col()
                .child(header)
                .child(detail(bench, fields, space, &spaces, &orgs, this, cx))
                .into_any_element()
        })
        .collect();
    let body = match rows.is_empty() {
        true => rows::note(
            t!(
                "No workspaces yet. New workspace groups projects under an org and a browser profile."
            ),
            cx,
        ),
        false => div().flex().flex_col().children(rows).into_any_element(),
    };
    vec![rows::section(
        t!("Workspaces"),
        None,
        Some(t!("Drag a row by its grip to reorder. Click it to edit.").into()),
        lit("Workspaces"),
        body,
        cx,
    )]
}

fn detail(
    bench: &Workbench,
    fields: &Fields,
    space: &SpaceInfo,
    spaces: &[SpaceInfo],
    orgs: &[AccountOrg],
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let line = |label: &'static str, sub: Option<SharedString>, control: AnyElement| {
        div()
            .flex()
            .items_start()
            .gap(SPACE_4)
            .child(
                div()
                    .w(px(150.))
                    .flex_none()
                    .pt(px(5.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::ui_text(TEXT_XS_H))
                            .text_color(t.text_secondary)
                            .child(label),
                    )
                    .when_some(sub, |col, sub| {
                        col.child(
                            div()
                                .text_size(theme::ui_text(TEXT_3XS_H))
                                .text_color(t.text_tertiary)
                                .child(sub),
                        )
                    }),
            )
            .child(div().flex_1().min_w_0().child(control))
    };
    let name = fields
        .names
        .get(&space.id)
        .map(|(field, _)| {
            flat_input(field, 30., TEXT_SM, cx)
                .max_w(px(380.))
                .into_any_element()
        })
        .unwrap_or_else(|| div().h(px(30.)).into_any_element());
    let profile = crate::browser_profiles::profile_picker_trigger(
        SharedString::from(format!("workspace-profile-{}", space.id)),
        bench,
        this.downgrade(),
        PickerMode::Space {
            space_id: space.id.clone(),
            space_name: space.name.clone(),
            current_profile_id: space.browser_profile.clone(),
        },
        Anchor::TopLeft,
        false,
    )
    .into_any_element();
    div()
        .pl(px(54.))
        .pr(SPACE_4)
        .pt(px(14.))
        .pb(px(18.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(line(t!("Icon"), None, icons(space, this, cx)))
        .child(line(t!("Name"), None, name))
        .when(!orgs.is_empty(), |col| {
            col.child(line(
                t!("Org"),
                Some(t!("Its projects join this org's team").into()),
                org_picker(space, orgs, this),
            ))
        })
        .child(line(t!("Browser profile"), None, profile))
        .child(line(
            t!("Read-only overlap"),
            Some(t!("Agents here may read these workspaces").into()),
            overlaps(space, spaces, this, cx),
        ))
        .child(line(
            t!("Shared context"),
            Some(cards_count(project_count(bench, &space.id)).into()),
            open_shared_context(space, this),
        ))
        .child(delete_line(fields, space, this, cx))
        .into_any_element()
}

/// The icons the workspace can wear, the one it wears lit, then none.
fn icons(space: &SpaceInfo, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let choice = |icon: &'static str| {
        let worn = space.icon == icon;
        let (this, id) = (this.clone(), space.id.clone());
        div()
            .id(SharedString::from(format!(
                "workspace-icon-{}-{icon}",
                space.id
            )))
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius_2())
            .border(theme::border())
            .cursor_pointer()
            .map(|button| match worn {
                true => button.border_color(t.accent).bg(t.surface_chosen),
                false => button
                    .border_color(gpui_kit::transparent_black())
                    .hover(move |button| button.bg(t.surface_hover)),
            })
            .child(match Icon::named(icon) {
                Some(glyph) => ui::icon(glyph, 14.)
                    .text_color(if worn {
                        t.text_primary
                    } else {
                        t.text_secondary
                    })
                    .into_any_element(),
                None => ui::icon(Icon::Close, 11.)
                    .text_color(t.text_tertiary)
                    .into_any_element(),
            })
            .clicks(move |_, _, cx| {
                this.update(cx, |bench, _| bench.set_space_icon(&id, icon));
            })
    };
    div()
        .flex()
        .flex_wrap()
        .gap(px(2.))
        .max_w(px(380.))
        .children(SPACE_ICONS.into_iter().map(choice))
        .child(choice(""))
        .into_any_element()
}

fn org_picker(space: &SpaceInfo, orgs: &[AccountOrg], this: &Entity<Workbench>) -> AnyElement {
    let linked = (space.org_id.as_deref())
        .and_then(|wanted| orgs.iter().find(|org| org.id == wanted))
        .cloned();
    let label: SharedString = match &linked {
        Some(org) => org.name.clone().into(),
        None => t!("None").into(),
    };
    let trigger = Button::new(
        SharedString::from(format!("workspace-org-{}", space.id)),
        label,
        Variant::Outline,
    )
    .trail(ui::icon(Icon::ChevronDown, 11.));
    let (this, id, orgs) = (this.downgrade(), space.id.clone(), orgs.to_vec());
    let current = space.org_id.clone();
    div()
        .flex()
        .child(ui::menu_button(
            SharedString::from(format!("workspace-org-menu-{}", space.id)),
            Anchor::TopLeft,
            trigger,
            move |mut menu, _, _| {
                let pick = |org: Option<String>| {
                    let (this, id) = (this.clone(), id.clone());
                    move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ =
                            this.update(cx, |bench, cx| bench.set_space_org(&id, org.clone(), cx));
                    }
                };
                menu = menu
                    .item(
                        gpui_kit::component::menu::PopupMenuItem::new(t!("None"))
                            .checked(current.is_none())
                            .on_click(pick(None)),
                    )
                    .separator();
                for org in &orgs {
                    menu = menu.item(
                        gpui_kit::component::menu::PopupMenuItem::new(org.name.clone())
                            .icon(Icon::Building)
                            .checked(current.as_deref() == Some(org.id.as_str()))
                            .on_click(pick(Some(org.id.clone()))),
                    );
                }
                menu
            },
        ))
        .into_any_element()
}

/// A switch for each other workspace not linked to an org, on while this one reads it.
fn overlaps(
    space: &SpaceInfo,
    spaces: &[SpaceInfo],
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let sources: Vec<&SpaceInfo> = spaces
        .iter()
        .filter(|other| other.id != space.id && other.org_id.is_none())
        .collect();
    if sources.is_empty() {
        return div()
            .pt(px(5.))
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .child(t!("No other workspace without an org to read."))
            .into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .max_w(px(380.))
        .children(sources.into_iter().map(|source| {
            let on = space.overlap_spaces.iter().any(|id| id == &source.id);
            let (this, id, from) = (this.clone(), space.id.clone(), source.id.clone());
            div()
                .h(px(26.))
                .flex()
                .items_center()
                .gap(SPACE_2)
                .text_size(theme::ui_text(TEXT_XS_H))
                .text_color(t.text_secondary)
                .child(
                    ui::icon(Icon::named(&source.icon).unwrap_or(Icon::Folder), 13.)
                        .text_color(t.icon_quiet),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(source.name.clone()),
                )
                .child(
                    Switch::new(SharedString::from(format!(
                        "workspace-overlap-{}-{}",
                        space.id, source.id
                    )))
                    .checked(on)
                    .on_change(
                        move |_: &bool, _: &mut Window, cx: &mut App| {
                            this.update(cx, |bench, cx| bench.toggle_space_overlap(&id, &from, cx));
                        },
                    ),
                )
        }))
        .into_any_element()
}

/// Delete, asking right here first; the workspace's projects stay, under All workspaces.
fn cards_count(n: usize) -> String {
    match n {
        1 => t!("1 project card").to_owned(),
        n => t!("{n} project cards", n = n),
    }
}

fn open_shared_context(space: &SpaceInfo, this: &Entity<Workbench>) -> AnyElement {
    let (this, id) = (this.clone(), space.id.clone());
    let button = Button::new(
        SharedString::from(format!("workspace-shared-context-{}", space.id)),
        t!("Open in Playbook"),
        Variant::Outline,
    )
    .icon(Icon::ExternalLink)
    .on_click(move |_, window, cx| {
        let id = id.clone();
        this.update(cx, |bench, cx| {
            crate::settings::close(bench, window, cx);
            bench.open_space_memory(&id, cx);
        });
    });
    div().flex().child(button).into_any_element()
}

fn delete_line(
    fields: &Fields,
    space: &SpaceInfo,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let asking = fields.confirm_delete.as_deref() == Some(space.id.as_str());
    let row = div()
        .mt(SPACE_1)
        .pt(px(14.))
        .border_t(theme::border())
        .border_color(t.line_soft)
        .flex()
        .items_center()
        .gap(SPACE_2);
    if !asking {
        let (this, id) = (this.clone(), space.id.clone());
        return row
            .child(
                div()
                    .id(SharedString::from(format!("workspace-delete-{}", space.id)))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_size(theme::ui_text(TEXT_XS_H))
                    .text_color(t.danger)
                    .hover(|button| button.opacity(0.8))
                    .child(ui::icon(Icon::Trash, 12.).text_color(t.danger))
                    .child(t!("Delete workspace"))
                    .clicks(move |_, _, cx| {
                        let id = id.clone();
                        this.update(cx, |bench, cx| {
                            change_fields(bench, cx, |fields, _| fields.confirm_delete = Some(id));
                        });
                    }),
            )
            .into_any_element();
    }
    let (kept, gone) = (this.clone(), this.clone());
    let id = space.id.clone();
    row.child(
        div()
            .flex_1()
            .min_w_0()
            .text_size(theme::ui_text(TEXT_XS_H))
            .text_color(t.text_secondary)
            .child(t!(
                "Delete {name}? Its projects stay open under All workspaces.",
                name = space.name
            )),
    )
    .child(
        Button::new("workspace-delete-cancel", t!("Cancel"), Variant::Outline).on_click(
            move |_, _, cx| {
                kept.update(cx, |bench, cx| {
                    change_fields(bench, cx, |fields, _| fields.confirm_delete = None);
                });
            },
        ),
    )
    .child(
        Button::new("workspace-delete-yes", t!("Delete"), Variant::Primary)
            .solid(t.danger, t.danger.opacity(0.85))
            .on_click(move |_, _, cx| {
                let id = id.clone();
                gone.update(cx, |bench, cx| {
                    change_fields(bench, cx, |fields, _| {
                        fields.confirm_delete = None;
                        fields.open = None;
                    });
                    bench.delete_space(id, cx);
                });
            }),
    )
    .into_any_element()
}
