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
use crate::ui::{self, Clicks, IconButton, MenuRow};
use crate::workbench::Workbench;

/// Desk width below which secondary bar metadata (version tag, +/- zoom steppers) folds away
/// so the bar stays legible beside a chat pane (~520px).
const NARROW_BAR: f32 = 640.;

pub(super) struct ArtifactBarInput {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) group: Option<(String, String)>,
    pub(super) owner: String,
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

    let desks = bench.desks.read(cx);
    let narrow = desks.bar_narrow(agent);
    let pinning = desks.pinning(agent);
    let editing = desks.editing(agent);
    let draft_pins = desks.draft_pin_count(agent);
    let draft_edits = desks.draft_edit_count(agent);
    let zoom = input
        .tab_id
        .as_deref()
        .and_then(|tab_id| Some(desks.engine.as_ref()?.zoom(&input.owner, tab_id)))
        .unwrap_or(1.0);
    let pending = desks
        .pending_artifact(agent)
        .filter(|pending| pending.id != input.id)
        .cloned();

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

    let title_cluster = title_cluster(
        title_switcher(agent, &input.id, &input.title, input.tab_id.clone(), cx),
        versions,
        narrow,
        cx,
    );

    let quiet_pill = pending.map(|pending| {
        let is_revision = pending.group.is_some() && pending.group == input.group;
        quiet_update_pill(agent, pending, is_revision, narrow, cx)
    });

    let review_controls =
        review_cluster(agent, pinning, editing, draft_pins, draft_edits, narrow, cx);

    let zoom_controls = input
        .tab_id
        .as_deref()
        .map(|tab_id| zoom_cluster(&input.owner, tab_id, zoom, narrow, cx));

    let export_control = input
        .tab_id
        .as_deref()
        .map(|tab_id| export_menu(&input.owner, tab_id, &input.title, cx));

    let stepper = (total > 0).then(|| {
        let ids: Vec<String> = session_items.iter().map(|item| item.id.clone()).collect();
        artifact_stepper(agent, ids, current_idx, cx)
    });

    let asked = input.asked_call_id.map(|call_id| {
        div()
            .flex_none()
            .child(super::back_to_ask(call_id, agent, cx))
    });
    let keeping = bookmark_and_share(bench, &input.id, &input.title, cx);

    let hairline = |t: &Tokens| {
        div()
            .flex_none()
            .w(crate::theme::border())
            .h(px(14.))
            .mx(px(2.))
            .bg(t.border)
    };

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
        .child(review_controls)
        .when(zoom_controls.is_some(), |row| row.child(hairline(&t)))
        .children(zoom_controls)
        .children(export_control)
        .when(total > 0, |row| row.child(hairline(&t)))
        .children(stepper)
        .when(total > 0 && keeping.is_some(), |row| {
            row.child(hairline(&t))
        })
        .children(keeping.into_iter().flatten())
}

