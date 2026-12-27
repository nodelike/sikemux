//! Artifact header bar: clickable title opening the session-scoped artifact switcher,
//! version switcher, Send pins, Share and Snip, with everything else behind `⋯`.

use gpui_kit::base::Selectable;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, Anchor, AnyElement, App, Context, Div, ElementId, FontWeight, Hsla,
    InteractiveElement, Interactivity, IntoElement, ParentElement, RenderOnce, SharedString,
    Stateful, StatefulInteractiveElement, StyleRefinement, Styled, WeakEntity, Window,
};

use super::{versions, width};
use crate::icons::Icon;
use crate::theme::{
    radius_2, ui_text, Tokens, SPACE_1, SPACE_1H, SPACE_2, TEXT_2XS, TEXT_3XS, TEXT_SM, TEXT_XS,
};
use crate::ui::{self, Clicks, IconButton, MenuRow};
use crate::workbench::Workbench;

/// Desk width below which secondary bar metadata folds away
/// so the bar stays legible beside a chat pane (~520px).
const NARROW_BAR: f32 = 640.;

pub(super) struct ArtifactBarInput {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) owner: String,
    pub(super) tab_id: Option<String>,
    pub(super) asked_call_id: Option<String>,
    pub(super) snip: Option<IconButton>,
    pub(super) external: Option<String>,
}

pub(super) fn populate(
    bar: Div,
    bench: &Workbench,
    agent: &str,
    input: ArtifactBarInput,
    cx: &mut Context<Workbench>,
) -> Div {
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
                    bench.refresh_pages_if_missing(&folder, &page_id, &agent_id, cx)
                });
            });
        }
    }

    let desks = bench.desks.read(cx);
    let narrow = desks.bar_narrow(agent);
    let starred = bench.pages.page(&input.id).is_some_and(|page| page.pinned)
        || (input.tab_id.as_deref())
            .and_then(|tab| desks.live_tab(agent, tab))
            .is_some_and(|tab| tab.pinned);
    let draft_pins = desks.draft_pin_count(agent);

    let standing = (bench.pages.standing(&input.id)).filter(|standing| standing.versions > 1);
    if let Some(standing) = &standing {
        if !bench.pages.has_versions_of(&standing.latest_id) {
            let (this, agent_id, page_id) = (cx.weak_entity(), agent.to_owned(), input.id.clone());
            cx.defer(move |cx| {
                let _ = this.update(cx, |bench, cx| {
                    bench.want_page_versions(&agent_id, &page_id, cx);
                });
            });
        }
    }
    let version = standing.map(|standing| match &input.tab_id {
        Some(tab) => {
            let shown = versions::Shown {
                agent: agent.to_owned(),
                id: input.id.clone(),
                tab: tab.clone(),
            };
            versions::switcher(shown, &standing, narrow, cx)
        }
        None => versions::still(&standing),
    });

    let title_cluster = title_cluster(
        title_switcher(agent, &input.id, &input.title, input.tab_id.clone(), cx),
        version,
        cx,
    );

    let send_pins = (draft_pins > 0).then(|| send_pins_button(agent, draft_pins, cx));
    let more = more_menu(bench, agent, &input, starred, draft_pins, cx);

    let back_to_ask = input
        .asked_call_id
        .map(|call_id| back_to_ask_button(call_id, agent, cx));
    let share = share_button(bench, &input.id, &input.title, narrow, cx);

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
        .children(back_to_ask)
        .child(title_cluster)
        .children(send_pins)
        .children(share)
        .children(input.snip)
        .child(more)
}

fn send_pins_button(agent: &str, pins: usize, cx: &Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let label = match pins {
        1 => t!("Send 1 pin").to_owned(),
        p => t!("Send {p} pins", p = p),
    };
    let agent = agent.to_owned();
    let ground = |a: f32| Hsla { a, ..t.accent };
    let hover = ground(0.26);
    div()
        .id(SharedString::from(format!("artifact-send-batch-{agent}")))
        .flex_none()
        .h(px(22.))
        .px(SPACE_2)
        .rounded(px(11.))
        .flex()
        .items_center()
        .bg(ground(0.16))
        .hover(move |btn| btn.bg(hover))
        .cursor_pointer()
        .text_size(ui_text(TEXT_2XS))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.accent)
        .tooltip(ui::tooltip(t!("Send all queued review notes in one turn")))
        .child(label)
        .clicks(cx.listener(move |bench, _, _, cx| bench.send_review_batch(&agent, cx)))
        .into_any_element()
}

