//! Space switcher strip, space chief row, and space context menu.

use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, ClickEvent, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_view::device::AccountOrg;
use sikemux_wire::protocol::{AgentGroup, AgentStatus};

use super::Rail;
use crate::icons::Icon;
use crate::theme::{radius_2, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, TEXT_2XS};
use crate::ui::{self, Button, Clicks, IconButton, Row, Variant};
use crate::workbench::{Strip, Workbench};

/// The spaces the person sorts projects into, which filter the projects below them.
pub(super) fn space_switch(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let spaces = bench
        .this_view()
        .map_or(&[][..], |view| view.workspace.spaces.as_slice());
    if spaces.is_empty() {
        return div()
            .mb(SPACE_1H)
            .child(
                Button::new("new-space", t!("New space"), Variant::Dashed)
                    .icon(Icon::Plus)
                    .on_click(cx.listener(|bench, _, _, cx| bench.new_space(None, cx))),
            )
            .into_any_element();
    }
    let chosen = bench.space.clone();
    let chip = |id: Option<String>, glyph: Option<Icon>, name: SharedString| {
        let on = chosen == id;
        let chip = div()
            .id(SharedString::from(format!(
                "space-{}",
                id.as_deref().unwrap_or("all")
            )))
            .flex_grow(1.)
            .flex_shrink_0()
            .flex()
            .justify_center()
            .items_center()
            .gap(px(5.))
            .h(px(22.))
            .px(SPACE_2)
            .rounded(radius_2())
            .text_size(crate::theme::ui_text(TEXT_2XS))
            .whitespace_nowrap()
            .text_color(if on { t.text_primary } else { t.text_tertiary })
            .when(on, |chip| chip.bg(t.surface_active))
            .hover(move |style| style.text_color(t.text_primary))
            .children(glyph.map(|glyph| {
                ui::icon(glyph, 12.).text_color(if on { t.text_primary } else { t.text_tertiary })
            }))
            .child(
                div()
                    .max_w(px(140.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(name),
            )
            .clicks({
                let id = id.clone();
                cx.listener(move |bench, event: &ClickEvent, _, cx| {
                    match (event.click_count(), &id) {
                        (2, Some(space)) => bench.rename_space(space.clone(), cx),
                        _ => bench.show_space(id.clone(), cx),
                    }
                })
            });
        match id {
            Some(space) => {
                let orgs: Vec<AccountOrg> = sikemux_corekit::accounts::shown_orgs(
                    bench.this_view().and_then(|view| view.account.as_deref()),
                )
                .cloned()
                .collect();
                let bench = cx.entity();
                let all_spaces: Vec<(String, String, bool)> = spaces
                    .iter()
                    .map(|known| (known.id.clone(), known.name.clone(), known.org_id.is_some()))
                    .collect();
                let (icon, name, profile, org_id, overlaps) = spaces
                    .iter()
                    .find(|known| known.id == space)
                    .map(|known| {
                        (
                            known.icon.clone(),
                            known.name.clone(),
                            known.browser_profile.clone(),
                            known.org_id.clone(),
                            known.overlap_spaces.clone(),
                        )
                    })
                    .unwrap_or_default();
                chip.context_menu(ui::menu(move |popup, window, cx| {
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
                }))
                .into_any_element()
            }
            None => chip.into_any_element(),
        }
    };
    let track = div()
        .id("space-track")
        .flex()
        .gap(SPACE_0)
        .p(SPACE_0)
        .overflow_x_scroll()
        .border(crate::theme::border())
        .border_color(t.border)
        .rounded(radius_2() + px(3.))
        .context_menu(ui::menu({
            let bench = cx.entity();
            move |popup, _, _| {
                let (made, edited) = (bench.clone(), bench.clone());
                popup
                    .item(
                        PopupMenuItem::new(t!("New Space…"))
                            .icon(Icon::Plus)
                            .on_click(move |_, _, cx| {
                                made.update(cx, |bench, cx| bench.new_space(None, cx));
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t!("Edit Spaces…"))
                            .icon(Icon::Wrench)
                            .on_click(move |_, _, cx| {
                                edited.update(cx, |bench, cx| bench.open_space_editor(cx));
                            }),
                    )
            }
        }))
        .child(chip(None, Some(Icon::Stack), t!("All").into()))
        .children(spaces.iter().map(|space| {
            chip(
                Some(space.id.clone()),
                Icon::named(&space.icon),
                space.name.clone().into(),
            )
        }));
    let width = bench.rail_width(Rail::Side) - 20.;
    div()
        .mb(SPACE_1H)
        .child(track)
        .child(crate::space_editor::anchor(bench, width, cx))
        .into_any_element()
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
        t!("Space Playbook"),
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
            t!("Space Playbook"),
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
        .item(item(t!("New Space…"), Icon::Plus, |bench, _, cx| {
            bench.new_space(None, cx)
        }))
        .item(item(t!("Edit Spaces…"), Icon::Wrench, |bench, _, cx| {
            bench.open_space_editor(cx)
        }))
        .separator()
        .item(
            ui::MenuRow::new(t!("Delete Space…"))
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