/// Borderless Aura Noir Pin CTA, light Direct-Edit toggle, and multi-pin batch send pill.
fn review_cluster(
    agent: &str,
    pinning: bool,
    editing: bool,
    draft_pins: usize,
    draft_edits: usize,
    narrow: bool,
    cx: &Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let pin_agent = agent.to_owned();
    let edit_agent = agent.to_owned();
    let pin_btn = div()
        .id(SharedString::from(format!("artifact-pin-cta-{agent}")))
        .flex_none()
        .h(px(24.))
        .px(if narrow { SPACE_1H } else { SPACE_2 })
        .rounded(radius_2())
        .flex()
        .items_center()
        .gap(px(5.))
        .cursor_pointer()
        .when(pinning, |btn| {
            btn.bg(t.accent.opacity(0.14)).text_color(t.accent)
        })
        .when(!pinning, |btn| {
            btn.text_color(t.text_secondary)
                .hover(move |btn| btn.bg(t.surface_hover).text_color(t.text_primary))
        })
        .tooltip(ui::tooltip(t!(
            "Pin review notes (⇧Click element to attach chip)"
        )))
        .child(ui::icon(Icon::Pin, 12.5).flex_none())
        .when(!narrow, |btn| {
            btn.child(
                div()
                    .text_size(ui_text(TEXT_2XS))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t!("Pin")),
            )
        })
        .clicks(cx.listener(move |bench, _, _, cx| bench.toggle_pin_mode(&pin_agent, cx)));

    let edit_btn = IconButton::new(
        SharedString::from(format!("artifact-direct-edit-{agent}")),
        Icon::Pencil,
        t!("Quick edit text or hide elements"),
    )
    .glyph(12.5)
    .width(24.)
    .height(24.)
    .pressed(editing)
    .when(editing, |btn| btn.tint(t.accent))
    .on_click(cx.listener(move |bench, _, _, cx| bench.toggle_edit_mode(&edit_agent, cx)));

    let batch_pill = (draft_pins > 0 || draft_edits > 0).then(|| {
        let label = match (draft_pins, draft_edits) {
            (1, 0) => t!("Send 1 pin").to_owned(),
            (p, 0) => t!("Send {p} pins", p = p),
            (0, 1) => t!("Send 1 edit").to_owned(),
            (0, e) => t!("Send {e} edits", e = e),
            (p, e) => t!("Send {p}p · {e}e", p = p, e = e),
        };
        let send_agent = agent.to_owned();
        let clear_agent = agent.to_owned();
        let dim_bg = Hsla {
            a: 0.16,
            ..t.accent
        };
        let hover_bg = Hsla {
            a: 0.26,
            ..t.accent
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(
                div()
                    .id(SharedString::from(format!("artifact-send-batch-{agent}")))
                    .h(px(22.))
                    .px(SPACE_2)
                    .rounded(px(11.))
                    .flex()
                    .items_center()
                    .bg(dim_bg)
                    .hover(move |btn| btn.bg(hover_bg))
                    .cursor_pointer()
                    .text_size(ui_text(TEXT_2XS))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.accent)
                    .tooltip(ui::tooltip(t!("Send all queued notes & edits in one turn")))
                    .child(label)
                    .clicks(cx.listener(move |bench, _, _, cx| {
                        bench.send_review_batch(&send_agent, cx);
                    })),
            )
            .child(
                IconButton::new(
                    SharedString::from(format!("artifact-clear-batch-{agent}")),
                    Icon::Close,
                    t!("Clear review draft"),
                )
                .glyph(11.)
                .width(20.)
                .height(22.)
                .on_click(cx.listener(move |bench, _, _, cx| {
                    bench.clear_review_batch(&clear_agent, cx);
                })),
            )
    });

    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.))
        .child(pin_btn)
        .child(edit_btn)
        .children(batch_pill)
        .into_any_element()
}

#[derive(IntoElement)]
struct ZoomMenuTrigger {
    frame: Stateful<Div>,
    label: SharedString,
    accented: bool,
    selected: bool,
}

impl Styled for ZoomMenuTrigger {
    fn style(&mut self) -> &mut StyleRefinement {
        self.frame.style()
    }
}

impl InteractiveElement for ZoomMenuTrigger {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.frame.interactivity()
    }
}

impl Selectable for ZoomMenuTrigger {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl RenderOnce for ZoomMenuTrigger {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        self.frame
            .h(px(24.))
            .px(SPACE_1H)
            .rounded(radius_2())
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(self.selected, |btn| btn.bg(t.surface_hover))
            .hover(move |btn| btn.bg(t.surface_hover))
            .tooltip(ui::tooltip(t!(
                "Zoom level (⌘+ / ⌘- / ⌘0 · Space+drag pan)"
            )))
            .child(
                ui::mono(self.label, TEXT_3XS_H, cx).text_color(if self.accented {
                    t.accent
                } else {
                    t.text_secondary
                }),
            )
    }
}