/// Everything about the artifact that isn't one of the bar's own buttons.
fn more_menu(
    bench: &Workbench,
    agent: &str,
    input: &ArtifactBarInput,
    starred: bool,
    pins: usize,
    cx: &Context<Workbench>,
) -> AnyElement {
    let this = cx.weak_entity();
    let (agent, page_id, title) = (agent.to_owned(), input.id.clone(), input.title.clone());
    let external = input.external.clone();
    let tab = input.tab_id.clone().map(|tab| {
        let width = width::choice(bench, &input.owner, &tab, cx);
        (input.owner.clone(), tab, width)
    });
    let face = IconButton::new("artifact-more-face", Icon::More, t!("More")).glyph(13.);
    div()
        .flex_none()
        .child(ui::menu_button(
            "artifact-more",
            Anchor::TopRight,
            face,
            move |mut popup, window, cx| {
                let warn = Tokens::get(cx).warn;
                let (bench, id) = (this.clone(), page_id.clone());
                let star = MenuRow::new(if starred { t!("Unstar") } else { t!("Star") })
                    .icon(Icon::Star)
                    .when(starred, |row| {
                        row.mark(move || ui::icon(Icon::StarFill, 14.).text_color(warn))
                    });
                popup = popup.item(star.item(cx).on_click(move |_, _, cx| {
                    let _ = bench.update(cx, |bench, cx| bench.pin_page(&id, !starred, cx));
                }));
                if let Some((owner, tab, width)) = &tab {
                    let export = export_rows(this.clone(), owner, tab, &title);
                    popup = popup.submenu_with_icon(
                        Some(Icon::Download.into()),
                        t!("Export"),
                        window,
                        cx,
                        ui::menu(move |menu, _, cx| export(menu, cx)),
                    );
                    let rows = width.rows.clone();
                    popup = popup.submenu_with_icon(
                        Some(width.icon.into()),
                        width.label.clone(),
                        window,
                        cx,
                        ui::menu(move |menu, _, cx| rows(menu, cx)),
                    );
                }
                if let Some(address) = external.clone() {
                    popup = popup.item(
                        MenuRow::new(t!("Open in default browser"))
                            .icon(Icon::ExternalLink)
                            .item(cx)
                            .on_click(move |_, _, cx| cx.open_url(&address)),
                    );
                }
                if pins > 0 {
                    let (bench, agent) = (this.clone(), agent.clone());
                    popup = popup.separator().item(
                        MenuRow::new(t!("Clear review draft"))
                            .icon(Icon::Close)
                            .item(cx)
                            .on_click(move |_, _, cx| {
                                let _ = bench
                                    .update(cx, |bench, cx| bench.clear_review_batch(&agent, cx));
                            }),
                    );
                }
                popup
            },
        ))
        .into_any_element()
}

