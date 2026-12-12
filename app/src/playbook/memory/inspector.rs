use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled,
};
use sikemux_view::memory::{MoveOffer, Store};
use sikemux_view::playbook::{Entry, Playbook};

use super::actions::{
    check_stale_entry, move_entry, not_now, promote_to_rule, retire, save_edit, set_pinned,
    set_sensitive, store_name, take_back, update_text,
};
use super::list::small_tag;
use super::new_entry::new_entry_inspector;
use super::{find_entry, is_rule, memory_editor, Inspector};
use crate::icons::Icon;
use crate::playbook::said::{self, Moment};
use crate::playbook::PlaybookTab;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, TEXT_2XS,
    TEXT_2XS_H, TEXT_XS,
};
use crate::ui::{self, Button, Clicks, IconButton, Segmented, Variant};
use crate::workbench::Workbench;

pub(in crate::playbook) fn inspector(
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let mode = settings.mem_inspector?;
    let t = Tokens::get(cx).clone();
    let project_name = crate::ui::path::file_name(std::path::Path::new(folder));
    let bg = if crate::see_through::clear(cx) {
        t.surface_composer.opacity(0.88)
    } else {
        t.surface_composer
    };

    let close_btn = {
        let (this, folder) = (this.clone(), folder.to_owned());
        IconButton::new("home-mem-insp-close", Icon::Close, t!("Close"))
            .small()
            .on_click(move |_, _, cx| {
                let folder = folder.clone();
                this.update(cx, |bench, cx| bench.close_memory_inspector(&folder, cx));
            })
    };

    let (head, body, foot): (AnyElement, AnyElement, AnyElement) = match mode {
        Inspector::New => new_entry_inspector(
            settings,
            playbook,
            folder,
            &project_name,
            close_btn,
            this,
            cx,
        ),
        Inspector::Entry(id) => entry_inspector(
            settings,
            playbook?,
            id,
            folder,
            &project_name,
            close_btn,
            this,
            cx,
        )?,
    };

    Some(
        div()
            .id("home-mem-inspector")
            .w(px(380.))
            .flex_none()
            .h_full()
            .bg(bg)
            .border_l(theme::border())
            .border_color(t.border)
            .flex()
            .flex_col()
            .child(head)
            .child(body)
            .child(foot)
            .into_any_element(),
    )
}

