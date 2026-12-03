use std::collections::HashSet;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::Textarea;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, Anchor, AnyElement, App, Context, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};
use sikemux_calls::call;
use sikemux_calls::memory::{
    DreamChangeParams, DreamNowParams, MemoryAddParams, MemoryCheckStaleParams, MemoryParams,
    MemoryUpdateParams, NewMemory,
};
use sikemux_view::chat::{KeptRule, RuleChange};
use sikemux_view::memory::{MoveOffer, Store};
use sikemux_view::playbook::{
    DreamChangeKind, DreamChangeView, DreamRunView, DreamState, DreamStatus, Entry, Playbook,
};

use super::said::{self, Moment};
use super::{section_head, PlaybookTab, Tab};
use crate::core::Target;
use crate::icons::Icon;
use crate::motion;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_3H, SPACE_4,
    TEXT_2XS, TEXT_2XS_H, TEXT_3XS_H, TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::toast;
use crate::ui::{self, Button, Clicks, IconButton, Segmented, Variant};
use crate::workbench::Workbench;

const MEM_ROW: &str = "home-mem-row";
const DREAM_ROW: &str = "home-dream-row";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MemoryScope {
    #[default]
    Project,
    Yours,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Inspector {
    Entry(u64),
    New,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct DraftMemory {
    pub(super) knowledge: bool,
    pub(super) personal: bool,
    pub(super) pinned: bool,
    pub(super) sensitive: bool,
}

pub(super) fn is_rule(entry: &Entry) -> bool {
    !entry.knowledge && entry.learned.agent.is_none()
}

pub(super) fn all_entries(playbook: &Playbook) -> impl Iterator<Item = &Entry> {
    playbook.rules.iter().chain(playbook.notes.iter())
}

pub(super) fn find_entry(playbook: &Playbook, id: u64) -> Option<&Entry> {
    all_entries(playbook).find(|entry| entry.id == id)
}

pub(super) fn filter_count(playbook: Option<&Playbook>, query: &str) -> usize {
    if query.is_empty() {
        return 0;
    }
    let Some(playbook) = playbook else {
        return 0;
    };
    all_entries(playbook)
        .filter(|entry| entry_matches(entry, query))
        .count()
}

fn entry_matches(entry: &Entry, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    format!("#{}", entry.id).contains(query)
        || (!entry.sensitive && entry.text.to_lowercase().contains(query))
        || entry
            .learned
            .name
            .as_deref()
            .is_some_and(|name| name.to_lowercase().contains(query))
        || entry
            .anchored_paths
            .iter()
            .any(|path| path.to_lowercase().contains(query))
        || (entry.stale && "stale".contains(query))
        || (entry.pinned && "pinned".contains(query))
}

fn scope_matches(entry: &Entry, scope: MemoryScope) -> bool {
    match scope {
        MemoryScope::All => true,
        MemoryScope::Project => entry.store != Store::Personal,
        MemoryScope::Yours => entry.store == Store::Personal,
    }
}

pub(super) fn page(
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let Some(playbook) = playbook else {
        return vec![div()
            .py(px(24.))
            .text_size(theme::ui_text(TEXT_XS_H))
            .text_color(t.text_tertiary)
            .child(t!("Reading…"))
            .into_any_element()];
    };

    let project_name = crate::ui::path::file_name(std::path::Path::new(folder));
    let entries: Vec<&Entry> = all_entries(playbook).collect();
    let project_count = entries
        .iter()
        .filter(|e| e.store != Store::Personal)
        .count();
    let yours_count = entries
        .iter()
        .filter(|e| e.store == Store::Personal)
        .count();
    let all_count = entries.len();
    let pinned_count = entries.iter().filter(|e| e.pinned).count();
    let stale_count = entries.iter().filter(|e| e.stale).count();

    let bar = toolbar(
        settings,
        playbook.dreaming.as_ref(),
        (project_count, yours_count, all_count),
        pinned_count,
        stale_count,
        folder,
        this,
        cx,
    );

    let dream_panel = settings
        .dream_log_open
        .then(|| {
            dream_log_panel(
                playbook.dreaming.as_ref(),
                folder,
                &settings.dream_changes_open,
                this,
                cx,
            )
        })
        .flatten();

    let matches_filters = |entry: &&Entry| {
        scope_matches(entry, settings.mem_scope)
            && (!settings.mem_pinned_only || entry.pinned)
            && (!settings.mem_stale_only || entry.stale)
            && entry_matches(entry, query)
    };

    let mut rules: Vec<&Entry> = entries
        .iter()
        .copied()
        .filter(|e| is_rule(e))
        .filter(matches_filters)
        .collect();
    rules.sort_by_key(|e| e.id);

    let mut knowledge: Vec<&Entry> = entries
        .iter()
        .copied()
        .filter(|e| !is_rule(e))
        .filter(matches_filters)
        .collect();
    knowledge.sort_by_key(|e| std::cmp::Reverse(e.learned.at));

    let has_project_rules = entries
        .iter()
        .any(|e| is_rule(e) && e.store != Store::Personal);
    let plain = query.is_empty() && !settings.mem_pinned_only && !settings.mem_stale_only;

    let mut out = vec![bar];
    if let Some(panel) = dream_panel {
        out.push(panel);
    }

    if !rules.is_empty() {
        let agents_md_link = has_project_rules.then(|| {
            let (this, folder) = (this.clone(), folder.to_owned());
            BaseButton::new("home-mem-agents-md")
                .h(px(24.))
                .px(px(6.))
                .rounded(theme::radius_2())
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .hover({
                    let hover = t.surface_hover;
                    let ink = t.text_primary;
                    move |s| s.bg(hover).text_color(ink)
                })
                .on_click(move |_, _, cx| {
                    let folder = folder.clone();
                    this.update(cx, |bench, cx| write_agents_file(bench, &folder, cx));
                })
                .child(t!("Write into AGENTS.md"))
                .into_any_element()
        });
        out.push(
            div()
                .mt(px(18.))
                .flex()
                .flex_col()
                .child(section_head(
                    t!("Rules"),
                    Some(SharedString::from(rules.len().to_string())),
                    Some(t!("Always followed by every agent").into()),
                    agents_md_link,
                    cx,
                ))
                .child(entry_list(
                    &rules,
                    true,
                    query.is_empty(),
                    settings,
                    folder,
                    &project_name,
                    this,
                    cx,
                ))
                .into_any_element(),
        );
    }

    if !knowledge.is_empty() {
        out.push(
            div()
                .mt(px(20.))
                .flex()
                .flex_col()
                .child(section_head(
                    t!("Knowledge"),
                    Some(SharedString::from(knowledge.len().to_string())),
                    Some(t!("Facts agents look up when needed").into()),
                    None,
                    cx,
                ))
                .child(entry_list(
                    &knowledge,
                    false,
                    query.is_empty(),
                    settings,
                    folder,
                    &project_name,
                    this,
                    cx,
                ))
                .into_any_element(),
        );
    }

    if rules.is_empty() && knowledge.is_empty() {
        let empty = if !query.is_empty() {
            t!("Nothing in memory matches “{query}”.", query = query)
        } else if settings.mem_stale_only {
            t!("Nothing is stale.").to_owned()
        } else if settings.mem_pinned_only {
            t!("Nothing is pinned.").to_owned()
        } else {
            t!("Nothing here yet.").to_owned()
        };
        out.push(
            div()
                .py(px(18.))
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(empty)
                .into_any_element(),
        );
    }

    if plain {
        let (this_dec, folder_dec) = (this.clone(), folder.to_owned());
        out.push(
            div()
                .mt(px(20.))
                .flex()
                .items_center()
                .gap(SPACE_3)
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(
                    div().flex_1().min_w_0().child(t!(
                        "Every brief: all rules, pinned notes, up to 12 notes a task names, and its decisions."
                    )),
                )
                .child(
                    BaseButton::new("home-mem-open-decisions")
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(SPACE_1)
                        .px(px(6.))
                        .h(px(22.))
                        .rounded(theme::radius_2())
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_secondary)
                        .hover({
                            let hover = t.surface_hover;
                            let ink = t.text_primary;
                            move |s| s.bg(hover).text_color(ink)
                        })
                        .on_click(move |_, _, cx| {
                            let folder = folder_dec.clone();
                            this_dec.update(cx, |bench, cx| {
                                bench.set_playbook_tab(&folder, Tab::Decisions, cx)
                            });
                        })
                        .child(t!("Open Decisions"))
                        .child(ui::icon(Icon::ExternalLink, 11.)),
                )
                .into_any_element(),
        );
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn toolbar(
    settings: &PlaybookTab,
    dream: Option<&DreamState>,
    (project_n, yours_n, all_n): (usize, usize, usize),
    pinned_n: usize,
    stale_n: usize,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let active_idx = match settings.mem_scope {
        MemoryScope::Project => 0,
        MemoryScope::Yours => 1,
        MemoryScope::All => 2,
    };
    let scope_seg = {
        let (this, folder) = (this.clone(), folder.to_owned());
        Segmented::words(
            "home-mem-scope",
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
            active_idx,
        )
        .on_select(move |at, _, cx| {
            let scope = match *at {
                0 => MemoryScope::Project,
                1 => MemoryScope::Yours,
                _ => MemoryScope::All,
            };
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

    let dream_pill = dream.map(|d| {
        let running = d.status == DreamStatus::Running;
        let label = if running {
            if d.total > 0 {
                format!("{}/{}", d.progress, d.total)
            } else {
                t!("Dreaming").to_owned()
            }
        } else if let Some(last) = d.runs.first() {
            when(last.ran_at)
        } else {
            t!("Dreaming").to_owned()
        };
        let (this, folder) = (this.clone(), folder.to_owned());
        let open = settings.dream_log_open;
        BaseButton::new("home-mem-dream-pill")
            .h(px(26.))
            .px(px(8.))
            .rounded(theme::radius_2())
            .flex()
            .items_center()
            .gap(px(6.))
            .when(open, |btn| btn.bg(t.surface_chosen))
            .text_size(theme::ui_text(TEXT_XS))
            .font_features(theme::tabular())
            .text_color(if running || open {
                t.text_primary
            } else {
                t.text_tertiary
            })
            .hover({
                let hover = t.surface_hover;
                let ink = t.text_primary;
                move |s| s.bg(hover).text_color(ink)
            })
            .on_click(move |_, _, cx| {
                let folder = folder.clone();
                this.update(cx, |bench, cx| bench.toggle_dream_log(&folder, cx));
            })
            .child(ui::icon(Icon::Moon, 13.).text_color(if running {
                t.accent
            } else {
                t.text_tertiary
            }))
            .child(label)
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
        .children(dream_pill)
        .child(add_btn)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn entry_list(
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
        let (stale, pinned, store, org, asks, shut, waiting) = (
            entry.stale,
            entry.pinned,
            entry.store,
            entry.org.clone(),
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
                                            move_entry(bench, &f1, id, to, None, cx)
                                        });
                                    },
                                ));
                            if store == Store::Project && !shut {
                                if let Some(org_name) = org.clone() {
                                    let (t1, f1) = (this_weak.clone(), folder_owned.clone());
                                    popup = popup.item(
                                        PopupMenuItem::new(t!("Move to {store}", store = org_name))
                                            .icon(Icon::Move)
                                            .on_click(move |_, _, cx| {
                                                let _ = t1.update(cx, |bench, cx| {
                                                    if asks {
                                                        ask_admins(bench, &f1, id, &org_name, cx)
                                                    } else {
                                                        move_entry(
                                                            bench,
                                                            &f1,
                                                            id,
                                                            Store::Org,
                                                            Some(&org_name),
                                                            cx,
                                                        )
                                                    }
                                                });
                                            }),
                                    );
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

pub(super) fn inspector(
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
        Inspector::New => {
            let draft = settings.mem_draft;
            let text_ready = !settings.mem_editor.read(cx).value().trim().is_empty();
            let head = div()
                .h(px(44.))
                .flex_none()
                .px(SPACE_4)
                .border_b(theme::border())
                .border_color(t.line_soft)
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(ui::caps(t!("Add to memory"), cx))
                .child(div().flex_1())
                .child(close_btn)
                .into_any_element();

            let kind_seg = {
                let (this, folder) = (this.clone(), folder.to_owned());
                Segmented::words(
                    "home-mem-new-kind",
                    vec![
                        (SharedString::from(t!("Rule")), None),
                        (SharedString::from(t!("Knowledge")), None),
                    ],
                    usize::from(draft.knowledge),
                )
                .on_select(move |at, _, cx| {
                    let folder = folder.clone();
                    let knowledge = *at == 1;
                    this.update(cx, |bench, cx| {
                        if let Some(tab) = bench.settings_of(&folder) {
                            tab.mem_draft.knowledge = knowledge;
                        }
                        bench.parts.redraw_stage(cx);
                    });
                })
            };

            let scope_seg = {
                let (this, folder) = (this.clone(), folder.to_owned());
                Segmented::words(
                    "home-mem-new-scope",
                    vec![
                        (SharedString::from(project_name.clone()), None),
                        (SharedString::from(t!("Yours")), None),
                    ],
                    usize::from(draft.personal),
                )
                .on_select(move |at, _, cx| {
                    let folder = folder.clone();
                    let personal = *at == 1;
                    this.update(cx, |bench, cx| {
                        if let Some(tab) = bench.settings_of(&folder) {
                            tab.mem_draft.personal = personal;
                        }
                        bench.parts.redraw_stage(cx);
                    });
                })
            };

            let pin_sw = {
                let (this, folder) = (this.clone(), folder.to_owned());
                Switch::new("home-mem-new-pin")
                    .checked(draft.pinned)
                    .on_change(move |checked, _, cx| {
                        let folder = folder.clone();
                        let pinned = *checked;
                        this.update(cx, |bench, cx| {
                            if let Some(tab) = bench.settings_of(&folder) {
                                tab.mem_draft.pinned = pinned;
                            }
                            bench.parts.redraw_stage(cx);
                        });
                    })
            };

            let priv_sw = {
                let (this, folder) = (this.clone(), folder.to_owned());
                Switch::new("home-mem-new-priv")
                    .checked(draft.sensitive)
                    .on_change(move |checked, _, cx| {
                        let folder = folder.clone();
                        let sensitive = *checked;
                        this.update(cx, |bench, cx| {
                            if let Some(tab) = bench.settings_of(&folder) {
                                tab.mem_draft.sensitive = sensitive;
                            }
                            bench.parts.redraw_stage(cx);
                        });
                    })
            };

            let body = div()
                .id("home-mem-insp-new-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(SPACE_4)
                .py(SPACE_4)
                .flex()
                .flex_col()
                .child(
                    div()
                        .rounded(theme::radius_2())
                        .bg(t.surface_sunken)
                        .border(theme::border())
                        .border_color(t.border_strong)
                        .text_size(theme::ui_text(13.5))
                        .child(Textarea::new(&settings.mem_editor).bordered(false)),
                )
                .child(
                    div()
                        .mt(SPACE_4)
                        .border_t(theme::border())
                        .border_color(t.line_soft)
                        .child(prop_row(
                            t!("Kind"),
                            kind_seg.into_any_element(),
                            Some(if draft.knowledge {
                                t!("Found when a task names it. It never widens what agents may do.")
                                    .to_owned()
                            } else {
                                t!("Always in the brief. Agents follow it from their next turn.")
                                    .to_owned()
                            }),
                            cx,
                        ))
                        .child(prop_row(
                            t!("Scope"),
                            scope_seg.into_any_element(),
                            Some(if draft.personal {
                                t!("It follows you to every project.").to_owned()
                            } else {
                                t!(
                                    "Every agent on {project} follows it.",
                                    project = project_name
                                )
                            }),
                            cx,
                        ))
                        .child(prop_row(t!("Pinned"), pin_sw.into_any_element(), None, cx))
                        .child(prop_row(
                            t!("Private"),
                            priv_sw.into_any_element(),
                            draft.sensitive.then(|| {
                                t!("Hidden in the list until you show it. Agents still read it.")
                                    .to_owned()
                            }),
                            cx,
                        )),
                )
                .into_any_element();

            let (this_add, folder_add) = (this.clone(), folder.to_owned());
            let (this_cancel, folder_cancel) = (this.clone(), folder.to_owned());
            let foot = div()
                .flex_none()
                .px(SPACE_3)
                .py(SPACE_2H)
                .border_t(theme::border())
                .border_color(t.line_soft)
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(
                    Button::new("home-mem-new-save", t!("Add"), Variant::Primary)
                        .disabled(!text_ready)
                        .on_click(move |_, _, cx| {
                            let folder = folder_add.clone();
                            this_add.update(cx, |bench, cx| create_entry(bench, &folder, cx));
                        }),
                )
                .child(
                    Button::new("home-mem-new-cancel", t!("Cancel"), Variant::Ghost).on_click(
                        move |_, _, cx| {
                            let folder = folder_cancel.clone();
                            this_cancel
                                .update(cx, |bench, cx| bench.close_memory_inspector(&folder, cx));
                        },
                    ),
                )
                .into_any_element();
            (head, body, foot)
        }
        Inspector::Entry(id) => {
            let entry = find_entry(playbook?, id)?;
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
                    .child(
                        div()
                            .rounded(theme::radius_2())
                            .bg(t.surface_sunken)
                            .border(theme::border())
                            .border_color(t.border_strong)
                            .text_size(theme::ui_text(13.5))
                            .child(Textarea::new(&settings.mem_editor).bordered(false)),
                    )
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
                                        this_save.update(cx, |bench, cx| {
                                            save_edit(bench, &folder, id, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("home-mem-edit-cancel", t!("Cancel"), Variant::Ghost)
                                    .on_click(move |_, _, cx| {
                                        let folder = folder_cancel.clone();
                                        this_cancel.update(cx, |bench, cx| {
                                            if let Some(tab) = bench.settings_of(&folder) {
                                                tab.mem_editing = false;
                                            }
                                            bench.parts.redraw_stage(cx);
                                        });
                                    }),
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
                                this_show
                                    .update(cx, |bench, cx| bench.toggle_reveal(&folder, id, cx));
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
                                    Button::new(
                                        "home-mem-insp-check",
                                        t!("Check now"),
                                        Variant::Outline,
                                    )
                                    .sized(22., 8., TEXT_2XS_H)
                                    .on_click(
                                        move |_, _, cx| {
                                            let folder = f_chk.clone();
                                            t_chk.update(cx, |bench, cx| {
                                                check_stale_entry(bench, &folder, id, false, cx)
                                            });
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(
                                        "home-mem-insp-stands",
                                        t!("Still stands"),
                                        Variant::Ghost,
                                    )
                                    .sized(22., 8., TEXT_2XS_H)
                                    .on_click(
                                        move |_, _, cx| {
                                            let folder = f_ver.clone();
                                            t_ver.update(cx, |bench, cx| {
                                                check_stale_entry(bench, &folder, id, true, cx)
                                            });
                                        },
                                    ),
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
                .map(|offer| offer_box(entry, offer, folder, &project_name, this, cx));

            let scope_control: AnyElement = if entry.store == Store::Org {
                div()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_primary)
                    .child(entry.org.clone().unwrap_or_else(|| t!("Org").to_owned()))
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
                let cur = usize::from(cur_store == Store::Personal);
                Segmented::words(
                    SharedString::from(format!("home-mem-insp-scope-{id}")),
                    vec![
                        (SharedString::from(project_name.clone()), None),
                        (SharedString::from(t!("Yours")), None),
                    ],
                    cur,
                )
                .on_select(move |at, _, cx| {
                    let to = if *at == 1 {
                        Store::Personal
                    } else {
                        Store::Project
                    };
                    if to != cur_store {
                        let folder = folder_sc.clone();
                        this_sc
                            .update(cx, |bench, cx| move_entry(bench, &folder, id, to, None, cx));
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
                                this_tb.update(cx, |bench, cx| {
                                    update_text(bench, &folder, id, text, cx)
                                });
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
                                t!("Hidden in the list until you show it. Agents still read it.")
                                    .to_owned()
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
                let (this_pr, folder_pr, entry_cloned) =
                    (this.clone(), folder.to_owned(), entry.clone());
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

            (head, body, foot)
        }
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

fn prop_row(label: &str, value: AnyElement, note: Option<String>, cx: &App) -> AnyElement {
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

fn small_tag(label: &str, ink: Hsla, bg: Hsla) -> AnyElement {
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

fn dream_log_panel(
    dream: Option<&DreamState>,
    folder: &str,
    changes_open: &HashSet<String>,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let dream = dream?;
    let t = Tokens::get(cx).clone();
    let running = dream.status == DreamStatus::Running;
    let last = dream.runs.first();

    let action = if running {
        let (this, folder) = (this.clone(), folder.to_owned());
        Button::new("home-dream-stop", t!("Stop"), Variant::Outline)
            .icon(Icon::Stop)
            .sized(22., 8., TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                let folder = folder.clone();
                this.update(cx, |bench, cx| stop_dream(bench, &folder, cx));
            })
            .into_any_element()
    } else {
        let (this, folder) = (this.clone(), folder.to_owned());
        Button::new("home-dream-now", t!("Dream now"), Variant::Outline)
            .icon(Icon::Moon)
            .sized(22., 8., TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                let folder = folder.clone();
                this.update(cx, |bench, cx| start_dream(bench, &folder, cx));
            })
            .into_any_element()
    };

    let summary = if running {
        if dream.total > 0 {
            t!(
                "Dreaming · checking {progress} of {total} entries",
                progress = dream.progress,
                total = dream.total
            )
        } else {
            t!("Dreaming · checking notes against the code").to_owned()
        }
    } else if let Some(run) = last {
        t!(
            "Last dream {ago} · {summary}",
            ago = when(run.ran_at),
            summary = dream_summary(run)
        )
    } else {
        t!("Not run yet.").to_owned()
    };

    let last_rows: Vec<AnyElement> = match last {
        Some(run) if !run.changes.is_empty() => run
            .changes
            .iter()
            .map(|change| {
                dream_change_row(
                    folder,
                    &run.id,
                    change,
                    None,
                    changes_open.contains(&change.id),
                    this,
                    cx,
                )
            })
            .collect(),
        Some(_) => vec![div()
            .px(SPACE_3H)
            .py(SPACE_1H)
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .child(t!("Nothing to tidy this time."))
            .into_any_element()],
        None => Vec::new(),
    };

    let earlier: Vec<AnyElement> = dream
        .runs
        .iter()
        .skip(1)
        .take(5)
        .map(|run| {
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .min_h(px(28.))
                .px(SPACE_3H)
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(ui::icon(Icon::Moon, 11.).text_color(t.text_tertiary))
                .child(div().flex_1().min_w_0().truncate().child(format!(
                    "{} · {} · {}",
                    when(run.ran_at),
                    run.how,
                    dream_summary(run)
                )))
                .into_any_element()
        })
        .collect();

    let progress_bar = running.then(|| {
        let share = if dream.total > 0 {
            (dream.progress as f32 / dream.total as f32).clamp(0.08, 1.0)
        } else {
            0.35
        };
        div()
            .h(px(1.))
            .w(relative(share))
            .bg(t.accent.opacity(0.75))
    });

    Some(
        div()
            .mt(SPACE_2H)
            .rounded(theme::radius_3())
            .bg(t.surface_overlay)
            .border(theme::border())
            .border_color(t.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(SPACE_3H)
                    .pt(SPACE_2H)
                    .pb(SPACE_1)
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(ui::icon(Icon::Moon, 13.).text_color(t.text_tertiary))
                    .child(
                        div()
                            .text_size(theme::ui_text(TEXT_SM))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .child(t!("Dreaming")),
                    )
                    .child(div().flex_1())
                    .child(action),
            )
            .child(
                div()
                    .px(SPACE_3H)
                    .pb(SPACE_2)
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(summary),
            )
            .children(progress_bar)
            .children(last_rows)
            .when(!earlier.is_empty(), |panel| {
                panel
                    .child(div().px(SPACE_3H).pt(SPACE_2).child(section_head(
                        t!("Earlier"),
                        None,
                        None,
                        None,
                        cx,
                    )))
                    .children(earlier)
            })
            .child(
                div()
                    .px(SPACE_3H)
                    .py(SPACE_2)
                    .border_t(theme::border())
                    .border_color(t.line_soft)
                    .text_size(theme::ui_text(TEXT_2XS_H))
                    .text_color(t.text_tertiary)
                    .child(t!(
                        "A dream never changes your rules. Undo puts a change back at once."
                    )),
            )
            .into_any_element(),
    )
}

fn dream_change_row(
    folder: &str,
    run_id: &str,
    change: &DreamChangeView,
    run_ago: Option<String>,
    open: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (kind_icon, kind_tint, lead) = match change.kind {
        DreamChangeKind::Merge => (
            Icon::Merge,
            t.text_tertiary,
            t!("Merged {n} into", n = change.before.len()),
        ),
        DreamChangeKind::Retire => (Icon::Stash, t.text_tertiary, t!("Retired").to_owned()),
        DreamChangeKind::Pin => (Icon::Pin, t.text_tertiary, t!("Pinned").to_owned()),
        DreamChangeKind::Contradiction => (Icon::Warning, t.warn, t!("Needs a look").to_owned()),
    };
    let primary_text = match change.kind {
        DreamChangeKind::Merge => change
            .after
            .as_deref()
            .or_else(|| change.before.first().map(|b| b.text.as_str()))
            .unwrap_or_default(),
        _ => change
            .before
            .first()
            .map(|b| b.text.as_str())
            .unwrap_or_default(),
    };
    let aside = if change.undone {
        Some(t!("Undone").to_owned())
    } else {
        run_ago.or_else(|| change.short.clone())
    };
    let undoable = !matches!(change.kind, DreamChangeKind::Contradiction);

    let undo_control = undoable.then(|| {
        let (undo_this, undo_folder, undo_run, undo_change) = (
            this.clone(),
            folder.to_owned(),
            run_id.to_owned(),
            change.id.clone(),
        );
        let (kind, before_count, redo) = (change.kind, change.before.len(), change.undone);
        let btn = if redo {
            Button::new(
                SharedString::from(format!("home-dream-redo-{}", change.id)),
                t!("Redo"),
                Variant::Ghost,
            )
            .sized(20., 7., TEXT_2XS_H)
        } else {
            Button::new(
                SharedString::from(format!("home-dream-undo-{}", change.id)),
                t!("Undo"),
                Variant::Ghost,
            )
            .icon(Icon::Undo)
            .sized(20., 7., TEXT_2XS_H)
        };
        div()
            .flex_none()
            .when(!redo, |wrap| {
                wrap.opacity(0.).group_hover(DREAM_ROW, |s| s.opacity(1.))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(btn.on_click(move |_, _, cx| {
                cx.stop_propagation();
                undo_this.update(cx, |bench, cx| {
                    undo_or_redo_dream(
                        bench,
                        &undo_folder,
                        &undo_run,
                        &undo_change,
                        redo,
                        kind,
                        before_count,
                        cx,
                    );
                });
            }))
    });

    let (toggle_this, toggle_folder, toggle_id) =
        (this.clone(), folder.to_owned(), change.id.clone());
    let header = div()
        .id(SharedString::from(format!("home-dream-chg-{}", change.id)))
        .group(DREAM_ROW)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .min_h(px(30.))
        .px(SPACE_3H)
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(if change.undone {
            t.text_tertiary
        } else {
            t.text_secondary
        })
        .cursor_pointer()
        .hover(move |s| s.bg(t.surface_hover))
        .clicks(move |_, _, cx| {
            toggle_this.update(cx, |bench, cx| {
                bench.toggle_dream_change(&toggle_folder, toggle_id.clone(), cx)
            });
        })
        .child(motion::turn(
            SharedString::from(format!("home-dream-chg-chev-{}", change.id)),
            motion::fold_angle(open),
            motion::DETAIL_FOLD,
            ui::icon(Icon::Chevron, 10.).text_color(t.text_tertiary),
        ))
        .child(ui::icon(kind_icon, 12.).text_color(kind_tint))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(lead),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(if change.undone {
                    t.text_tertiary
                } else {
                    t.text_primary
                })
                .when(change.undone, |el| el.line_through())
                .child(primary_text.to_owned()),
        )
        .children(aside.map(|aside| {
            div()
                .flex_none()
                .text_size(theme::ui_text(TEXT_2XS))
                .text_color(t.text_tertiary)
                .child(aside)
        }))
        .children(undo_control);

    div()
        .flex()
        .flex_col()
        .child(header)
        .when(open, |wrap| wrap.child(dream_change_diff(change, &t)))
        .into_any_element()
}

fn dream_change_diff(change: &DreamChangeView, t: &Tokens) -> AnyElement {
    let diff_line = |bg: Hsla,
                     mark: &'static str,
                     mark_color: Hsla,
                     text: String,
                     text_color: Hsla,
                     meta: Option<String>| {
        div()
            .flex()
            .items_baseline()
            .gap(SPACE_2)
            .px(SPACE_2)
            .py(SPACE_0)
            .rounded(theme::radius_1())
            .bg(bg)
            .text_size(theme::ui_text(TEXT_XS))
            .line_height(theme::ui_text(17.))
            .child(
                div()
                    .flex_none()
                    .w(px(8.))
                    .font(theme::mono())
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(mark_color)
                    .child(mark),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .text_color(text_color)
                    .child(text),
            )
            .children(meta.map(|meta| {
                div()
                    .flex_none()
                    .pl(SPACE_2)
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_tertiary)
                    .whitespace_nowrap()
                    .child(meta)
            }))
    };

    let (before_bg, before_mark, before_mark_color, before_text_color) = match change.kind {
        DreamChangeKind::Pin | DreamChangeKind::Contradiction => (
            t.surface_hover.opacity(0.6),
            "·",
            t.text_tertiary,
            t.text_primary,
        ),
        DreamChangeKind::Merge | DreamChangeKind::Retire => {
            (t.danger.opacity(0.06), "−", t.danger, t.text_secondary)
        }
    };

    let before_lines = change.before.iter().map(|note| {
        let meta = format!("{} · {}", note.who, said::day(note.at));
        diff_line(
            before_bg,
            before_mark,
            before_mark_color,
            note.text.clone(),
            before_text_color,
            Some(meta),
        )
    });

    let after_line = (change.kind == DreamChangeKind::Merge)
        .then_some(change.after.as_ref())
        .flatten()
        .map(|after| {
            diff_line(
                t.live.opacity(0.06),
                "+",
                t.live,
                after.clone(),
                t.text_primary,
                None,
            )
        });

    let why = if change.undone {
        Some(match change.kind {
            DreamChangeKind::Merge => {
                t!("Undone. The notes above are back as they were, and the merged one is gone.")
                    .to_owned()
            }
            DreamChangeKind::Retire => t!("Undone. It is back in Knowledge.").to_owned(),
            DreamChangeKind::Pin => t!("Undone. Agents find it by search again.").to_owned(),
            DreamChangeKind::Contradiction => t!("Dismissed.").to_owned(),
        })
    } else {
        change.why.clone()
    };

    div()
        .flex()
        .flex_col()
        .gap(SPACE_0)
        .pl(px(38.))
        .pr(SPACE_3H)
        .pt(SPACE_1)
        .pb(SPACE_2)
        .children(before_lines)
        .children(after_line)
        .children(why.map(|why| {
            div()
                .px(SPACE_2)
                .pt(px(4.))
                .text_size(theme::ui_text(TEXT_2XS_H))
                .line_height(theme::ui_text(16.))
                .text_color(t.text_tertiary)
                .whitespace_normal()
                .child(why)
        }))
        .into_any_element()
}

fn dream_summary(run: &DreamRunView) -> String {
    let mut parts = Vec::new();
    if run.counts.merged > 0 {
        parts.push(t!("{n} merged", n = run.counts.merged));
    }
    if run.counts.retired > 0 {
        parts.push(t!("{n} retired", n = run.counts.retired));
    }
    if run.counts.pinned > 0 {
        parts.push(t!("{n} pinned", n = run.counts.pinned));
    }
    if run.counts.needs_check > 0 {
        parts.push(t!("{n} needs check", n = run.counts.needs_check));
    }
    if parts.is_empty() {
        if run.changes.is_empty() {
            t!("nothing to tidy").to_owned()
        } else {
            t!("all undone").to_owned()
        }
    } else {
        parts.join(" · ")
    }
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
                        this.update(cx, |bench, cx| move_entry(bench, folder, id, to, None, cx))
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

fn when(at: u64) -> String {
    let minutes = crate::ui::time::now_ms().saturating_sub(at) / 60_000;
    match minutes {
        0 => t!("just now").to_owned(),
        1..60 => t!("{minutes}m ago", minutes = minutes),
        60..1440 => t!("{hours}h ago", hours = minutes / 60),
        _ => said::day(at),
    }
}

fn store_name(store: Store, project: &str, org: Option<&str>) -> String {
    match (store, org) {
        (Store::Personal, _) => t!("Yours").to_owned(),
        (Store::Org, Some(org)) => org.to_owned(),
        _ => project.to_owned(),
    }
}

fn write_agents_file(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::PromoteRules>(MemoryParams {
            project: folder.to_owned(),
        });
    bench.report(
        asked,
        t!("AGENTS.md was not written"),
        |bench, _, cx| {
            bench.notify(
                toast::success(t!("Written into AGENTS.md, uncommitted for you to review")),
                cx,
            )
        },
        cx,
    );
}

fn start_dream(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::DreamNow>(DreamNowParams {
            project: folder.to_owned(),
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("Dream could not run"),
        move |bench, state: DreamState, cx| {
            let msg = match state.runs.first() {
                Some(run)
                    if run.counts.merged > 0
                        || run.counts.retired > 0
                        || run.counts.pinned > 0
                        || run.counts.needs_check > 0 =>
                {
                    t!("Dream finished: {summary}.", summary = dream_summary(run))
                }
                _ => t!("Dream finished. Nothing new to tidy.").to_owned(),
            };
            bench.apply_dream_state(&folder, state, cx);
            bench.notify(toast::success(msg), cx);
        },
        cx,
    );
}

fn stop_dream(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::DreamStop>(MemoryParams {
            project: folder.to_owned(),
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("Dream could not be stopped"),
        move |bench, state: DreamState, cx| {
            bench.apply_dream_state(&folder, state, cx);
            bench.notify(toast::info(t!("Dream stopped. Nothing was changed.")), cx);
        },
        cx,
    );
}

#[allow(clippy::too_many_arguments)]
fn undo_or_redo_dream(
    bench: &mut Workbench,
    folder: &str,
    run_id: &str,
    change_id: &str,
    redo: bool,
    kind: DreamChangeKind,
    before_count: usize,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::DreamUndo>(DreamChangeParams {
            project: folder.to_owned(),
            run_id: run_id.to_owned(),
            change_id: change_id.to_owned(),
            redo,
        });
    let folder = folder.to_owned();
    let msg = if redo {
        match kind {
            DreamChangeKind::Merge => t!("Merged again.").to_owned(),
            DreamChangeKind::Retire => t!("Retired again.").to_owned(),
            DreamChangeKind::Pin => t!("Pinned again.").to_owned(),
            DreamChangeKind::Contradiction => t!("Restored.").to_owned(),
        }
    } else {
        match kind {
            DreamChangeKind::Merge => {
                t!("Merge undone. The {n} notes are back.", n = before_count)
            }
            DreamChangeKind::Retire => t!("Put back in Knowledge.").to_owned(),
            DreamChangeKind::Pin => t!("Unpinned. Agents find it by search again.").to_owned(),
            DreamChangeKind::Contradiction => t!("Dismissed.").to_owned(),
        }
    };
    bench.report(
        asked,
        if redo {
            t!("Could not redo change")
        } else {
            t!("Could not undo change")
        },
        move |bench, state: DreamState, cx| {
            bench.apply_dream_state(&folder, state, cx);
            bench.notify(toast::success(msg), cx);
        },
        cx,
    );
}

fn check_stale_entry(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    verify: bool,
    cx: &mut Context<Workbench>,
) {
    bench.set_checking_stale(folder, id, true, cx);
    let asked = bench
        .target()
        .request_typed::<call::MemoryCheckStale>(MemoryCheckStaleParams {
            project: folder.to_owned(),
            id,
            verify,
        });
    let folder = folder.to_owned();
    cx.spawn(async move |bench, cx| {
        let result = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            bench.set_checking_stale(&folder, id, false, cx);
            match result {
                Ok(playbook) => {
                    let still_stale = all_entries(&playbook)
                        .find(|e| e.id == id)
                        .is_some_and(|e| e.stale);
                    bench.apply_playbook(&folder, playbook, cx);
                    let msg = if verify {
                        t!("Marked as still standing.")
                    } else if still_stale {
                        t!("Still stale — anchored file missing or check failed.")
                    } else {
                        t!("Checked just now — still valid.")
                    };
                    bench.notify(toast::success(msg), cx);
                }
                Err(error) => {
                    bench.notify(toast::error(format!("{}: {error}", t!("Check failed"))), cx);
                }
            }
        });
    })
    .detach();
}

fn update(project: &str, id: u64) -> MemoryUpdateParams {
    MemoryUpdateParams {
        project: project.to_owned(),
        id,
        text: None,
        wrong: None,
        retire: false,
        about: None,
        check: None,
        drop_check: false,
        goal: None,
        store: None,
        not_now: false,
        kept: false,
        words: None,
        pinned: None,
        sensitive: None,
        supersedes: None,
    }
}

fn create_entry(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let Some(tab) = bench.project_settings.get(folder) else {
        return;
    };
    let text = tab.mem_editor.read(cx).value().trim().to_owned();
    if text.is_empty() {
        return;
    }
    let draft = tab.mem_draft;
    let store = if draft.personal {
        Store::Personal
    } else {
        Store::Project
    };
    let entry = if draft.knowledge {
        NewMemory::Knowledge {
            text,
            about: Vec::new(),
            sensitive: draft.sensitive,
            check: None,
            store,
            pinned: draft.pinned,
            supersedes: None,
        }
    } else {
        NewMemory::Rule {
            text,
            goal: None,
            sensitive: draft.sensitive,
            store,
            pinned: draft.pinned,
            supersedes: None,
        }
    };
    let asked = bench
        .target()
        .request_typed::<call::MemoryAdd>(MemoryAddParams {
            project: folder.to_owned(),
            entry,
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("Could not add to memory"),
        move |bench, _, cx| {
            bench.close_memory_inspector(&folder, cx);
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(t!("Added to memory")), cx);
        },
        cx,
    );
}

fn save_edit(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let Some(tab) = bench.project_settings.get(folder) else {
        return;
    };
    let text = tab.mem_editor.read(cx).value().trim().to_owned();
    if text.is_empty() {
        return;
    }
    update_text(bench, folder, id, text, cx);
}

fn update_text(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    text: String,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            text: Some(text),
            ..update(folder, id)
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not saved"),
        move |bench, _, cx| {
            if let Some(tab) = bench.settings_of(&folder) {
                tab.mem_editing = false;
            }
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(t!("Saved")), cx);
        },
        cx,
    );
}

fn set_pinned(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    pinned: bool,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            pinned: Some(pinned),
            ..update(folder, id)
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not changed"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
            bench.notify(
                toast::success(if pinned { t!("Pinned") } else { t!("Unpinned") }),
                cx,
            );
        },
        cx,
    );
}

fn set_sensitive(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    sensitive: bool,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            sensitive: Some(sensitive),
            ..update(folder, id)
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not changed"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
        },
        cx,
    );
}

fn promote_to_rule(bench: &mut Workbench, folder: &str, entry: Entry, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryAdd>(MemoryAddParams {
            project: folder.to_owned(),
            entry: NewMemory::Rule {
                text: entry.text,
                goal: None,
                sensitive: entry.sensitive,
                store: entry.store,
                pinned: entry.pinned,
                supersedes: None,
            },
        });
    let folder = folder.to_owned();
    let old_id = entry.id;
    bench.report(
        asked,
        t!("Could not make it a rule"),
        move |bench, _, cx| {
            let retire_call =
                bench
                    .target()
                    .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
                        retire: true,
                        ..update(&folder, old_id)
                    });
            let folder_after = folder.clone();
            bench.report(
                retire_call,
                t!("Added as a rule, but the old note stayed"),
                move |bench, _, cx| {
                    bench.close_memory_inspector(&folder_after, cx);
                    bench.reload_playbook(&folder_after, cx);
                    bench.notify(toast::success(t!("Made into a rule")), cx);
                },
                cx,
            );
        },
        cx,
    );
}

fn moved_toast(to: Store, folder: &str, org: Option<&str>) -> String {
    let project = crate::ui::path::file_name(std::path::Path::new(folder));
    t!("Moved to {store}", store = store_name(to, &project, org))
}

fn move_entry(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    to: Store,
    org: Option<&str>,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(to),
            ..update(folder, id)
        });
    let said = moved_toast(to, folder, org);
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not moved"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(said), cx);
        },
        cx,
    );
}

fn ask_admins(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    org: &str,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(Store::Org),
            ..update(folder, id)
        });
    let said = t!("Sent to {org}'s admins", org = org);
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not sent"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(said), cx);
        },
        cx,
    );
}

fn take_back(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(Store::Project),
            ..update(folder, id)
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not taken back"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(t!("Taken back")), cx);
        },
        cx,
    );
}

fn not_now(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            not_now: true,
            ..update(folder, id)
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("It was not changed"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder, cx);
            bench.notify(toast::success(t!("Kept where it is")), cx);
        },
        cx,
    );
}

