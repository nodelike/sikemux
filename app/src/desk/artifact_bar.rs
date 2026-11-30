//! Direction A artifact header bar: clickable title opening the session-scoped artifact switcher,
//! version badge, quiet accent update pill, ‹ i/N › stepper, and Bookmark / Share controls.

use gpui_kit::base::Selectable;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, Anchor, AnyElement, App, Context, Div, ElementId, FontWeight, Hsla,
    InteractiveElement, Interactivity, IntoElement, ParentElement, RenderOnce, SharedString,
    Stateful, StatefulInteractiveElement, StyleRefinement, Styled, WeakEntity, Window,
};
use sikemux_calls::harness::PageLife;

use crate::icons::Icon;
use crate::theme::{
    radius_2, ui_text, Tokens, SPACE_1, SPACE_1H, SPACE_2, TEXT_2XS, TEXT_3XS, TEXT_3XS_H, TEXT_SM,
    TEXT_XS,
};
use crate::ui::{self, Clicks, IconButton};
use crate::workbench::Workbench;

/// Desk width below which secondary bar metadata (version tag) folds away and the quiet notice
/// pill caps narrower so the bar stays legible beside a chat pane (~520px).
const NARROW_BAR: f32 = 600.;

pub(super) struct ArtifactBarInput {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) group: Option<(String, String)>,
    pub(super) tab_id: Option<String>,
    pub(super) asked_call_id: Option<String>,
}

pub(super) fn populate(
    bar: Div,
    bench: &Workbench,
    agent: &str,
    input: ArtifactBarInput,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = Tokens::get(cx).clone();
    if !bench.pages.has_requested_session(agent) {
        let (this, agent_id) = (cx.weak_entity(), agent.to_owned());
        cx.defer(move |cx| {
            let _ = this.update(cx, |bench, cx| {
                let target = bench.chat_target(&agent_id);
                bench.want_session_pages(&agent_id, target, cx);
            });
        });
    }
    if bench.pages.page(&input.id).is_none() {
        if let Some(folder) = crate::calls::project_of(bench, agent) {
            let (this, agent_id, page_id) = (cx.weak_entity(), agent.to_owned(), input.id.clone());
            cx.defer(move |cx| {
                let _ = this.update(cx, |bench, cx| {
                    let target = bench.chat_target(&agent_id);
                    bench.refresh_pages_if_missing(&folder, &page_id, target, cx)
                });
            });
        }
    }

    let narrow = bench.desks.read(cx).bar_narrow(agent);
    let session_items = bench.session_artifacts(agent, cx);
    let total = session_items.len();
    let current_idx = session_items
        .iter()
        .position(|item| item.id == input.id || item.is_active);
    let versions = bench
        .pages
        .page(&input.id)
        .map(|page| page.versions)
        .or_else(|| {
            current_idx
                .and_then(|idx| session_items.get(idx))
                .map(|item| item.versions)
        })
        .unwrap_or(1)
        .max(1);

    let pending = bench
        .desks
        .read(cx)
        .pending_artifact(agent)
        .filter(|pending| pending.id != input.id)
        .cloned();

    let title_cluster = div()
        .flex_1()
        .min_w_0()
        .pl(SPACE_1)
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .child(
            ui::icon(Icon::Presentation, 13.)
                .text_color(t.text_tertiary)
                .flex_none(),
        )
        .child(div().flex_none().text_color(t.text_tertiary).child("·"))
        .child(title_switcher(
            agent,
            &input.id,
            &input.title,
            input.tab_id.clone(),
            cx,
        ))
        .when(!narrow, |row| {
            row.child(ui::mono(format!("v{versions}"), TEXT_3XS_H, cx).flex_none())
        });

    let quiet_pill = pending.map(|pending| {
        let is_revision = pending.group.is_some() && pending.group == input.group;
        quiet_update_pill(agent, pending, is_revision, narrow, cx)
    });

    let stepper = (total > 0).then(|| {
        let ids: Vec<String> = session_items.iter().map(|item| item.id.clone()).collect();
        artifact_stepper(agent, ids, current_idx, cx)
    });

    let asked = input
        .asked_call_id
        .map(|call_id| super::back_to_ask(call_id, agent, cx));
    let keeping = bookmark_and_share(bench, &input.id, &input.title, cx);

    let width_watch = {
        let desks = bench.desks.clone();
        let agent = agent.to_owned();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let is_narrow = bounds.size.width <= px(NARROW_BAR);
                if desks.read(cx).set_bar_narrow(&agent, is_narrow) {
                    ui::redraw_after_paint(window, cx);
                }
            },
        )
        .absolute()
        .inset_0()
    };

    bar.relative()
        .child(width_watch)
        .child(title_cluster)
        .children(quiet_pill)
        .children(asked)
        .children(stepper)
        .when(total > 0 && keeping.is_some(), |row| {
            row.child(
                div()
                    .flex_none()
                    .w(crate::theme::border())
                    .h(px(14.))
                    .mx(px(2.))
                    .bg(t.border),
            )
        })
        .children(keeping.into_iter().flatten())
}