#[allow(clippy::too_many_arguments)]
fn entry_inspector(
    settings: &PlaybookTab,
    playbook: &Playbook,
    id: u64,
    folder: &str,
    project_name: &str,
    close_btn: IconButton,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<(AnyElement, AnyElement, AnyElement)> {
    let t = Tokens::get(cx).clone();
    let entry = find_entry(playbook, id)?;
    let rule = is_rule(entry);
    let hidden = entry.sensitive && !settings.revealed.contains(&id);
    let checking = settings.checking_stale.contains(&id);

    let head = div()
        .h(px(44.))
        .flex_none()
        .px(SPACE_4)
        .border_b(theme::border())
        .border_color(t.line_soft)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::caps(
            if rule { t!("Rule") } else { t!("Knowledge") },
            cx,
        ))
        .child(
            div()
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS))
                .font_features(theme::tabular())
                .text_color(t.text_tertiary)
                .child(format!("#{id}")),
        )
        .child(div().flex_1())
        .child(close_btn)
        .into_any_element();

    let text_block: AnyElement = if settings.mem_editing {
        let can_save = !settings.mem_editor.read(cx).value().trim().is_empty();
        let (this_save, folder_save) = (this.clone(), folder.to_owned());
        let (this_cancel, folder_cancel) = (this.clone(), folder.to_owned());
        div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .child(memory_editor(&settings.mem_editor, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(
                        Button::new("home-mem-edit-save", t!("Save"), Variant::Primary)
                            .disabled(!can_save)
                            .on_click(move |_, _, cx| {
                                let folder = folder_save.clone();
                                this_save.update(cx, |bench, cx| save_edit(bench, &folder, id, cx));
                            }),
                    )
                    .child(
                        Button::new("home-mem-edit-cancel", t!("Cancel"), Variant::Ghost).on_click(
                            move |_, _, cx| {
                                let folder = folder_cancel.clone();
                                this_cancel.update(cx, |bench, cx| {
                                    if let Some(tab) = bench.settings_of(&folder) {
                                        tab.mem_editing = false;
                                    }
                                    bench.parts.redraw_stage(cx);
                                });
                            },
                        ),
                    ),
            )
            .into_any_element()
    } else if hidden {
        let (this_show, folder_show) = (this.clone(), folder.to_owned());
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .py(SPACE_1H)
            .text_size(theme::ui_text(14.))
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Lock, 13.).text_color(t.text_tertiary))
            .child(t!("Private entry"))
            .child(div().flex_1())
            .child(
                Button::new("home-mem-insp-show", t!("Show"), Variant::Outline)
                    .sized(24., 8., TEXT_XS)
                    .on_click(move |_, _, cx| {
                        let folder = folder_show.clone();
                        this_show.update(cx, |bench, cx| bench.toggle_reveal(&folder, id, cx));
                    }),
            )
            .into_any_element()
    } else {
        let (this_edit, folder_edit) = (this.clone(), folder.to_owned());
        div()
            .id(SharedString::from(format!("home-mem-insp-text-{id}")))
            .mx(px(-6.))
            .px(px(6.))
            .py(px(5.))
            .rounded(theme::radius_2())
            .text_size(theme::ui_text(14.5))
            .line_height(theme::ui_text(21.))
            .text_color(t.text_primary)
            .whitespace_normal()
            .cursor_text()
            .hover(move |s| s.bg(t.surface_hover))
            .clicks(move |_, window, cx| {
                let folder = folder_edit.clone();
                this_edit.update(cx, |bench, cx| {
                    bench.open_memory_entry(&folder, id, true, window, cx)
                });
            })
            .child(entry.text.clone())
            .into_any_element()
    };

    let stale_banner: Option<AnyElement> = if checking {
        let target_label = entry
            .anchored_paths
            .first()
            .map(|p| p.as_str())
            .unwrap_or(t!("the code"));
        Some(
            div()
                .mt(SPACE_3)
                .p(SPACE_2H)
                .rounded(theme::radius_2())
                .bg(t.warn.opacity(0.08))
                .flex()
                .items_start()
                .gap(SPACE_2)
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.warn)
                .child(ui::icon(Icon::Refresh, 13.).text_color(t.warn))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .child(t!("Checking against {target}", target = target_label)),
                )
                .into_any_element(),
        )
    } else if entry.stale {
        let reason = entry
            .stale_reason
            .clone()
            .unwrap_or_else(|| t!("May no longer hold.").to_owned());
        let (t_chk, f_chk) = (this.clone(), folder.to_owned());
        let (t_ver, f_ver) = (this.clone(), folder.to_owned());
        Some(
            div()
                .mt(SPACE_3)
                .p(SPACE_2H)
                .rounded(theme::radius_2())
                .bg(t.warn.opacity(0.08))
                .flex()
                .flex_col()
                .gap(SPACE_2)
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(SPACE_2)
                        .text_size(theme::ui_text(TEXT_XS))
                        .line_height(theme::ui_text(17.))
                        .text_color(t.warn)
                        .child(
                            div()
                                .pt(px(2.))
                                .child(ui::icon(Icon::Warning, 13.).text_color(t.warn)),
                        )
                        .child(div().flex_1().min_w_0().whitespace_normal().child(reason)),
                )
                .child(
                    div()
                        .pl(px(21.))
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .child(
                            Button::new("home-mem-insp-check", t!("Check now"), Variant::Outline)
                                .sized(22., 8., TEXT_2XS_H)
                                .on_click(move |_, _, cx| {
                                    let folder = f_chk.clone();
                                    t_chk.update(cx, |bench, cx| {
                                        check_stale_entry(bench, &folder, id, false, cx)
                                    });
                                }),
                        )
                        .child(
                            Button::new("home-mem-insp-stands", t!("Still stands"), Variant::Ghost)
                                .sized(22., 8., TEXT_2XS_H)
                                .on_click(move |_, _, cx| {
                                    let folder = f_ver.clone();
                                    t_ver.update(cx, |bench, cx| {
                                        check_stale_entry(bench, &folder, id, true, cx)
                                    });
                                }),
                        ),
                )
                .into_any_element(),
        )
    } else {
        None
    };

    let offer_banner = entry
        .offer
        .as_ref()
        .map(|offer| offer_box(entry, offer, folder, project_name, this, cx));

    let scope_control: AnyElement = if entry.store == Store::Org {
        let label = match (&entry.org, &entry.repo) {
            (Some(org), Some(repo)) => format!("{org} ({repo})"),
            (Some(org), None) => org.clone(),
            _ => t!("Org").to_owned(),
        };
        div()
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_primary)
            .child(label)
            .into_any_element()
    } else if entry.waiting {
        let (this_tb, folder_tb) = (this.clone(), folder.to_owned());
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(
                div()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(t!("Waits for an admin")),
            )
            .child(
                Button::new("home-mem-insp-takeback", t!("Take back"), Variant::Outline)
                    .sized(22., 8., TEXT_2XS_H)
                    .on_click(move |_, _, cx| {
                        let folder = folder_tb.clone();
                        this_tb.update(cx, |bench, cx| take_back(bench, &folder, id, cx));
                    }),
            )
            .into_any_element()
    } else {
        let (this_sc, folder_sc) = (this.clone(), folder.to_owned());
        let cur_store = entry.store;
        let space_home = playbook.space_home;
        let space_name = playbook.space_name.clone();
        let (words, stores, cur) = if space_home {
            let label = space_name.unwrap_or_else(|| t!("Space").to_owned());
            (
                vec![
                    (SharedString::from(label), None),
                    (SharedString::from(t!("Yours")), None),
                ],
                vec![Store::Space, Store::Personal],
                usize::from(cur_store == Store::Personal),
            )
        } else if let Some(sname) = space_name {
            (
                vec![
                    (SharedString::from(project_name.to_owned()), None),
                    (SharedString::from(sname), None),
                    (SharedString::from(t!("Yours")), None),
                ],
                vec![Store::Project, Store::Space, Store::Personal],
                match cur_store {
                    Store::Space => 1,
                    Store::Personal => 2,
                    _ => 0,
                },
            )
        } else {
            (
                vec![
                    (SharedString::from(project_name.to_owned()), None),
                    (SharedString::from(t!("Yours")), None),
                ],
                vec![Store::Project, Store::Personal],
                usize::from(cur_store == Store::Personal),
            )
        };
        Segmented::words(
            SharedString::from(format!("home-mem-insp-scope-{id}")),
            words,
            cur,
        )
        .on_select(move |at, _, cx| {
            let to = stores.get(*at).copied().unwrap_or(Store::Project);
            if to != cur_store {
                let folder = folder_sc.clone();
                this_sc.update(cx, |bench, cx| {
                    move_entry(bench, &folder, id, to, None, None, cx)
                });
            }
        })
        .into_any_element()
    };

    let pin_control = {
        let (this_pin, folder_pin) = (this.clone(), folder.to_owned());
        Switch::new(SharedString::from(format!("home-mem-insp-pin-{id}")))
            .checked(entry.pinned)
            .on_change(move |checked, _, cx| {
                let folder = folder_pin.clone();
                let pinned = *checked;
                this_pin.update(cx, |bench, cx| set_pinned(bench, &folder, id, pinned, cx));
            })
    };

    let moment = Moment::of(&entry.learned);
    let learned_who = if let Some(someone) = &entry.someone {
        someone.clone()
    } else if entry.left {
        t!("A former member").to_owned()
    } else if entry.learned.agent.is_none() && entry.learned.with.is_none() {
        t!("From your own words").to_owned()
    } else {
        said::who(&entry.learned)
    };
    let learned_val = div()
        .flex()
        .items_center()
        .flex_wrap()
        .justify_end()
        .gap(SPACE_1H)
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_secondary)
        .child(learned_who)
        .child(
            div()
                .text_size(theme::ui_text(TEXT_2XS))
                .font_features(theme::tabular())
                .text_color(t.text_tertiary)
                .child(said::day(entry.learned.at)),
        )
        .children(moment.map(|moment| {
            let this_open = this.clone();
            BaseButton::new(SharedString::from(format!("home-mem-insp-moment-{id}")))
                .px(px(5.))
                .h(px(20.))
                .rounded(theme::radius_1())
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_secondary)
                .hover({
                    let hover = t.surface_hover;
                    let ink = t.text_primary;
                    move |s| s.bg(hover).text_color(ink)
                })
                .on_click(move |_, _, cx| {
                    let moment = moment.clone();
                    this_open.update(cx, |bench, cx| said::open_moment(bench, moment, cx));
                })
                .child(t!("Open"))
        }))
        .into_any_element();

    let about_row = (!entry.anchored_paths.is_empty()).then(|| {
        let paths = entry.anchored_paths.join(" · ");
        let val = div()
            .flex()
            .items_center()
            .flex_wrap()
            .justify_end()
            .gap(SPACE_1H)
            .child(
                div()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(theme::radius_1())
                    .bg(t.surface_hover)
                    .font_family(theme::mono_font())
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_secondary)
                    .child(paths),
            )
            .when(entry.stale, |row| {
                row.child(small_tag(t!("Changed"), t.warn, t.warn.opacity(0.11)))
            })
            .into_any_element();
        prop_row(t!("About"), val, None, cx)
    });

    let was_row = entry.was.as_ref().map(|was| {
        let (this_tb, folder_tb, was_text) = (this.clone(), folder.to_owned(), was.clone());
        let val = div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .min_w_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .line_through()
                    .child(was.clone()),
            )
            .child(
                Button::new("home-mem-insp-was", t!("Take back"), Variant::Ghost)
                    .sized(20., 6., TEXT_2XS_H)
                    .on_click(move |_, _, cx| {
                        let (folder, text) = (folder_tb.clone(), was_text.clone());
                        this_tb.update(cx, |bench, cx| update_text(bench, &folder, id, text, cx));
                    }),
            )
            .into_any_element();
        prop_row(t!("Was"), val, None, cx)
    });

    let priv_control = {
        let (this_priv, folder_priv) = (this.clone(), folder.to_owned());
        Switch::new(SharedString::from(format!("home-mem-insp-priv-{id}")))
            .checked(entry.sensitive)
            .on_change(move |checked, _, cx| {
                let folder = folder_priv.clone();
                let sensitive = *checked;
                this_priv.update(cx, |bench, cx| {
                    set_sensitive(bench, &folder, id, sensitive, cx)
                });
            })
    };

    let body = div()
        .id(SharedString::from(format!("home-mem-insp-entry-{id}")))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(SPACE_4)
        .py(SPACE_4)
        .flex()
        .flex_col()
        .child(text_block)
        .children(stale_banner)
        .children(offer_banner)
        .child(
            div()
                .mt(SPACE_4)
                .border_t(theme::border())
                .border_color(t.line_soft)
                .child(prop_row(t!("Scope"), scope_control, None, cx))
                .child(prop_row(
                    t!("Pinned"),
                    pin_control.into_any_element(),
                    None,
                    cx,
                ))
                .child(prop_row(t!("Learned"), learned_val, None, cx))
                .children(about_row)
                .children(was_row)
                .child(prop_row(
                    t!("Private"),
                    priv_control.into_any_element(),
                    entry.sensitive.then(|| {
                        t!("Hidden in the list until you show it. Agents still read it.").to_owned()
                    }),
                    cx,
                )),
        )
        .into_any_element();

    let edit_btn = (!settings.mem_editing).then(|| {
        let (this_ed, folder_ed) = (this.clone(), folder.to_owned());
        Button::new("home-mem-insp-edit", t!("Edit"), Variant::Outline)
            .icon(Icon::Pencil)
            .sized(26., 9., TEXT_XS)
            .on_click(move |_, window, cx| {
                let folder = folder_ed.clone();
                this_ed.update(cx, |bench, cx| {
                    bench.open_memory_entry(&folder, id, true, window, cx)
                });
            })
    });

    let promote_btn = (!rule).then(|| {
        let (this_pr, folder_pr, entry_cloned) = (this.clone(), folder.to_owned(), entry.clone());
        Button::new(
            "home-mem-insp-promote",
            t!("Make it a rule"),
            Variant::Outline,
        )
        .sized(26., 9., TEXT_XS)
        .on_click(move |_, _, cx| {
            let (folder, entry) = (folder_pr.clone(), entry_cloned.clone());
            this_pr.update(cx, |bench, cx| promote_to_rule(bench, &folder, entry, cx));
        })
    });

    let remove_btn = {
        let (this_rm, folder_rm) = (this.clone(), folder.to_owned());
        BaseButton::new("home-mem-insp-remove")
            .h(px(26.))
            .px(px(9.))
            .rounded(theme::radius_2())
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(TEXT_XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_tertiary)
            .hover({
                let bg = t.danger.opacity(0.14);
                let fg = t.danger;
                move |s| s.bg(bg).text_color(fg)
            })
            .on_click(move |_, _, cx| {
                let folder = folder_rm.clone();
                this_rm.update(cx, |bench, cx| {
                    retire(bench, &folder, id, cx);
                    bench.close_memory_inspector(&folder, cx);
                });
            })
            .child(ui::icon(Icon::Trash, 12.))
            .child(t!("Remove"))
    };

    let foot = div()
        .flex_none()
        .px(SPACE_3)
        .py(SPACE_2H)
        .border_t(theme::border())
        .border_color(t.line_soft)
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .children(edit_btn)
        .children(promote_btn)
        .child(div().flex_1())
        .child(remove_btn)
        .into_any_element();

    Some((head, body, foot))
}

