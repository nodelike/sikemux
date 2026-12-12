use gpui_kit::component::switch::Switch;
use gpui_kit::{
    div, px, AnyElement, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled,
};
use sikemux_view::memory::Store;
use sikemux_view::playbook::Playbook;

use super::actions::create_entry;
use super::inspector::prop_row;
use super::memory_editor;
use crate::playbook::PlaybookTab;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4};
use crate::ui::{self, Button, IconButton, Segmented, Variant};
use crate::workbench::Workbench;

#[allow(clippy::too_many_arguments)]
pub(super) fn new_entry_inspector(
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    project_name: &str,
    close_btn: IconButton,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> (AnyElement, AnyElement, AnyElement) {
    let t = Tokens::get(cx).clone();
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

    let space_home = playbook.is_some_and(|p| p.space_home);
    let space_name = playbook.and_then(|p| p.space_name.clone());
    let (scope_words, scope_stores, cur_idx) = if space_home {
        let label = space_name.clone().unwrap_or_else(|| t!("Space").to_owned());
        (
            vec![
                (SharedString::from(label), None),
                (SharedString::from(t!("Yours")), None),
            ],
            vec![Store::Space, Store::Personal],
            usize::from(draft.store == Store::Personal),
        )
    } else if let Some(ref sname) = space_name {
        (
            vec![
                (SharedString::from(project_name.to_owned()), None),
                (SharedString::from(sname.clone()), None),
                (SharedString::from(t!("Yours")), None),
            ],
            vec![Store::Project, Store::Space, Store::Personal],
            match draft.store {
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
            usize::from(draft.store == Store::Personal),
        )
    };
    let scope_seg = {
        let (this, folder) = (this.clone(), folder.to_owned());
        let seg = Segmented::words("home-mem-new-scope", scope_words, cur_idx);
        seg.on_select(move |at, _, cx| {
            let folder = folder.clone();
            let picked = scope_stores.get(*at).copied().unwrap_or(Store::Project);
            this.update(cx, |bench, cx| {
                if let Some(tab) = bench.settings_of(&folder) {
                    tab.mem_draft.store = picked;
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
        .child(memory_editor(&settings.mem_editor, cx))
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
                        t!("Always in the brief. Agents follow it from their next turn.").to_owned()
                    }),
                    cx,
                ))
                .child(prop_row(
                    t!("Scope"),
                    scope_seg.into_any_element(),
                    Some(match draft.store {
                        Store::Personal => t!("It follows you to every project.").to_owned(),
                        Store::Space => t!(
                            "Shared across every project in {space}.",
                            space = space_name.as_deref().unwrap_or(t!("this space"))
                        ),
                        _ if space_home => t!(
                            "Shared across every project in {space}.",
                            space = space_name.as_deref().unwrap_or(t!("this space"))
                        ),
                        _ => t!(
                            "Every agent on {project} follows it.",
                            project = project_name
                        ),
                    }),
                    cx,
                ))
                .child(prop_row(t!("Pinned"), pin_sw.into_any_element(), None, cx))
                .child(prop_row(
                    t!("Private"),
                    priv_sw.into_any_element(),
                    draft.sensitive.then(|| {
                        t!("Hidden in the list until you show it. Agents still read it.").to_owned()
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
                    this_cancel.update(cx, |bench, cx| bench.close_memory_inspector(&folder, cx));
                },
            ),
        )
        .into_any_element();
    (head, body, foot)
}