#[derive(IntoElement)]
struct TitleMenuTrigger {
    frame: Stateful<Div>,
    title: SharedString,
    selected: bool,
}

impl Styled for TitleMenuTrigger {
    fn style(&mut self) -> &mut StyleRefinement {
        self.frame.style()
    }
}

impl InteractiveElement for TitleMenuTrigger {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.frame.interactivity()
    }
}

impl Selectable for TitleMenuTrigger {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl RenderOnce for TitleMenuTrigger {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        self.frame
            .min_w_0()
            .flex_shrink(1.)
            .h(px(26.))
            .px(SPACE_1H)
            .ml(px(-4.))
            .rounded(radius_2())
            .flex()
            .items_center()
            .gap(px(5.))
            .cursor_pointer()
            .when(self.selected, |btn| btn.bg(t.surface_hover))
            .hover(move |btn| btn.bg(t.surface_hover))
            .tooltip(ui::tooltip(self.title.clone()))
            .child(
                ui::text(self.title, TEXT_SM, FontWeight::MEDIUM)
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(t.text_primary),
            )
            .child(
                ui::icon(Icon::ChevronDown, 11.)
                    .text_color(t.text_tertiary)
                    .flex_none(),
            )
    }
}

impl DropdownMenu for TitleMenuTrigger {}

fn title_switcher(
    agent: &str,
    current_id: &str,
    title: &str,
    active_tab_id: Option<String>,
    cx: &Context<Workbench>,
) -> impl IntoElement {
    let bench = cx.weak_entity();
    let agent_id = agent.to_owned();
    let current_id = current_id.to_owned();
    let trigger = TitleMenuTrigger {
        frame: div().id(SharedString::from(format!(
            "desk-artifact-title-{agent_id}"
        ))),
        title: title.to_owned().into(),
        selected: false,
    };
    trigger.dropdown_menu_with_anchor(
        Anchor::TopLeft,
        ui::menu(move |popup, _, cx| {
            switcher_menu(
                popup,
                bench.clone(),
                &agent_id,
                &current_id,
                active_tab_id.as_deref(),
                cx,
            )
        }),
    )
}