/// The ways to save the artifact as a picture or a PDF.
fn export_rows(
    bench: WeakEntity<Workbench>,
    owner: &str,
    tab_id: &str,
    title: &str,
) -> impl Fn(PopupMenu, &App) -> PopupMenu + 'static {
    let (owner, tab_id, title) = (owner.to_owned(), tab_id.to_owned(), title.to_owned());
    type Export = fn(&mut Workbench, &str, &str, &str, &mut Context<Workbench>);
    move |popup, cx| {
        let row = |label: &'static str, icon: Icon, export: Export| {
            let (bench, owner, tab, title) =
                (bench.clone(), owner.clone(), tab_id.clone(), title.clone());
            MenuRow::new(label)
                .icon(icon)
                .item(cx)
                .on_click(move |_, _, cx| {
                    let _ = bench.update(cx, |bench, cx| export(bench, &owner, &tab, &title, cx));
                })
        };
        popup
            .min_w(px(210.))
            .item(row(
                t!("Export PNG (Full page)"),
                Icon::Image,
                |bench, owner, tab, title, cx| bench.export_desk_png(owner, tab, title, true, cx),
            ))
            .item(row(
                t!("Export PNG (Visible view)"),
                Icon::Camera,
                |bench, owner, tab, title, cx| bench.export_desk_png(owner, tab, title, false, cx),
            ))
            .item(row(
                t!("Export PDF"),
                Icon::File,
                |bench, owner, tab, title, cx| bench.export_desk_pdf(owner, tab, title, cx),
            ))
            .separator()
            .item(row(
                t!("Copy PNG to clipboard"),
                Icon::Copy,
                |bench, owner, tab, _, cx| bench.copy_desk_png(owner, tab, false, cx),
            ))
    }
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
    let (has_unpinned, other_tabs) = read.desk_artifact_tab_counts(agent, active_tab_id, cx);
    let count = items.len();

    popup = popup
        .min_w(px(260.))
        .max_w(px(340.))
        .max_h(px(360.))
        .scrollable(true);

    popup = popup.item(menu_heading(t!("This chat · {count}", count = count)));

    if items.is_empty() {
        popup = popup.item(PopupMenuItem::label(t!("No artifacts in this chat yet")));
    } else {
        for (index, item) in items.into_iter().enumerate() {
            let chosen = item.id == current_id || item.is_active;
            let is_pinned = item.is_pinned;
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
                    div()
                        .id(row_id.clone())
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h(px(crate::theme::dense(28.)))
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .when(chosen, |row| row.child(chosen_ground(cx)))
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
                                .when(is_pinned, |marks| {
                                    marks.child(ui::icon(Icon::StarFill, 11.).text_color(t.warn))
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

/// A menu group's spaced capitals, ruled off to the menu's edge.
pub(super) fn menu_heading(label: impl Into<SharedString>) -> PopupMenuItem {
    let label: SharedString = label.into();
    PopupMenuItem::element(move |_, cx| {
        let t = Tokens::get(cx);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(ui::caps(&label, cx))
            .child(div().flex_1().h(crate::theme::border()).bg(t.border))
    })
    .disabled(true)
}

/// The ground under the menu row of what is on screen, out to the menu's own padding.
pub(super) fn chosen_ground(cx: &App) -> Div {
    let side = px(8.);
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(-side)
        .right(-side)
        .rounded(radius_2())
        .bg(Tokens::get(cx).surface_chosen)
}

fn back_to_ask_button(id: String, agent: &str, cx: &Context<Workbench>) -> IconButton {
    let agent_id = agent.to_owned();
    IconButton::new(
        SharedString::from(format!("page-ask-{agent}")),
        Icon::ArrowLeft,
        t!("Back to Ask"),
    )
    .glyph(13.)
    .on_click(cx.listener(move |bench, _, _, cx| bench.open_in_asks(&id, &agent_id, cx)))
}

fn share_button(
    bench: &Workbench,
    id: &str,
    title: &str,
    narrow: bool,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let listed = bench.pages.page(id)?;
    let t = Tokens::get(cx).clone();
    let (label, ink) = match listed.shared.is_some() {
        true => (t!("Shared"), t.accent),
        false => (t!("Share"), t.text_secondary),
    };
    let (share_id, share_title) = (id.to_owned(), title.to_owned());
    let project = Some(listed.project.clone()).filter(|p| !p.is_empty());
    Some(
        div()
            .id("page-share")
            .flex_none()
            .h(px(24.))
            .px(if narrow { SPACE_1H } else { SPACE_2 })
            .rounded(radius_2())
            .flex()
            .items_center()
            .gap(px(5.))
            .cursor_pointer()
            .text_color(ink)
            .hover(move |btn| btn.bg(t.surface_hover))
            .tooltip(ui::tooltip(label))
            .child(ui::icon(Icon::Share, 13.).flex_none())
            .when(!narrow, |btn| {
                btn.child(ui::text(label, TEXT_XS, FontWeight::MEDIUM))
            })
            .clicks(cx.listener(move |bench, _, window, cx| {
                bench.open_send_to_teammate(
                    crate::send_to::SendSubject::Artifact {
                        page_id: share_id.clone(),
                        title: share_title.clone(),
                        project: project.clone(),
                    },
                    window,
                    cx,
                );
            }))
            .into_any_element(),
    )
}

fn title_cluster(switcher: impl IntoElement, version: Option<AnyElement>, cx: &App) -> Div {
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
        .children(version)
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

            let standing = crate::pages::Standing {
                version: 2,
                versions: 2,
                latest_id: String::new(),
                older: false,
                shown_at: 0,
            };
            let version = versions::still(&standing);
            let cluster = title_cluster(trigger, Some(version), cx)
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
        for (bar_width, right_width) in [(720., 540.), (480., 340.), (1100., 540.)] {
            let measured = Rc::new(RefCell::new(Measured::default()));
            let (_, view_cx) = cx.add_window_view(|_, _| BarHarness {
                bar_width,
                right_width,
                title: "Mobile UX Simplification Review",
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