fn retire(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let folder_owned = folder.to_owned();
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            retire: true,
            ..update(folder, id)
        });
    bench.report(
        asked,
        t!("It was not removed"),
        move |bench, _, cx| {
            bench.reload_playbook(&folder_owned, cx);
            bench.notify(toast::success(t!("Removed from Memory")), cx);
        },
        cx,
    );
}

pub(crate) fn flip_kept_scope(bench: &mut Workbench, rule: &KeptRule, cx: &mut Context<Workbench>) {
    let to = rule.store.other();
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(to),
            kept: true,
            words: (!rule.words.is_empty()).then(|| rule.words.clone()),
            ..update(&rule.project, rule.id)
        });
    let said = moved_toast(to, &rule.project, None);
    bench.report(
        asked,
        t!("It was not moved"),
        move |bench, _, cx| bench.notify(toast::success(said), cx),
        cx,
    );
}

pub(crate) fn undo_kept(bench: &mut Workbench, rule: &KeptRule, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            retire: true,
            kept: true,
            words: (!rule.words.is_empty()).then(|| rule.words.clone()),
            ..update(&rule.project, rule.id)
        });
    bench.report(
        asked,
        t!("It was not removed"),
        |bench, _, cx| bench.notify(toast::success(t!("Removed from Memory")), cx),
        cx,
    );
}