pub(super) fn prop_row(
    label: &str,
    value: AnyElement,
    note: Option<String>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .py(px(7.))
        .min_h(px(38.))
        .border_b(theme::border())
        .border_color(t.line_soft)
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2H)
                .child(
                    div()
                        .w(px(64.))
                        .flex_none()
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_end()
                        .child(value),
                ),
        )
        .children(note.map(|note| {
            div()
                .pl(px(74.))
                .text_size(theme::ui_text(TEXT_2XS_H))
                .line_height(theme::ui_text(15.))
                .text_color(t.text_tertiary)
                .whitespace_normal()
                .child(note)
        }))
        .into_any_element()
}

fn offer_box(
    entry: &Entry,
    offer: &MoveOffer,
    folder: &str,
    project: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (id, to) = (entry.id, entry.store.other());
    let said = match offer {
        MoveOffer::AboutHere => t!(
            "Everyone's agents on {project} would follow this too.",
            project = project
        ),
        MoveOffer::SaidElsewhere { elsewhere } => t!(
            "You keep this on {elsewhere} too. As yours, it would follow you to every project.",
            elsewhere = elsewhere
        ),
    };
    let moving = (this.clone(), folder.to_owned());
    let declining = (this.clone(), folder.to_owned());
    div()
        .mt(SPACE_3)
        .p(SPACE_2H)
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .rounded(theme::radius_2())
        .border(theme::border())
        .border_color(t.line_soft)
        .bg(t.surface_raised)
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_secondary)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(SPACE_0)
                .child(div().text_color(t.text_primary).child("@Chief"))
                .child(div().whitespace_normal().child(said)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(
                    Button::new(
                        SharedString::from(format!("home-mem-offer-{id}-move")),
                        t!("Move to {store}", store = store_name(to, project, None)),
                        Variant::Outline,
                    )
                    .icon(Icon::Move)
                    .sized(22., 8., TEXT_2XS_H)
                    .on_click(move |_, _, cx| {
                        let (this, folder) = &moving;
                        this.update(cx, |bench, cx| {
                            move_entry(bench, folder, id, to, None, None, cx)
                        })
                    }),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("home-mem-offer-{id}-not-now")),
                        t!("Not now"),
                        Variant::Ghost,
                    )
                    .sized(22., 8., TEXT_2XS_H)
                    .on_click(move |_, _, cx| {
                        let (this, folder) = &declining;
                        this.update(cx, |bench, cx| not_now(bench, folder, id, cx))
                    }),
                ),
        )
        .into_any_element()
}