/// Compact Aura Noir zoom controls (`- 100% + Fit`, folding to `100%` menu when narrow).
fn zoom_cluster(
    owner: &str,
    tab_id: &str,
    zoom: f64,
    narrow: bool,
    cx: &Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let pct = format!("{}%", (zoom * 100.0).round() as i32);
    let bench_menu = cx.weak_entity();
    let (owner_menu, tab_menu) = (owner.to_owned(), tab_id.to_owned());

    let pct_face = ZoomMenuTrigger {
        frame: div().id(SharedString::from(format!("artifact-zoom-pct-{tab_id}"))),
        label: pct.into(),
        accented: (zoom - 1.0).abs() > 0.01,
        selected: false,
    };

    let pct_menu = ui::menu_button(
        SharedString::from(format!("artifact-zoom-menu-{tab_id}")),
        Anchor::TopRight,
        pct_face,
        move |mut popup, _, cx| {
            popup = popup.min_w(px(148.));
            for level in [0.5, 0.75, 1.0, 1.25, 1.5, 2.0] {
                let chosen = (zoom - level).abs() < 0.02;
                let (bench, owner, tab_id) =
                    (bench_menu.clone(), owner_menu.clone(), tab_menu.clone());
                popup = popup.item(
                    MenuRow::new(format!("{}%", (level * 100.0).round() as i32))
                        .chosen(chosen)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            let _ = bench.update(cx, |bench, cx| {
                                bench.set_desk_zoom(&owner, &tab_id, level, cx);
                            });
                        }),
                );
            }
            let (bench, owner, tab_id) = (bench_menu.clone(), owner_menu.clone(), tab_menu.clone());
            popup.separator().item(
                MenuRow::new(t!("Fit to pane"))
                    .icon(Icon::Maximize)
                    .item(cx)
                    .on_click(move |_, _, cx| {
                        let _ = bench.update(cx, |bench, cx| {
                            bench.fit_desk_zoom(&owner, &tab_id, cx);
                        });
                    }),
            )
        },
    );

    if narrow {
        return div().flex_none().child(pct_menu).into_any_element();
    }

    let (o_out, t_out) = (owner.to_owned(), tab_id.to_owned());
    let (o_in, t_in) = (owner.to_owned(), tab_id.to_owned());
    let (o_fit, t_fit) = (owner.to_owned(), tab_id.to_owned());

    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(1.))
        .child(
            IconButton::new(
                SharedString::from(format!("artifact-zoom-out-{tab_id}")),
                Icon::Minus,
                t!("Zoom out (⌘-)"),
            )
            .glyph(11.)
            .width(20.)
            .height(24.)
            .disabled(zoom <= 0.26)
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.step_desk_zoom(&o_out, &t_out, -0.15, cx);
            })),
        )
        .child(pct_menu)
        .child(
            IconButton::new(
                SharedString::from(format!("artifact-zoom-in-{tab_id}")),
                Icon::Plus,
                t!("Zoom in (⌘+)"),
            )
            .glyph(11.)
            .width(20.)
            .height(24.)
            .disabled(zoom >= 2.99)
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.step_desk_zoom(&o_in, &t_in, 0.15, cx);
            })),
        )
        .child(
            div()
                .id(SharedString::from(format!("artifact-zoom-fit-{tab_id}")))
                .h(px(24.))
                .px(SPACE_1H)
                .rounded(radius_2())
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(ui_text(TEXT_3XS_H))
                .text_color(t.text_tertiary)
                .hover(move |btn| btn.bg(t.surface_hover).text_color(t.text_primary))
                .tooltip(ui::tooltip(t!("Fit artboards to pane")))
                .child(t!("Fit"))
                .clicks(cx.listener(move |bench, _, _, cx| {
                    bench.fit_desk_zoom(&o_fit, &t_fit, cx);
                })),
        )
        .into_any_element()
}