pub(crate) fn restore(
    bench: &mut Workbench,
    target: &Target,
    line: &RuleChange,
    cx: &mut Context<Workbench>,
) {
    if line.moved {
        let asked = target.request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(line.store.other()),
            kept: true,
            words: Some(line.text.clone()),
            ..update(&line.project, line.rule)
        });
        let back = moved_toast(line.store.other(), &line.project, None);
        bench.report(
            asked,
            t!("It was not moved back"),
            move |bench, _, cx| bench.notify(toast::success(back), cx),
            cx,
        );
        return;
    }
    let failed = t!("It was not brought back");
    let back = |bench: &mut Workbench, _, cx: &mut Context<Workbench>| {
        bench.notify(toast::success(t!("Back in Memory")), cx)
    };
    match &line.was {
        Some(was) => {
            let asked = target.request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
                text: Some(was.clone()),
                kept: true,
                words: Some(line.text.clone()),
                ..update(&line.project, line.rule)
            });
            bench.report(asked, failed, back, cx);
        }
        None => {
            let asked = target.request_typed::<call::MemoryAdd>(MemoryAddParams {
                project: line.project.clone(),
                entry: NewMemory::Rule {
                    text: line.text.clone(),
                    goal: None,
                    sensitive: false,
                    store: line.store,
                    pinned: false,
                    supersedes: None,
                },
            });
            bench.report(asked, failed, back, cx);
        }
    }
}
