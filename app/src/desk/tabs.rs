//! Desk frame chrome, tab strip, tab pills, and tab context menus.

use std::path::{Path, PathBuf};

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::WindowExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, ClipboardItem, Context, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
    Window,
};

use super::render::{kinds, DESK_PILL, GAP, PILL_MIN, PILL_W, SWITCH_H, SWITCH_W};
use super::{DeskItem, DeskKind, TabScroll};
use crate::icons::Icon;
use crate::theme::{radius_2, radius_3, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_4, TEXT_XS};
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

/// A desk's own frame, as the Mac draws it: a solid ground with no grain. On root agents, the
/// kind switch sits in its top-left corner and the edge steps round it a pane's gap clear; on
/// child agents, it draws a plain rounded frame with no corner switch.
pub(super) fn frame(
    bench: &Workbench,
    agent: &str,
    kind: DeskKind,
    content: impl IntoElement,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (edge, ground) = (t.border, t.surface);
    if bench.is_child_agent(agent) {
        return ui::pane_frame(cx).child(content).into_any_element();
    }
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .rounded(radius_3())
        .child(
            gpui_kit::canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    if let Ok(path) = stepped_edge(bounds, gpui_kit::PathBuilder::fill()).build() {
                        window.paint_path(path, ground);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(content)
        .child(
            gpui_kit::canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let stroke = gpui_kit::PathBuilder::stroke(px(1.));
                    if let Ok(path) = stepped_edge(bounds, stroke).build() {
                        window.paint_path(path, edge);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(px(SWITCH_W))
                .h(px(SWITCH_H))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius_3())
                .border(crate::theme::border())
                .border_color(t.border)
                .bg(ground)
                .child(kinds(bench, agent, kind, cx)),
        )
        .into_any_element()
}

/// The desk's edge: a rounded box whose top-left corner steps in round the kind switch, as the
/// Mac's cutCornerOutline draws it, on the half pixel so the line is sharp.
fn stepped_edge(
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    mut path: gpui_kit::PathBuilder,
) -> gpui_kit::PathBuilder {
    let (radius, inner) = (f32::from(radius_3()), f32::from(radius_3()) + GAP);
    let at = |x: f32, y: f32| gpui_kit::point(bounds.origin.x + px(x), bounds.origin.y + px(y));
    let (left, top) = (0.5, 0.5);
    let (right, bottom) = (
        f32::from(bounds.size.width) - 0.5,
        f32::from(bounds.size.height) - 0.5,
    );
    let (step_x, step_y) = (SWITCH_W + GAP + 0.5, SWITCH_H + GAP + 0.5);
    let arc = |path: &mut gpui_kit::PathBuilder, r: f32, sweep: bool, x: f32, y: f32| {
        path.arc_to(
            gpui_kit::point(px(r), px(r)),
            px(0.),
            false,
            sweep,
            at(x, y),
        );
    };
    path.move_to(at(left, step_y + radius));
    arc(&mut path, radius, true, left + radius, step_y);
    path.line_to(at(step_x - inner, step_y));
    arc(&mut path, inner, false, step_x, step_y - inner);
    path.line_to(at(step_x, top + radius));
    arc(&mut path, radius, true, step_x + radius, top);
    path.line_to(at(right - radius, top));
    arc(&mut path, radius, true, right, top + radius);
    path.line_to(at(right, bottom - radius));
    arc(&mut path, radius, true, right - radius, bottom);
    path.line_to(at(left + radius, bottom));
    arc(&mut path, radius, true, left, bottom - radius);
    path.close();
    path
}

/// The row a desk's tabs sit in, scrolling sideways on the desk's own handle.
pub(super) fn tab_row(bench: &Workbench, row: &str, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    let scroll = tab_scroll(bench, row, cx);
    div()
        .id(SharedString::from(format!("desk-tabs-{row}")))
        .flex_initial()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .overflow_x_scroll()
        .track_scroll(&scroll.handle)
}

fn tab_scroll(bench: &Workbench, row: &str, cx: &App) -> TabScroll {
    (bench.desks.read(cx).tab_scrolls.borrow_mut())
        .entry(row.to_owned())
        .or_default()
        .clone()
}

/// A desk's strip of tabs from `tab_row`, scrolled to show the tab at `front` when that tab or
/// the strip's width changes.
pub(super) fn tab_strip(
    bench: &Workbench,
    row: &str,
    tabs: gpui_kit::Stateful<gpui_kit::Div>,
    front: Option<usize>,
    cx: &App,
) -> gpui_kit::Div {
    let TabScroll { handle, shown } = tab_scroll(bench, row, cx);
    // Laid out before the tabs, so they scroll in the frame the strip's width changes.
    let keep_front_in_view = gpui_kit::canvas(
        move |bounds, _, _| {
            let now = (front, bounds.size.width);
            if shown.replace(now) != now {
                if let Some(front) = front {
                    handle.scroll_to_item(front);
                }
            }
        },
        |_, _, _, _| {},
    );
    div()
        .relative()
        .flex_initial()
        .min_w_0()
        .h_full()
        .flex()
        .pl(SPACE_1H)
        .child(keep_front_in_view.absolute().inset_0())
        .child(tabs)
        .child(crate::track::sideways_scroller())
        .children(ui::spot(|| format!("desk-tabs-{row}")).map(|spot| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(6.))
                .right_0()
                .child(spot)
        }))
}