fn switcher_menu(
    mut popup: PopupMenu,
    bench: WeakEntity<Workbench>,
    agent: &str,
    current_id: &str,
    active_tab_id: Option<&str>,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(workbench) = bench.upgrade() else {
        return popup;
    };
    let read = workbench.read(cx);
    let items = read.session_artifacts(agent, cx);
    let pending_id = read
        .desks
        .read(cx)
        .pending_artifact(agent)
        .map(|pending| pending.id.clone());
    let (has_unpinned, other_tabs) = read.desk_artifact_tab_counts(agent, active_tab_id, cx);
    let count = items.len();

    popup = popup
        .min_w(px(260.))
        .max_w(px(340.))
        .max_h(px(360.))
        .scrollable(true);

    let header_label = t!("This chat · {count}", count = count);
    popup = popup.item(
        PopupMenuItem::element(move |_, cx| {
            let t = Tokens::get(cx);
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(ui::caps(&header_label, cx))
                .child(div().flex_1().h(crate::theme::border()).bg(t.border))
        })
        .disabled(true),
    );

    if items.is_empty() {
        popup = popup.item(PopupMenuItem::label(t!("No artifacts in this chat yet")));
    } else {
        for (index, item) in items.into_iter().enumerate() {
            let chosen = item.id == current_id || item.is_active;
            let is_pending = pending_id.as_deref() == Some(item.id.as_str());
            let is_pinned = item.is_pinned;
            let is_kept = item.life == PageLife::Kept;
            let num = format!("{}", index + 1);
            let row_title: SharedString = if item.title.is_empty() {
                t!("Artifact").into()
            } else {
                item.title.clone().into()
            };
            let author: Option<SharedString> = (!item.agent_name.is_empty()).then(|| {
                if item.agent_name.starts_with('@') {
                    item.agent_name.clone().into()
                } else {
                    format!("@{}", item.agent_name).into()
                }
            });
            let row_id = ElementId::Name(SharedString::from(format!("artifact-pick-{}", item.id)));
            let bench_pick = bench.clone();
            let agent_pick = agent.to_owned();
            let item_id = item.id.clone();

            popup = popup.item(
                PopupMenuItem::element(move |_, cx| {
                    let t = Tokens::get(cx);
                    let side = px(8.);
                    div()
                        .id(row_id.clone())
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h(px(crate::theme::dense(28.)))
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .when(chosen, |row| {
                            row.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(-side)
                                    .right(-side)
                                    .rounded(radius_2())
                                    .bg(t.surface_chosen),
                            )
                        })
                        .child(ui::mono(num.clone(), TEXT_3XS, cx).w(px(16.)).flex_none())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(ui_text(TEXT_XS))
                                .text_color(t.text_primary)
                                .child(row_title.clone()),
                        )
                        .children(author.clone().map(|by| ui::meta(by, cx).flex_none()))
                        .child(
                            div()
                                .flex_none()
                                .min_w(px(24.))
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(5.))
                                .when(is_pending, |marks| {
                                    marks.child(div().size(px(6.)).rounded_full().bg(t.accent))
                                })
                                .when(is_pinned, |marks| {
                                    marks
                                        .child(ui::icon(Icon::Pin, 11.).text_color(t.text_tertiary))
                                })
                                .when(is_kept, |marks| {
                                    marks.child(ui::icon(Icon::Bookmark, 11.).text_color(t.accent))
                                }),
                        )
                })
                .on_click(move |event, _, cx| {
                    let pin = event.modifiers().platform || event.modifiers().control;
                    let _ = bench_pick.update(cx, |bench, cx| {
                        let target = bench.chat_target(&agent_pick);
                        bench.open_page_with(&item_id, Some(&agent_pick), target, pin, cx);
                    });
                }),
            );
        }
    }

    let (bench_unpinned, agent_unpinned) = (bench.clone(), agent.to_owned());
    let (bench_others, agent_others, keep_tab) =
        (bench, agent.to_owned(), active_tab_id.map(str::to_owned));

    popup
        .separator()
        .item(
            PopupMenuItem::new(t!("Close unpinned artifacts"))
                .icon(Icon::Close)
                .disabled(!has_unpinned)
                .on_click(move |_, _, cx| {
                    let _ = bench_unpinned.update(cx, |bench, cx| {
                        bench.close_unpinned_desk_artifacts(&agent_unpinned, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(t!("Close other tabs"))
                .icon(Icon::Close)
                .disabled(other_tabs == 0 || keep_tab.is_none())
                .on_click(move |_, _, cx| {
                    let Some(keep) = keep_tab.as_deref() else {
                        return;
                    };
                    let _ = bench_others.update(cx, |bench, cx| {
                        bench.close_other_desk_tabs(&agent_others, keep, cx);
                    });
                }),
        )
}

fn quiet_update_pill(
    agent: &str,
    pending: super::PendingArtifact,
    is_revision: bool,
    narrow: bool,
    cx: &Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let label = if is_revision {
        t!("Updated · {title}", title = pending.title)
    } else {
        t!("New · {title}", title = pending.title)
    };
    let action_label = if is_revision {
        t!("Reload")
    } else {
        t!("View")
    };
    let (view_agent, view_id) = (agent.to_owned(), pending.id.clone());
    let dismiss_agent = agent.to_owned();
    let hover_bg = Hsla {
        a: 0.26,
        ..t.accent
    };
    let dim_bg = Hsla {
        a: 0.16,
        ..t.accent
    };

    div()
        .id(SharedString::from(format!("artifact-quiet-pill-{agent}")))
        .flex_none()
        .h(px(22.))
        .max_w(px(if narrow { 150. } else { 240. }))
        .pl(SPACE_2)
        .pr(SPACE_1)
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .rounded(px(11.))
        .bg(t.accent.opacity(0.10))
        .border(crate::theme::border())
        .border_color(t.accent.opacity(0.30))
        .tooltip(ui::tooltip(label.clone()))
        .child(
            div()
                .min_w_0()
                .flex_shrink(1.)
                .truncate()
                .text_size(ui_text(TEXT_2XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.accent)
                .child(label),
        )
        .child(
            div()
                .id(SharedString::from(format!("artifact-quiet-view-{agent}")))
                .flex_none()
                .h(px(16.))
                .px(SPACE_1H)
                .rounded(px(8.))
                .flex()
                .items_center()
                .bg(dim_bg)
                .hover(move |btn| btn.bg(hover_bg))
                .cursor_pointer()
                .text_size(ui_text(TEXT_3XS_H))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.accent)
                .child(action_label)
                .clicks(
                    cx.listener(move |bench, event: &gpui_kit::ClickEvent, _, cx| {
                        let pin = event.modifiers().platform || event.modifiers().control;
                        bench.desks.update(cx, |desks, cx| {
                            desks.clear_pending_artifact(&view_agent, cx);
                        });
                        let target = bench.chat_target(&view_agent);
                        bench.open_page_with(&view_id, Some(&view_agent), target, pin, cx);
                    }),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!(
                    "artifact-quiet-dismiss-{agent}"
                )))
                .flex_none()
                .size(px(16.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |btn| btn.bg(dim_bg))
                .tooltip(ui::tooltip(t!("Dismiss")))
                .child(ui::icon(Icon::Close, 10.).text_color(t.accent.opacity(0.75)))
                .clicks(cx.listener(move |bench, _, _, cx| {
                    bench.desks.update(cx, |desks, cx| {
                        desks.clear_pending_artifact(&dismiss_agent, cx);
                    });
                    bench.parts.redraw_stage(cx);
                })),
        )
        .into_any_element()
}

fn artifact_stepper(
    agent: &str,
    ids: Vec<String>,
    current_idx: Option<usize>,
    cx: &Context<Workbench>,
) -> AnyElement {
    let total = ids.len();
    let can_step = total > 1;
    let count_text = match current_idx {
        Some(idx) => format!("{}/{}", idx + 1, total),
        None => format!("–/{total}"),
    };
    let prev_id = can_step
        .then(|| {
            let next = match current_idx {
                Some(idx) => (idx + total - 1) % total,
                None => 0,
            };
            ids.get(next).cloned()
        })
        .flatten();
    let next_id = can_step
        .then(|| {
            let next = match current_idx {
                Some(idx) => (idx + 1) % total,
                None => 0,
            };
            ids.get(next).cloned()
        })
        .flatten();
    let (prev_agent, next_agent) = (agent.to_owned(), agent.to_owned());

    div()
        .flex_none()
        .flex()
        .items_center()
        .child(
            IconButton::new("artifact-prev", Icon::Chevron, t!("Previous artifact"))
                .glyph(11.)
                .width(22.)
                .height(24.)
                .turned(std::f32::consts::PI)
                .disabled(!can_step)
                .on_click(cx.listener(move |bench, _, _, cx| {
                    if let Some(id) = prev_id.as_deref() {
                        let target = bench.chat_target(&prev_agent);
                        bench.open_page(id, Some(&prev_agent), target, cx);
                    }
                })),
        )
        .child(
            ui::mono(count_text, TEXT_3XS_H, cx)
                .min_w(px(28.))
                .text_center()
                .flex_none(),
        )
        .child(
            IconButton::new("artifact-next", Icon::Chevron, t!("Next artifact"))
                .glyph(11.)
                .width(22.)
                .height(24.)
                .disabled(!can_step)
                .on_click(cx.listener(move |bench, _, _, cx| {
                    if let Some(id) = next_id.as_deref() {
                        let target = bench.chat_target(&next_agent);
                        bench.open_page(id, Some(&next_agent), target, cx);
                    }
                })),
        )
        .into_any_element()
}

/// Bookmark (Keep in Artifacts) and Share for the artifact of the agent's tab in front.
fn bookmark_and_share(
    bench: &Workbench,
    id: &str,
    title: &str,
    cx: &mut Context<Workbench>,
) -> Option<[IconButton; 2]> {
    let listed = bench.pages.page(id)?;
    let (life, shared) = (listed.life, listed.shared.is_some());
    let kept = life == PageLife::Kept;
    let accent = Tokens::get(cx).accent;
    let keep_tip = match shared {
        true => t!("Kept in Artifacts while shared").to_owned(),
        false => crate::pages::keep_label(life),
    };
    let page = id.to_owned();
    let keep = IconButton::new("page-keep", Icon::Bookmark, keep_tip)
        .glyph(13.)
        .when(kept, |button| button.tint(accent))
        .disabled(shared)
        .on_click(cx.listener(move |bench, _, _, cx| bench.keep_page(&page, !kept, cx)));
    let share_tip = match shared {
        true => t!("Shared"),
        false => t!("Share"),
    };
    let (share_id, share_title) = (id.to_owned(), title.to_owned());
    let share = IconButton::new("page-share", Icon::Share, share_tip)
        .glyph(13.)
        .when(shared, |button| button.tint(accent))
        .on_click(
            cx.listener(move |bench, _, _, cx| bench.open_page_share(&share_id, &share_title, cx)),
        );
    Some([keep, share])
}