/// Native WebKit PNG / PDF export dropdown (zero DMG bloat).
fn export_menu(owner: &str, tab_id: &str, title: &str, cx: &Context<Workbench>) -> AnyElement {
    let bench = cx.weak_entity();
    let (owner, tab_id, title) = (owner.to_owned(), tab_id.to_owned(), title.to_owned());
    let face = IconButton::new(
        "artifact-export-face",
        Icon::Download,
        t!("Export PNG / PDF"),
    )
    .glyph(13.);
    div()
        .flex_none()
        .child(ui::menu_button(
            "artifact-export",
            Anchor::TopRight,
            face,
            move |popup, _, cx| {
                let (b1, o1, t1, n1) =
                    (bench.clone(), owner.clone(), tab_id.clone(), title.clone());
                let (b2, o2, t2, n2) =
                    (bench.clone(), owner.clone(), tab_id.clone(), title.clone());
                let (b3, o3, t3, n3) =
                    (bench.clone(), owner.clone(), tab_id.clone(), title.clone());
                let (b4, o4, t4) = (bench.clone(), owner.clone(), tab_id.clone());
                popup
                    .min_w(px(210.))
                    .item(
                        MenuRow::new(t!("Export PNG (Full page)"))
                            .icon(Icon::Image)
                            .item(cx)
                            .on_click(move |_, _, cx| {
                                let _ = b1.update(cx, |bench, cx| {
                                    bench.export_desk_png(&o1, &t1, &n1, true, cx);
                                });
                            }),
                    )
                    .item(
                        MenuRow::new(t!("Export PNG (Visible view)"))
                            .icon(Icon::Camera)
                            .item(cx)
                            .on_click(move |_, _, cx| {
                                let _ = b2.update(cx, |bench, cx| {
                                    bench.export_desk_png(&o2, &t2, &n2, false, cx);
                                });
                            }),
                    )
                    .item(
                        MenuRow::new(t!("Export PDF"))
                            .icon(Icon::File)
                            .item(cx)
                            .on_click(move |_, _, cx| {
                                let _ = b3.update(cx, |bench, cx| {
                                    bench.export_desk_pdf(&o3, &t3, &n3, cx);
                                });
                            }),
                    )
                    .separator()
                    .item(
                        MenuRow::new(t!("Copy PNG to clipboard"))
                            .icon(Icon::Copy)
                            .item(cx)
                            .on_click(move |_, _, cx| {
                                let _ = b4.update(cx, |bench, cx| {
                                    bench.copy_desk_png(&o4, &t4, false, cx);
                                });
                            }),
                    )
            },
        ))
        .into_any_element()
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

fn title_cluster(switcher: impl IntoElement, versions: u64, narrow: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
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
        .child(div().min_w_0().flex_shrink(1.).ml(px(-4.)).child(switcher))
        .when(!narrow, |row| {
            row.child(ui::mono(format!("v{versions}"), TEXT_3XS_H, cx).flex_none())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Bounds, Pixels, Render, TestAppContext};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default, Clone, Debug)]
    struct Measured {
        cluster: Option<Bounds<Pixels>>,
        trigger: Option<Bounds<Pixels>>,
        version: Option<Bounds<Pixels>>,
        right: Option<Bounds<Pixels>>,
    }

    fn probe(slot: Rc<RefCell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
        canvas(
            move |bounds, _, _| {
                *slot.borrow_mut() = Some(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    struct BarHarness {
        bar_width: f32,
        right_width: f32,
        title: &'static str,
        narrow: bool,
        measured: Rc<RefCell<Measured>>,
    }

    impl Render for BarHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let m = self.measured.clone();
            let cluster_slot = Rc::new(RefCell::new(None));
            let trigger_slot = Rc::new(RefCell::new(None));
            let version_slot = Rc::new(RefCell::new(None));
            let right_slot = Rc::new(RefCell::new(None));

            let (cs, ts, vs, rs) = (
                cluster_slot.clone(),
                trigger_slot.clone(),
                version_slot.clone(),
                right_slot.clone(),
            );

            let trigger = TitleMenuTrigger {
                frame: div().id("test-artifact-title").relative().child(probe(ts)),
                title: self.title.into(),
                selected: false,
            }
            .dropdown_menu_with_anchor(Anchor::TopLeft, ui::menu(|popup, _, _| popup));

            let cluster = title_cluster(trigger, 2, self.narrow, cx)
                .relative()
                .child(probe(cs));
            let version_probe = div().w(px(1.)).h(px(1.)).relative().child(probe(vs));

            let right = div()
                .flex_none()
                .w(px(self.right_width))
                .h(px(24.))
                .relative()
                .child(probe(rs));

            let record = canvas(
                move |_, _, _| {
                    let mut out = m.borrow_mut();
                    out.cluster = *cluster_slot.borrow();
                    out.trigger = *trigger_slot.borrow();
                    out.version = *version_slot.borrow();
                    out.right = *right_slot.borrow();
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0();

            div()
                .w(px(self.bar_width))
                .h(px(38.))
                .flex()
                .items_center()
                .gap(crate::theme::SPACE_0)
                .px(SPACE_1H)
                .py(SPACE_1)
                .relative()
                .child(cluster.child(version_probe))
                .child(right)
                .child(record)
        }
    }

    #[gpui::test]
    fn long_artifact_title_does_not_overlap_right_controls(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
        });
        for (bar_width, right_width, narrow) in [
            (720., 540., false),
            (480., 340., true),
            (1100., 540., false),
        ] {
            let measured = Rc::new(RefCell::new(Measured::default()));
            let (_, view_cx) = cx.add_window_view(|_, _| BarHarness {
                bar_width,
                right_width,
                title: "Mobile UX Simplification Review",
                narrow,
                measured: measured.clone(),
            });
            let _ = view_cx.refresh();
            cx.run_until_parked();
            let m = measured.borrow().clone();
            let cluster = m.cluster.expect("cluster bounds");
            let trigger = m.trigger.expect("trigger bounds");
            let version = m.version.expect("version probe bounds");
            let right = m.right.expect("right bounds");
            assert!(
                trigger.size.width > px(0.),
                "trigger collapsed at {bar_width}: trigger={trigger:?}"
            );
            assert!(
                trigger.right() <= cluster.right(),
                "trigger overflowed cluster at {bar_width}: trigger={trigger:?} cluster={cluster:?} right={right:?}"
            );
            assert!(
                version.right() <= cluster.right(),
                "version badge overflowed cluster at {bar_width}: version={version:?} cluster={cluster:?} right={right:?}"
            );
            assert!(
                cluster.right() <= right.left(),
                "cluster overlapped right at {bar_width}: cluster={cluster:?} right={right:?}"
            );
        }

        let measured = Rc::new(RefCell::new(Measured::default()));
        let (_, view_cx) = cx.add_window_view(|_, _| BarHarness {
            bar_width: 1100.,
            right_width: 540.,
            title: "Plan",
            narrow: false,
            measured: measured.clone(),
        });
        let _ = view_cx.refresh();
        cx.run_until_parked();
        let m = measured.borrow().clone();
        let cluster = m.cluster.expect("cluster bounds");
        let trigger = m.trigger.expect("trigger bounds");
        let version = m.version.expect("version probe bounds");
        assert!(
            version.left() - trigger.right() < px(60.),
            "short title should keep version badge snug beside it: trigger={trigger:?} version={version:?} cluster={cluster:?}"
        );
    }
}