/// A tab of a desk's strip, as the Mac draws one: its mark and name on a faint fill, lifted
/// while shown, ringed in the agent's colour while it works there, its × showing on hover.
#[allow(clippy::too_many_arguments)]
pub(super) fn pill(
    id: SharedString,
    mark: AnyElement,
    label: String,
    shown: bool,
    at_work: Option<(Hsla, AnyElement)>,
    close_spot: Option<AnyElement>,
    close: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    pill_with_options(
        id, mark, label, shown, false, at_work, None, close_spot, close, cx,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pill_with_options(
    id: SharedString,
    mark: AnyElement,
    label: String,
    shown: bool,
    italic: bool,
    at_work: Option<(Hsla, AnyElement)>,
    extra_action: Option<AnyElement>,
    close_spot: Option<AnyElement>,
    close: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let close_id = SharedString::from(format!("{id}-close"));
    let hover_room = if extra_action.is_some() {
        Some(px(38.))
    } else {
        Some(SPACE_4)
    };
    pill_face(id, mark, label, shown, italic, at_work, hover_room, cx).child(
        ui::hover_actions(DESK_PILL)
            .right(px(2.))
            .top_0()
            .bottom_0()
            .children(extra_action)
            .child(
                div()
                    .relative()
                    .child(ui::close_button(close_id, t!("Close tab"), close, cx))
                    .children(close_spot),
            ),
    )
}

pub(super) fn tab_pin_button(
    id: SharedString,
    glyph: Icon,
    label: &'static str,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    gpui_kit::base::Button::new(id)
        .group("tab-pin")
        .tooltip(ui::tooltip(label))
        .accessibility_label(label)
        .size(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius_2())
        .text_color(t.text_secondary)
        .hover(move |style| style.text_color(t.text_primary).bg(t.surface_hover))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx)
        })
        .child(
            ui::icon(glyph, 11.)
                .text_color(t.text_secondary)
                .group_hover("tab-pin", move |style| style.text_color(t.text_primary)),
        )
}

