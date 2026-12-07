//! The workspace chief row and the workspace context menu.

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    div, AnyElement, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Window,
};
use sikemux_view::device::AccountOrg;
use sikemux_wire::protocol::{AgentGroup, AgentStatus};

use crate::icons::Icon;
use crate::theme::{Tokens, SPACE_1};
use crate::ui::{self, IconButton, Row};
use crate::workbench::{Strip, Workbench};

/// What a right click on the workspace `space` offers: its name, icon, profile and org.
pub(crate) fn workspace_menu(
    bench: &Workbench,
    space: &str,
    cx: &mut Context<Workbench>,
) -> Option<impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static> {
    let spaces = &bench.this_view()?.workspace.spaces;
    let known = spaces.iter().find(|known| known.id == space)?;
    let orgs: Vec<AccountOrg> = sikemux_corekit::accounts::shown_orgs(
        bench.this_view().and_then(|view| view.account.as_deref()),
    )
    .cloned()
    .collect();
    let all_spaces: Vec<(String, String, bool)> = spaces
        .iter()
        .map(|known| (known.id.clone(), known.name.clone(), known.org_id.is_some()))
        .collect();
    let (space, name, icon) = (known.id.clone(), known.name.clone(), known.icon.clone());
    let (profile, org_id, overlaps) = (
        known.browser_profile.clone(),
        known.org_id.clone(),
        known.overlap_spaces.clone(),
    );
    let bench = cx.entity();
    Some(
        move |popup, window: &mut Window, cx: &mut Context<PopupMenu>| {
            space_menu(
                popup,
                window,
                cx,
                &bench,
                &space,
                &name,
                &icon,
                profile.as_deref(),
                org_id.as_deref(),
                &overlaps,
                &all_spaces,
                &orgs,
            )
        },
    )
}

/// Calm top-level entry for the active Space's entourage `@Chief` and Space Playbook.
pub(super) fn space_chief_row(
    bench: &Workbench,
    space: &sikemux_view::workspace::SpaceInfo,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let home_id = sikemux_view::workspace::space_home_project_id(&space.id);
    let active = !bench.settings.read(cx).is_open()
        && bench.strip() == Some(Strip::Project(home_id.clone()));
    let status = bench.this_view().and_then(|view| {
        let key = format!("space-chief:{}", space.id);
        let rolled = view.inbox.projects.get(&home_id)?;
        if rolled.working {
            ui::status_mark(&key, AgentStatus::Working, cx)
        } else if rolled.group == AgentGroup::Done {
            ui::status_mark(&key, AgentStatus::Done, cx)
        } else {
            None
        }
    });
    let space_id_chief = space.id.clone();
    let space_id_playbook = space.id.clone();
    let playbook_btn = IconButton::new(
        SharedString::from(format!("space-playbook-{}", space.id)),
        Icon::Home,
        t!("Workspace Playbook"),
    )
    .small()
    .on_click(cx.listener(move |bench, _, _, cx| {
        cx.stop_propagation();
        bench.open_space_playbook(&space_id_playbook, cx);
    }));
    let row = Row::new(
        SharedString::from(format!("space-chief-{}", space.id)),
        crate::agents::rows::CHIEF.to_owned(),
    )
    .mark(16., ui::chief_mark(15.))
    .quiet()
    .bold(active)
    .chosen(active)
    .detail(space.name.clone())
    .status(status)
    .child(div().ml_auto().flex_none().child(playbook_btn))
    .on_click(cx.listener(move |bench, _, _, cx| {
        bench.open_space_chief(&space_id_chief, cx);
    }));
    div()
        .mb(SPACE_1)
        .pb(SPACE_1)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .child(row)
        .into_any_element()
}

