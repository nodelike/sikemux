mod actions;
mod inspector;
mod list;
mod new_entry;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled,
};
use sikemux_view::memory::Store;
use sikemux_view::playbook::{Entry, Playbook};

use self::actions::write_agents_file;
use self::list::{entry_list, toolbar};
use super::{section_head, shared, PlaybookTab, Tab};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_3, TEXT_2XS_H, TEXT_XS, TEXT_XS_H};
use crate::ui;
use crate::workbench::Workbench;

pub(crate) use actions::{flip_kept_scope, restore, undo_kept};
pub(super) use inspector::inspector;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MemoryScope {
    #[default]
    Project,
    Space,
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
    pub(super) store: Store,
    pub(super) pinned: bool,
    pub(super) sensitive: bool,
}

pub(super) fn is_rule(entry: &Entry) -> bool {
    !entry.knowledge
}

pub(super) fn all_entries(playbook: &Playbook) -> impl Iterator<Item = &Entry> {
    playbook.rules.iter().chain(playbook.notes.iter())
}

pub(super) fn find_entry(playbook: &Playbook, id: u64) -> Option<&Entry> {
    all_entries(playbook).find(|entry| entry.id == id)
}

// Keep `Textarea::new` in `playbook/memory.rs` so check-mac-composer's allowlist stays exact.
pub(super) fn memory_editor(editor: &Entity<TextareaState>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .rounded(theme::radius_2())
        .bg(t.surface_sunken)
        .border(theme::border())
        .border_color(t.border_strong)
        .text_size(theme::ui_text(13.5))
        .child(Textarea::new(editor).bordered(false))
}

pub(super) fn filter_count(
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    query: &str,
) -> usize {
    if query.is_empty() {
        return 0;
    }
    let Some(playbook) = playbook else {
        return 0;
    };
    let cards = if shows_space(settings, playbook) {
        shared::filter_count(settings.shared.context.as_ref(), query)
    } else {
        0
    };
    cards
        + all_entries(playbook)
            .filter(|entry| entry_matches(entry, query))
            .count()
}

fn shows_space(settings: &PlaybookTab, playbook: &Playbook) -> bool {
    match settings.mem_scope {
        MemoryScope::Space => true,
        MemoryScope::Project => playbook.space_home,
        MemoryScope::Yours | MemoryScope::All => false,
    }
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

fn scope_matches(entry: &Entry, scope: MemoryScope, space_home: bool) -> bool {
    match scope {
        MemoryScope::All => true,
        MemoryScope::Project if space_home => entry.store == Store::Space,
        MemoryScope::Project => matches!(entry.store, Store::Project | Store::Org),
        MemoryScope::Space => entry.store == Store::Space,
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

    let project_name = if playbook.space_home {
        playbook
            .space_name
            .clone()
            .unwrap_or_else(|| crate::ui::path::file_name(std::path::Path::new(folder)))
    } else {
        crate::ui::path::file_name(std::path::Path::new(folder))
    };
    let entries: Vec<&Entry> = all_entries(playbook).collect();
    let space_home = playbook.space_home;
    let space_name = playbook.space_name.as_deref();
    let project_count = if space_home {
        entries.iter().filter(|e| e.store == Store::Space).count()
    } else {
        entries
            .iter()
            .filter(|e| matches!(e.store, Store::Project | Store::Org))
            .count()
    };
    let space_count = entries.iter().filter(|e| e.store == Store::Space).count();
    let yours_count = entries
        .iter()
        .filter(|e| e.store == Store::Personal)
        .count();
    let all_count = entries.len();
    let in_scope = |e: &&&Entry| scope_matches(e, settings.mem_scope, space_home);
    let pinned_count = (entries.iter().filter(in_scope))
        .filter(|e| e.pinned)
        .count();
    let stale_count = (entries.iter().filter(in_scope))
        .filter(|e| e.stale)
        .count();

    let bar = toolbar(
        settings,
        (project_count, space_count, yours_count, all_count),
        space_home,
        space_name,
        pinned_count,
        stale_count,
        folder,
        this,
        cx,
    );

    let matches_filters = |entry: &&Entry| {
        scope_matches(entry, settings.mem_scope, space_home)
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
    sikemux_base::sort::by_key(&mut rules, |e| e.id);

    let mut knowledge: Vec<&Entry> = entries
        .iter()
        .copied()
        .filter(|e| !is_rule(e))
        .filter(matches_filters)
        .collect();
    sikemux_base::sort::by_key(&mut knowledge, |e| std::cmp::Reverse(e.learned.at));

    let has_project_rules = !space_home
        && entries
            .iter()
            .any(|e| is_rule(e) && matches!(e.store, Store::Project | Store::Org));
    let plain = query.is_empty() && !settings.mem_pinned_only && !settings.mem_stale_only;

    let mut out = vec![bar];
    let mut shows_cards = false;
    if shows_space(settings, playbook) && !settings.mem_pinned_only && !settings.mem_stale_only {
        let (sections, cards) = shared::sections(&settings.shared, folder, query, this, cx);
        shows_cards = cards > 0;
        out.extend(sections);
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
                    settings
                        .wide_rows()
                        .then(|| t!("Always followed by every agent").into()),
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
                    settings
                        .wide_rows()
                        .then(|| t!("Facts agents look up when needed").into()),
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

    if rules.is_empty() && knowledge.is_empty() && !shows_cards {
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
                        "Every agent starts with all the rules, the pinned notes, the decisions on its work, and up to 12 notes its task mentions."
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
                        .child(ui::icon(Icon::ArrowRight, 11.)),
                )
                .into_any_element(),
        );
    }

    out
}
