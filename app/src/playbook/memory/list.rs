use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, Entity, FontWeight, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, SharedString, Styled,
};
use sikemux_view::memory::Store;
use sikemux_view::playbook::Entry;

use super::actions::{ask_admins, check_stale_entry, move_entry, retire, set_pinned, store_name};
use super::{Inspector, MemoryScope};
use crate::icons::Icon;
use crate::playbook::{said, PlaybookTab};
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, TEXT_2XS, TEXT_3XS_H, TEXT_SM, TEXT_XS};
use crate::ui::{self, Button, Clicks, Segmented, Variant};
use crate::workbench::Workbench;

const MEM_ROW: &str = "home-mem-row";

#[allow(clippy::too_many_arguments)]
pub(super) fn toolbar(
    settings: &PlaybookTab,
    (project_n, space_n, yours_n, all_n): (usize, usize, usize, usize),
    space_home: bool,
    space_name: Option<&str>,
    pinned_n: usize,
    stale_n: usize,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let show_space_tab = !space_home && (space_name.is_some() || space_n > 0);
    let space_label = space_name.unwrap_or(t!("Space"));
    let (segments, active_idx, scopes) = if space_home {
        (
            vec![
                (
                    SharedString::from(format!("{space_label} {project_n}")),
                    None,
                ),
                (
                    SharedString::from(format!("{} {yours_n}", t!("Yours"))),
                    None,
                ),
                (SharedString::from(format!("{} {all_n}", t!("All"))), None),
            ],
            match settings.mem_scope {
                MemoryScope::Project | MemoryScope::Space => 0,
                MemoryScope::Yours => 1,
                MemoryScope::All => 2,
            },
            vec![MemoryScope::Project, MemoryScope::Yours, MemoryScope::All],
        )
    } else if show_space_tab {
        (
            vec![
                (
                    SharedString::from(format!("{} {project_n}", t!("Project"))),
                    None,
                ),
                (SharedString::from(format!("{space_label} {space_n}")), None),
                (
                    SharedString::from(format!("{} {yours_n}", t!("Yours"))),
                    None,
                ),
                (SharedString::from(format!("{} {all_n}", t!("All"))), None),
            ],
            match settings.mem_scope {
                MemoryScope::Project => 0,
                MemoryScope::Space => 1,
                MemoryScope::Yours => 2,
                MemoryScope::All => 3,
            },
            vec![
                MemoryScope::Project,
                MemoryScope::Space,
                MemoryScope::Yours,
                MemoryScope::All,
            ],
        )
    } else {
        (
            vec![
                (
                    SharedString::from(format!("{} {project_n}", t!("Project"))),
                    None,
                ),
                (
                    SharedString::from(format!("{} {yours_n}", t!("Yours"))),
                    None,
                ),
                (SharedString::from(format!("{} {all_n}", t!("All"))), None),
            ],
            match settings.mem_scope {
                MemoryScope::Project | MemoryScope::Space => 0,
                MemoryScope::Yours => 1,
                MemoryScope::All => 2,
            },
            vec![MemoryScope::Project, MemoryScope::Yours, MemoryScope::All],
        )
    };
    let scope_seg = {
        let (this, folder) = (this.clone(), folder.to_owned());
        Segmented::words("home-mem-scope", segments, active_idx).on_select(move |at, _, cx| {
            let scope = scopes.get(*at).copied().unwrap_or(MemoryScope::All);
            let folder = folder.clone();
            this.update(cx, |bench, cx| {
                if let Some(tab) = bench.settings_of(&folder) {
                    tab.mem_scope = scope;
                }
                bench.parts.redraw_stage(cx);
            });
        })
    };

    let pin_chip = {
        let (this, folder) = (this.clone(), folder.to_owned());
        let on = settings.mem_pinned_only;
        BaseButton::new("home-mem-chip-pinned")
            .h(px(26.))
            .px(px(8.))
            .rounded(theme::radius_2())
            .flex()
            .items_center()
            .gap(px(5.))
            .bg(if on {
                t.surface_chosen
            } else {
                t.surface_hover
            })
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(if on { t.text_primary } else { t.text_tertiary })
            .hover({
                let bg = t.surface_chosen;
                let ink = t.text_primary;
                move |s| s.bg(bg).text_color(ink)
            })
            .on_click(move |_, _, cx| {
                let folder = folder.clone();
                this.update(cx, |bench, cx| {
                    if let Some(tab) = bench.settings_of(&folder) {
                        tab.mem_pinned_only = !tab.mem_pinned_only;
                    }
                    bench.parts.redraw_stage(cx);
                });
            })
            .child(ui::icon(Icon::Pin, 12.).text_color(if on { t.accent } else { t.text_tertiary }))
            .child(div().font_weight(FontWeight::MEDIUM).child(t!("Pinned")))
            .child(
                div()
                    .text_size(theme::ui_text(TEXT_3XS_H))
                    .font_features(theme::tabular())
                    .text_color(t.text_tertiary)
                    .child(pinned_n.to_string()),
            )
    };

    let stale_chip = (stale_n > 0 || settings.mem_stale_only).then(|| {
        let (this, folder) = (this.clone(), folder.to_owned());
        let on = settings.mem_stale_only;
        BaseButton::new("home-mem-chip-stale")
            .h(px(26.))
            .px(px(8.))
            .rounded(theme::radius_2())
            .flex()
            .items_center()
            .gap(px(5.))
            .bg(t.warn.opacity(if on { 0.24 } else { 0.10 }))
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.warn)
            .hover({
                let bg = t.warn.opacity(0.18);
                move |s| s.bg(bg)
            })
            .on_click(move |_, _, cx| {
                let folder = folder.clone();
                this.update(cx, |bench, cx| {
                    if let Some(tab) = bench.settings_of(&folder) {
                        tab.mem_stale_only = !tab.mem_stale_only;
                    }
                    bench.parts.redraw_stage(cx);
                });
            })
            .child(ui::icon(Icon::Warning, 12.).text_color(t.warn))
            .child(div().font_weight(FontWeight::MEDIUM).child(t!("Stale")))
            .child(
                div()
                    .text_size(theme::ui_text(TEXT_3XS_H))
                    .font_features(theme::tabular())
                    .child(stale_n.to_string()),
            )
    });

    let add_btn = {
        let (this, folder) = (this.clone(), folder.to_owned());
        Button::new("home-mem-add", t!("Add"), Variant::Outline)
            .icon(Icon::Plus)
            .sized(26., 9., TEXT_XS)
            .on_click(move |_, window, cx| {
                let folder = folder.clone();
                this.update(cx, |bench, cx| bench.open_memory_new(&folder, window, cx));
            })
    };

    div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap(SPACE_2)
        .child(scope_seg)
        .child(pin_chip)
        .children(stale_chip)
        .child(div().flex_1().min_w(px(8.)))
        .child(add_btn)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn entry_list(
    entries: &[&Entry],
    rules: bool,
    show_pin_gap: bool,
    settings: &PlaybookTab,
    folder: &str,
    project: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (pinned, rest): (Vec<&Entry>, Vec<&Entry>) =
        entries.iter().copied().partition(|e| e.pinned);
    let has_gap = show_pin_gap && !pinned.is_empty() && !rest.is_empty();
    let mut rows: Vec<AnyElement> = Vec::with_capacity(entries.len() + usize::from(has_gap));

    for (ix, entry) in pinned.iter().enumerate() {
        rows.push(entry_row(
            entry,
            rules,
            ix > 0,
            settings,
            folder,
            project,
            this,
            cx,
        ));
    }
    if has_gap {
        rows.push(div().h(px(8.)).flex_none().into_any_element());
    }
    for (ix, entry) in rest.iter().enumerate() {
        rows.push(entry_row(
            entry,
            rules,
            ix > 0,
            settings,
            folder,
            project,
            this,
            cx,
        ));
    }

    div()
        .mx(px(-10.))
        .flex()
        .flex_col()
        .border_color(t.line_soft)
        .children(rows)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn entry_row(
    entry: &Entry,
    rule: bool,
    top_line: bool,
    settings: &PlaybookTab,
    folder: &str,
    project: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let id = entry.id;
    let selected = settings.mem_inspector == Some(Inspector::Entry(id));
    let hidden = entry.sensitive && !settings.revealed.contains(&id);
    let checking = settings.checking_stale.contains(&id);

    let lead: AnyElement = if rule {
        div()
            .w(px(28.))
            .flex_none()
            .font_family(theme::mono_font())
            .text_size(theme::ui_text(TEXT_2XS))
            .font_features(theme::tabular())
            .text_color(t.text_tertiary)
            .child(format!("#{id}"))
            .into_any_element()
    } else {
        let icon = if entry.learned.agent.is_some() {
            ui::icon(Icon::Agent, 13.).text_color(t.text_tertiary)
        } else {
            ui::icon(Icon::Book, 13.).text_color(t.text_tertiary)
        };
        div()
            .w(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .child(icon)
            .into_any_element()
    };

    let body: AnyElement = if hidden {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(TEXT_SM))
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Lock, 11.).text_color(t.text_tertiary))
            .child(t!("Private entry"))
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(theme::ui_text(TEXT_SM))
            .font_weight(FontWeight::NORMAL)
            .text_color(if rule {
                t.text_primary
            } else {
                t.text_secondary
            })
            .child(entry.text.clone())
            .into_any_element()
    };

    let mut meta: Vec<AnyElement> = Vec::new();
    if !rule {
        if let Some(name) = entry.learned.name.as_deref() {
            meta.push(
                div()
                    .flex_none()
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_tertiary)
                    .child(format!("@{name}"))
                    .into_any_element(),
            );
        }
    }
    if checking {
        meta.push(small_tag(t!("Checking"), t.text_secondary, t.surface_hover));
    } else if entry.stale {
        meta.push(small_tag(t!("Stale"), t.warn, t.warn.opacity(0.11)));
    } else if entry.waiting {
        meta.push(small_tag(t!("Waiting"), t.text_tertiary, t.surface_hover));
    } else if entry.pinned {
        meta.push(
            div()
                .flex_none()
                .flex()
                .items_center()
                .child(ui::icon(Icon::Pin, 12.).text_color(t.accent))
                .into_any_element(),
        );
    }
    if entry.store == Store::Personal && settings.mem_scope != MemoryScope::Yours {
        meta.push(small_tag(t!("Yours"), t.text_tertiary, t.surface_hover));
    } else if entry.store == Store::Space && settings.mem_scope != MemoryScope::Space {
        let label = entry.space.as_deref().unwrap_or(t!("Space"));
        meta.push(small_tag(label, t.accent, t.accent.opacity(0.11)));
    }
    meta.push(
        div()
            .min_w(px(36.))
            .flex_none()
            .flex()
            .justify_end()
            .text_size(theme::ui_text(TEXT_2XS))
            .font_features(theme::tabular())
            .text_color(t.text_tertiary)
            .whitespace_nowrap()
            .child(said::day(entry.learned.at))
            .into_any_element(),
    );

    let more_menu = {
        let (this_weak, folder_owned, project_owned) =
            (this.downgrade(), folder.to_owned(), project.to_owned());
        let (stale, pinned, store, org, org_targets, asks, shut, waiting) = (
            entry.stale,
            entry.pinned,
            entry.store,
            entry.org.clone(),
            entry.org_targets.clone(),
            entry.asks,
            entry.shut,
            entry.waiting,
        );
        div()
            .flex_none()
            .opacity(0.)
            .group_hover(MEM_ROW, |s| s.opacity(1.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                gpui_kit::component::button::Button::new(SharedString::from(format!(
                    "home-mem-more-{id}"
                )))
                .child(ui::icon(Icon::More, 13.).text_color(t.text_tertiary))
                .ghost()
                .compact()
                .rounded(theme::radius_2())
                .dropdown_menu_with_anchor(
                    Anchor::TopRight,
                    ui::menu(move |mut popup, _, _| {
                        if stale {
                            let (t1, f1) = (this_weak.clone(), folder_owned.clone());
                            popup = popup.item(
                                PopupMenuItem::new(t!("Check now"))
                                    .icon(Icon::Refresh)
                                    .on_click(move |_, _, cx| {
                                        let _ = t1.update(cx, |bench, cx| {
                                            check_stale_entry(bench, &f1, id, false, cx)
                                        });
                                    }),
                            );
                            let (t2, f2) = (this_weak.clone(), folder_owned.clone());
                            popup = popup
                                .item(
                                    PopupMenuItem::new(t!("Still stands"))
                                        .icon(Icon::Check)
                                        .on_click(move |_, _, cx| {
                                            let _ = t2.update(cx, |bench, cx| {
                                                check_stale_entry(bench, &f2, id, true, cx)
                                            });
                                        }),
                                )
                                .separator();
                        }
                        {
                            let (t1, f1) = (this_weak.clone(), folder_owned.clone());
                            popup = popup.item(
                                PopupMenuItem::new(if pinned { t!("Unpin") } else { t!("Pin") })
                                    .icon(if pinned { Icon::PinOff } else { Icon::Pin })
                                    .on_click(move |_, _, cx| {
                                        let _ = t1.update(cx, |bench, cx| {
                                            set_pinned(bench, &f1, id, !pinned, cx)
                                        });
                                    }),
                            );
                        }
                        if store != Store::Org && !waiting {
                            let to = store.other();
                            let label = t!(
                                "Move to {store}",
                                store = store_name(to, &project_owned, None)
                            );
                            let (t1, f1) = (this_weak.clone(), folder_owned.clone());
                            popup =
                                popup.item(PopupMenuItem::new(label).icon(Icon::Move).on_click(
                                    move |_, _, cx| {
                                        let _ = t1.update(cx, |bench, cx| {
                                            move_entry(bench, &f1, id, to, None, None, cx)
                                        });
                                    },
                                ));
                            if store == Store::Project && !shut {
                                if let Some(org_name) = org.clone() {
                                    if !org_targets.is_empty() {
                                        for child in &org_targets {
                                            let (t1, f1) =
                                                (this_weak.clone(), folder_owned.clone());
                                            let org_name = org_name.clone();
                                            let child = child.clone();
                                            let label = format!("{org_name} ({child})");
                                            popup = popup.item(
                                                PopupMenuItem::new(t!(
                                                    "Move to {store}",
                                                    store = label
                                                ))
                                                .icon(Icon::Move)
                                                .on_click(move |_, _, cx| {
                                                    let _ = t1.update(cx, |bench, cx| {
                                                        if asks {
                                                            ask_admins(
                                                                bench,
                                                                &f1,
                                                                id,
                                                                &org_name,
                                                                Some(child.clone()),
                                                                cx,
                                                            )
                                                        } else {
                                                            let shown =
                                                                format!("{org_name} ({child})");
                                                            move_entry(
                                                                bench,
                                                                &f1,
                                                                id,
                                                                Store::Org,
                                                                Some(&shown),
                                                                Some(child.clone()),
                                                                cx,
                                                            )
                                                        }
                                                    });
                                                }),
                                            );
                                        }
                                    } else {
                                        let (t1, f1) = (this_weak.clone(), folder_owned.clone());
                                        popup = popup.item(
                                            PopupMenuItem::new(t!(
                                                "Move to {store}",
                                                store = org_name
                                            ))
                                            .icon(Icon::Move)
                                            .on_click(move |_, _, cx| {
                                                let _ = t1.update(cx, |bench, cx| {
                                                    if asks {
                                                        ask_admins(
                                                            bench, &f1, id, &org_name, None, cx,
                                                        )
                                                    } else {
                                                        move_entry(
                                                            bench,
                                                            &f1,
                                                            id,
                                                            Store::Org,
                                                            Some(&org_name),
                                                            None,
                                                            cx,
                                                        )
                                                    }
                                                });
                                            }),
                                        );
                                    }
                                }
                            }
                        }
                        {
                            let (t1, f1) = (this_weak.clone(), folder_owned.clone());
                            popup = popup.item(
                                PopupMenuItem::new(t!("Edit")).icon(Icon::Pencil).on_click(
                                    move |_, window, cx| {
                                        let _ = t1.update(cx, |bench, cx| {
                                            bench.open_memory_entry(&f1, id, true, window, cx)
                                        });
                                    },
                                ),
                            );
                        }
                        {
                            let (t1, f1) = (this_weak.clone(), folder_owned.clone());
                            popup = popup.separator().item(
                                PopupMenuItem::new(t!("Remove")).icon(Icon::Trash).on_click(
                                    move |_, _, cx| {
                                        let _ =
                                            t1.update(cx, |bench, cx| retire(bench, &f1, id, cx));
                                    },
                                ),
                            );
                        }
                        popup
                    }),
                ),
            )
    };

    let (this_open, folder_open) = (this.clone(), folder.to_owned());
    div()
        .relative()
        .when(top_line && !selected, |wrap| {
            wrap.child(div().mx(px(10.)).h(theme::border()).bg(t.line_soft))
        })
        .child(
            div()
                .id(SharedString::from(format!("home-mem-entry-{id}")))
                .group(MEM_ROW)
                .min_h(px(32.))
                .pl(px(10.))
                .pr(px(4.))
                .rounded(theme::radius_2())
                .flex()
                .items_center()
                .gap(SPACE_2)
                .cursor_pointer()
                .when(selected, |row| row.bg(t.surface_chosen))
                .when(!selected, |row| row.hover(move |s| s.bg(t.surface_hover)))
                .clicks(move |_, window, cx| {
                    let folder = folder_open.clone();
                    this_open.update(cx, |bench, cx| {
                        bench.open_memory_entry(&folder, id, false, window, cx)
                    });
                })
                .child(lead)
                .child(body)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .children(meta),
                )
                .child(more_menu),
        )
        .into_any_element()
}

pub(super) fn small_tag(label: &str, ink: Hsla, bg: Hsla) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(18.))
        .px(px(6.))
        .rounded(theme::radius_1())
        .bg(bg)
        .text_size(theme::ui_text(TEXT_3XS_H))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .whitespace_nowrap()
        .child(label.to_owned())
        .into_any_element()
}