#[allow(clippy::too_many_arguments)]
fn pill_face(
    id: SharedString,
    mark: AnyElement,
    label: String,
    shown: bool,
    italic: bool,
    at_work: Option<(Hsla, AnyElement)>,
    hover_room: Option<gpui_kit::Pixels>,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let t = Tokens::get(cx).clone();
    // The name gives hover actions their room, unless the mark that gives way to them already holds it.
    // Padding the tab instead would change how much of it shrinks, and so its width.
    let room = hover_room.filter(|_| at_work.is_none());
    let rest = t.text_primary.opacity(0.05);
    let tinted = at_work.as_ref().map(|(tint, _)| *tint);
    let name_id = SharedString::from(format!("{id}-name"));
    div()
        .id(id)
        .group(DESK_PILL)
        .flex_initial()
        .w(px(PILL_W))
        .min_w(px(PILL_MIN))
        .relative()
        .h(px(24.))
        .pl(SPACE_2)
        .pr(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .rounded(radius_2())
        .bg(match (shown, tinted) {
            (true, _) => t.surface_chosen,
            (false, Some(tint)) => tint.opacity(0.14),
            (false, None) => rest,
        })
        .when_some(tinted, |pill, tint| {
            pill.border(crate::theme::border())
                .border_color(tint.opacity(0.7))
        })
        .when(!shown, |pill| {
            pill.hover(move |pill| pill.bg(t.surface_hover))
        })
        .text_color(if shown || tinted.is_some() {
            t.text_primary
        } else {
            t.text_secondary
        })
        .child(mark)
        .child(
            // Only an element with an id sees its group's hover while laid out, so the room takes.
            ui::text(label, TEXT_XS, FontWeight::NORMAL)
                .id(name_id)
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .when(italic, |name| name.italic())
                .when_some(room, |name, room| {
                    name.group_hover(DESK_PILL, move |name| name.pr(room))
                }),
        )
        .children(at_work.map(|(_, mark)| ui::gives_way(DESK_PILL, mark)))
}

pub(super) struct ArtifactTabMenu {
    pub(super) page_id: Option<String>,
    pub(super) title: String,
    pub(super) pinned: bool,
    pub(super) local_file: Option<PathBuf>,
}

/// A tab of a desk's strip, as its menu needs it.
pub(super) enum DeskTab {
    Page {
        id: String,
        url: String,
        artifact: Option<ArtifactTabMenu>,
    },
    Projected {
        owner: String,
        id: String,
        url: String,
    },
    Item(DeskItem),
    Simulator,
}

/// What right-clicking a desk's tab offers, as the Mac's desk tab menu does: a file's paths
/// and Reveal in Finder, an artifact's pin/keep/bulk-close/link controls, a page's link, then Close.
pub(super) fn tab_menu(
    bench: WeakEntity<Workbench>,
    agent: &str,
    tab: DeskTab,
    root: Option<PathBuf>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let agent = agent.to_owned();
    move |popup, _, cx| {
        let copy = |text: String, said: &'static str| {
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                window.push_notification(toast::success(said), cx);
            }
        };
        let close = {
            let (bench, agent) = (bench.clone(), agent.clone());
            let tab = match &tab {
                DeskTab::Page { id, .. } => Some(Err((agent.clone(), id.clone()))),
                DeskTab::Projected { owner, id, .. } => Some(Err((owner.clone(), id.clone()))),
                DeskTab::Item(item) => Some(Ok(item.clone())),
                DeskTab::Simulator => None,
            };
            PopupMenuItem::new(t!("Close"))
                .icon(Icon::Close)
                .on_click(move |_, _, cx| {
                    let _ = bench.update(cx, |bench, cx| {
                        match &tab {
                            Some(Err((owner, page))) => bench
                                .with_engine(cx, |engine| engine.close_tab_by_person(owner, page)),
                            Some(Ok(item)) => bench.close_desk_item(&agent, item.clone(), cx),
                            None => bench.close_simulator(&agent, cx),
                        }
                        bench.parts.redraw_stage(cx);
                    });
                })
        };
        match &tab {
            DeskTab::Item(DeskItem::File(path)) => {
                let relative = root
                    .as_deref()
                    .and_then(|root| path.strip_prefix(root).ok())
                    .filter(|inside| !inside.as_os_str().is_empty())
                    .or_else(|| path.file_name().map(Path::new))
                    .map_or_else(String::new, |shown| shown.to_string_lossy().into_owned());
                let revealed = path.clone();
                popup
                    .item(
                        PopupMenuItem::new(t!("Copy Path"))
                            .icon(Icon::Copy)
                            .on_click(copy(path.to_string_lossy().into_owned(), t!("Copied path"))),
                    )
                    .item(
                        PopupMenuItem::new(t!("Copy Relative Path"))
                            .icon(Icon::Copy)
                            .on_click(copy(relative, t!("Copied relative path"))),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(crate::i18n::tr(ui::REVEAL))
                            .icon(Icon::Folder)
                            .on_click(move |_, _, cx| cx.reveal_path(&revealed)),
                    )
                    .separator()
                    .item(close)
            }
            DeskTab::Page {
                id,
                url,
                artifact: Some(artifact),
            } => {
                let (has_unpinned, other_tabs, share_url) = bench
                    .upgrade()
                    .map(|workbench| {
                        let read = workbench.read(cx);
                        let (has_unpinned, other_tabs) =
                            read.desk_artifact_tab_counts(&agent, Some(id), cx);
                        let listed = artifact
                            .page_id
                            .as_deref()
                            .and_then(|page_id| read.pages.page(page_id));
                        let share_url = listed
                            .and_then(|p| p.shared.as_ref())
                            .map(|share| share.url.clone());
                        (has_unpinned, other_tabs, share_url)
                    })
                    .unwrap_or((false, 0, None));

                let copy_target = share_url
                    .or_else(|| {
                        artifact
                            .local_file
                            .as_deref()
                            .and_then(|path| url::Url::from_file_path(path).ok())
                            .map(String::from)
                    })
                    .unwrap_or_else(|| url.clone());

                let (bench_pin, agent_pin, tab_pin, title_pin) = (
                    bench.clone(),
                    agent.clone(),
                    id.clone(),
                    artifact.title.clone(),
                );
                let next_pinned = !artifact.pinned;
                let pin_item = if artifact.pinned {
                    ui::MenuRow::new(t!("Unpin tab"))
                        .icon(Icon::PinOff)
                        .item(cx)
                } else {
                    ui::MenuRow::new(t!("Pin tab"))
                        .icon(Icon::Pin)
                        .hint(t!("dbl-click"))
                        .item(cx)
                }
                .on_click(move |_, _, cx| {
                    let _ = bench_pin.update(cx, |bench, cx| {
                        bench.set_tab_pinned(&agent_pin, &tab_pin, &title_pin, next_pinned, cx);
                    });
                });

                let (bench_others, agent_others, tab_others) =
                    (bench.clone(), agent.clone(), id.clone());
                let (bench_unpinned, agent_unpinned) = (bench.clone(), agent.clone());

                popup
                    .min_w(px(220.))
                    .item(pin_item)
                    .separator()
                    .item(
                        PopupMenuItem::new(t!("Close other tabs"))
                            .disabled(other_tabs == 0)
                            .on_click(move |_, _, cx| {
                                let _ = bench_others.update(cx, |bench, cx| {
                                    bench.close_other_desk_tabs(&agent_others, &tab_others, cx);
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t!("Close unpinned artifacts"))
                            .disabled(!has_unpinned)
                            .on_click(move |_, _, cx| {
                                let _ = bench_unpinned.update(cx, |bench, cx| {
                                    bench.close_unpinned_desk_artifacts(&agent_unpinned, cx);
                                });
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(t!("Copy link"))
                            .icon(Icon::Link)
                            .disabled(
                                copy_target.is_empty() || copy_target == sikemux_browser::BLANK_URL,
                            )
                            .on_click(copy(copy_target, t!("Copied link"))),
                    )
                    .item(close)
            }
            DeskTab::Page {
                id,
                url,
                artifact: None,
            } => {
                let (other_tabs, person_locked, own_handle, peers) = bench
                    .upgrade()
                    .map(|workbench| {
                        let wb = workbench.read(cx);
                        let others = wb.desk_artifact_tab_counts(&agent, Some(id), cx).1;
                        let locked = wb
                            .desks
                            .read(cx)
                            .strips
                            .get(&agent)
                            .and_then(|strip| strip.tabs.iter().find(|t| t.id == *id))
                            .is_some_and(|t| t.person_locked);
                        let handle = wb.agent_handle(&agent);
                        let peers: Vec<(String, String)> = wb
                            .agent_by_id(&agent)
                            .map(|row| {
                                wb.agents_of(&row.project)
                                    .into_iter()
                                    .filter(|peer| peer.id != agent)
                                    .take(5)
                                    .map(|peer| {
                                        let label = wb
                                            .agent_handle(&peer.id)
                                            .map(|who| format!("@{who}"))
                                            .unwrap_or(peer.title);
                                        (peer.id, label)
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        (others, locked, handle, peers)
                    })
                    .unwrap_or_default();
                let (bench_others, agent_others, tab_others) =
                    (bench.clone(), agent.clone(), id.clone());
                let mut menu = popup;
                if person_locked {
                    let hand_label = match own_handle {
                        Some(who) => t!("Hand to @{who}", who = who),
                        None => t!("Hand to agent").to_owned(),
                    };
                    let (bench_hand, agent_hand, tab_hand) =
                        (bench.clone(), agent.clone(), id.clone());
                    menu = menu.item(PopupMenuItem::new(hand_label).icon(Icon::HandOff).on_click(
                        move |_, _, cx| {
                            let _ = bench_hand.update(cx, |bench, cx| {
                                bench.hand_tab_to_agent(&agent_hand, &tab_hand, cx);
                            });
                        },
                    ));
                }
                for (peer_id, peer_label) in &peers {
                    let label = t!("Hand off to {who}", who = peer_label.as_str());
                    let (bench_xfer, from_agent, tab_xfer, to_agent) =
                        (bench.clone(), agent.clone(), id.clone(), peer_id.clone());
                    menu = menu.item(PopupMenuItem::new(label).icon(Icon::HandOff).on_click(
                        move |_, _, cx| {
                            let _ = bench_xfer.update(cx, |bench, cx| {
                                bench.transfer_tab_to_agent(&from_agent, &tab_xfer, &to_agent, cx);
                            });
                        },
                    ));
                }
                if person_locked || !peers.is_empty() {
                    menu = menu.separator();
                }
                menu.item(
                    PopupMenuItem::new(t!("Copy Link"))
                        .icon(Icon::Link)
                        .disabled(url.is_empty() || url == sikemux_browser::BLANK_URL)
                        .on_click(copy(url.clone(), t!("Copied link"))),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t!("Close other tabs"))
                        .disabled(other_tabs == 0)
                        .on_click(move |_, _, cx| {
                            let _ = bench_others.update(cx, |bench, cx| {
                                bench.close_other_desk_tabs(&agent_others, &tab_others, cx);
                            });
                        }),
                )
                .item(close)
            }
            DeskTab::Projected { owner, id, url } => {
                let return_label = match bench
                    .upgrade()
                    .and_then(|workbench| workbench.read(cx).agent_handle(owner))
                {
                    Some(who) => t!("Return to @{who}", who = who),
                    None => t!("Return to the agent").to_owned(),
                };
                let (bench_ret, owner_ret, tab_ret) = (bench.clone(), owner.clone(), id.clone());
                popup
                    .item(
                        PopupMenuItem::new(return_label)
                            .icon(Icon::HandOff)
                            .on_click(move |_, _, cx| {
                                let _ = bench_ret.update(cx, |bench, cx| {
                                    bench.return_takeover_unfinished(&owner_ret, &tab_ret, cx);
                                });
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(t!("Copy Link"))
                            .icon(Icon::Link)
                            .disabled(url.is_empty() || url == sikemux_browser::BLANK_URL)
                            .on_click(copy(url.clone(), t!("Copied link"))),
                    )
                    .separator()
                    .item(close)
            }
            DeskTab::Item(
                DeskItem::Terminal { .. } | DeskItem::Mod(_) | DeskItem::TeamThread(_),
            )
            | DeskTab::Simulator => popup.item(close),
        }
    }
}