/// What a right click on a space offers, as the Mac's space switch does.
#[allow(clippy::too_many_arguments)]
fn space_menu(
    popup: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    bench: &Entity<Workbench>,
    space: &str,
    space_name: &str,
    icon: &str,
    profile_id: Option<&str>,
    org_id: Option<&str>,
    overlaps: &[String],
    all_spaces: &[(String, String, bool)],
    orgs: &[AccountOrg],
) -> PopupMenu {
    let item = |label: &'static str,
                icon: Icon,
                act: fn(&mut Workbench, String, &mut Context<Workbench>)| {
        let (bench, space) = (bench.clone(), space.to_owned());
        PopupMenuItem::new(label)
            .icon(icon)
            .on_click(move |_, _, cx| {
                bench.update(cx, |bench, cx| act(bench, space.clone(), cx));
            })
    };
    let icons = {
        let (bench, space, worn) = (bench.downgrade(), space.to_owned(), icon.to_owned());
        move |submenu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            crate::space_editor::icon_choices(submenu, bench.clone(), &space, &worn)
        }
    };
    let profiles = {
        let (bench, space_id, space_name, current) = (
            bench.downgrade(),
            space.to_owned(),
            space_name.to_owned(),
            profile_id.map(str::to_owned),
        );
        move |submenu: PopupMenu, _: &mut Window, cx: &mut Context<PopupMenu>| {
            crate::browser_profiles::profile_picker_menu(
                submenu,
                bench.clone(),
                crate::browser_profiles::PickerMode::Space {
                    space_id: space_id.clone(),
                    space_name: space_name.clone(),
                    current_profile_id: current.clone(),
                },
                cx,
            )
        }
    };
    let mut popup = popup
        .item(item(t!("Open @Chief"), Icon::User, |bench, space, cx| {
            bench.open_space_chief(&space, cx)
        }))
        .item(item(
            t!("Workspace Playbook"),
            Icon::Home,
            |bench, space, cx| bench.open_space_playbook(&space, cx),
        ))
        .separator()
        .item(item(t!("Rename…"), Icon::Pencil, |bench, space, cx| {
            bench.rename_space(space, cx)
        }))
        .submenu_with_icon(
            Some(Icon::Pencil.into()),
            t!("Change Icon…"),
            window,
            cx,
            ui::menu(icons),
        );
    if !icon.is_empty() {
        popup = popup.item(item(t!("Remove Icon"), Icon::Trash, |bench, space, _| {
            bench.set_space_icon(&space, "")
        }));
    }
    popup = popup.submenu_with_icon(
        Some(Icon::Globe.into()),
        t!("Browser Profile"),
        window,
        cx,
        ui::menu(profiles),
    );
    let overlap_candidates: Vec<(String, String)> = all_spaces
        .iter()
        .filter(|(id, _, has_org)| id != space && !*has_org)
        .map(|(id, name, _)| (id.clone(), name.clone()))
        .collect();
    if !overlap_candidates.is_empty() {
        let overlap_choices = {
            let (bench, space_id, current, candidates) = (
                bench.downgrade(),
                space.to_owned(),
                overlaps.to_vec(),
                overlap_candidates,
            );
            move |mut submenu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                for (cand_id, cand_name) in &candidates {
                    let pick_bench = bench.clone();
                    let pick_space = space_id.clone();
                    let pick_source = cand_id.clone();
                    submenu = submenu.item(
                        PopupMenuItem::new(cand_name.clone())
                            .checked(current.iter().any(|existing| existing == cand_id))
                            .on_click(move |_, _, cx| {
                                let _ = pick_bench.update(cx, |bench, cx| {
                                    bench.toggle_space_overlap(&pick_space, &pick_source, cx);
                                });
                            }),
                    );
                }
                submenu
            }
        };
        popup = popup.submenu_with_icon(
            Some(Icon::Stack.into()),
            t!("Read-only Overlap"),
            window,
            cx,
            ui::menu(overlap_choices),
        );
    }
    if !orgs.is_empty() {
        let org_choices = {
            let (bench, space_id, current, orgs) = (
                bench.downgrade(),
                space.to_owned(),
                org_id.map(str::to_owned),
                orgs.to_vec(),
            );
            move |mut submenu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                let clear_bench = bench.clone();
                let clear_space = space_id.clone();
                submenu = submenu.item(
                    PopupMenuItem::new(t!("None"))
                        .checked(current.is_none())
                        .on_click(move |_, _, cx| {
                            let _ = clear_bench.update(cx, |bench, cx| {
                                bench.set_space_org(&clear_space, None, cx);
                            });
                        }),
                );
                submenu = submenu.separator();
                for org in &orgs {
                    let pick_bench = bench.clone();
                    let pick_space = space_id.clone();
                    let pick_id = org.id.clone();
                    submenu = submenu.item(
                        PopupMenuItem::new(org.name.clone())
                            .icon(Icon::Building)
                            .checked(current.as_deref() == Some(org.id.as_str()))
                            .on_click(move |_, _, cx| {
                                let _ = pick_bench.update(cx, |bench, cx| {
                                    bench.set_space_org(&pick_space, Some(pick_id.clone()), cx);
                                });
                            }),
                    );
                }
                submenu
            }
        };
        popup = popup.submenu_with_icon(
            Some(Icon::Building.into()),
            t!("Org"),
            window,
            cx,
            ui::menu(org_choices),
        );
    }
    popup
        .separator()
        .item(item(t!("New Workspace…"), Icon::Plus, |bench, _, cx| {
            bench.new_space(None, cx)
        }))
        .item(item(
            t!("Edit Workspaces…"),
            Icon::Wrench,
            |bench, _, cx| bench.open_space_editor(cx),
        ))
        .separator()
        .item(
            ui::MenuRow::new(t!("Delete Workspace…"))
                .icon(Icon::Trash)
                .danger(true)
                .item(cx)
                .on_click({
                    let (bench, space) = (bench.clone(), space.to_owned());
                    move |_, _, cx| {
                        bench.update(cx, |bench, cx| bench.delete_space(space.clone(), cx))
                    }
                }),
        )
}
