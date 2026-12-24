use crate::battery::battery_chip;
use crate::core::Target;
use crate::tabs;
use crate::workbench::actions;
use sikemux_calls::call;
use sikemux_calls::layout::TabParams;
use sikemux_calls::layout::TabsParams;
use sikemux_view::layout::At;
use sikemux_view::layout::Layout;
use sikemux_view::layout::OpenTab;
use sikemux_view::layout::ProjectLayout;
use sikemux_view::prefs::TabRailPage;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::WindowExt;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, point, px, AnyElement, App, ClickEvent, ClipboardItem, Context, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, Pixels, Point, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, WindowControlArea,
};
use sikemux_view::layout::{Pane, PaneKind, Tab as LayoutTab};
use sikemux_wire::pty::shell_protocol::SshLink;

use crate::agents::menu::AgentMenu;
use crate::icons::Icon;
use crate::motion;
use crate::theme::{Tokens, SPACE_1, SPACE_2, SPACE_2H, SPACE_4, TEXT_3XS, TEXT_XS};
use crate::toast;
use crate::ui::{self, Clicks, IconButton, Tab};
use crate::workbench::{Strip, StripRef, Workbench};

/// Where the bar's tabs start: one pane gap down, the same room as the panes leave under them.
fn tabs_top() -> f32 {
    crate::theme::gap()
}

/// The bar across the window's top: the window buttons, the tabs and the chips on one row. It
/// ends where the tabs do, so the gap under it is the panes' own gap.
pub fn bar_height() -> f32 {
    tabs_top() + crate::ui::tab_height()
}

/// The room every chip in the bar leaves between its edge and what it draws, boxed or not, so
/// the bar's one gap spaces them all alike.
pub(crate) const CHIP_INSET: f32 = 6.;

const CHIP_GLYPH: f32 = 15.;

/// A bar button that is only a glyph, as wide as the glyph and the chips' inset.
pub(crate) fn glyph_chip(
    id: &'static str,
    glyph: Icon,
    label: impl Into<SharedString>,
) -> IconButton {
    IconButton::new(id, glyph, label)
        .glyph(CHIP_GLYPH)
        .width(CHIP_GLYPH + 2. * CHIP_INSET)
}

/// How tall macOS draws its window buttons.
const WINDOW_BUTTON_SIZE: f32 = 14.;

/// Where the macOS window buttons go, level with the tabs.
pub fn window_buttons_at() -> Point<Pixels> {
    let top = tabs_top() + (crate::ui::tab_height() - WINDOW_BUTTON_SIZE) / 2.;
    point(px(16.), px(top))
}

#[cfg(target_os = "macos")]
thread_local! {
    static WINDOW_BUTTONS: Cell<Option<Point<Pixels>>> = const { Cell::new(None) };
}

#[cfg(target_os = "macos")]
fn keep_window_buttons_level(window: &Window) {
    let at = window_buttons_at();
    if WINDOW_BUTTONS.with(|placed| placed.replace(Some(at))) != Some(at) {
        window.set_traffic_light_position(at);
    }
}

/// How wide the window is, in points, before the overload chip keeps its words.
const ROOMY_BAR: f32 = 1360.;

/// How the strip's tabs share its width: each keeps its own width while all fit, its title
/// ending at `TITLE_WIDTH`; past that the widest narrow towards one width they all share, and
/// past `FLOOR` the strip scrolls.
const TITLE_WIDTH: f32 = 160.;
const TAB_GAP: f32 = 4.;
const FLOOR: f32 = 140.;
/// Under this shared width the tabs drop their agents' @names.
const NAMED_FROM: f32 = 170.;
const FADE: f32 = 32.;
/// The new-tab button after the tabs.
const NEW_TAB: f32 = 26.;

/// How wide each tab of the strip draws, and whether agents' tabs keep their @names.
#[derive(Clone, Copy)]
struct Fit {
    width: Option<f32>,
    named: bool,
}

/// What the strip measured of its tabs when last drawn: the room it has for them, and the
/// width each takes when nothing narrows it.
#[derive(Default)]
pub(crate) struct StripFit {
    room: Cell<f32>,
    natural: RefCell<HashMap<String, f32>>,
}

impl StripFit {
    /// The width every tab of `tabs` is held to, none while they all fit as they are. It is a
    /// whole number of points, so tabs rounded to the screen's pixels never add up to more
    /// than the room.
    fn shared(&self, tabs: &[String]) -> Option<f32> {
        let room = self.room.get();
        if tabs.is_empty() || room <= 0. {
            return None;
        }
        let mut left = room - TAB_GAP * (tabs.len() - 1) as f32;
        let natural = self.natural.borrow();
        let mut known: Vec<f32> = (tabs.iter())
            .filter_map(|tab| natural.get(tab).copied())
            .collect();
        known.sort_by(f32::total_cmp);
        let mut wanting = tabs.len();
        for width in known {
            if width * wanting as f32 > left {
                break;
            }
            left -= width;
            wanting -= 1;
        }
        (wanting > 0).then(|| (left / wanting as f32).floor().max(FLOOR))
    }
}

/// The strip in front while it holds a tab: a place with none shows no row at all.
fn strip_with_tabs(bench: &Workbench) -> Option<Strip> {
    bench.strip().filter(|strip| !bench.tabs(strip).is_empty())
}

/// The tabs of `strip` in `layout`, which may be any host's.
pub(crate) fn strip_layout<'a>(layout: &'a Layout, strip: &Strip) -> Option<&'a ProjectLayout> {
    match strip {
        Strip::Project(id) => layout.projects.get(id),
        Strip::Terminals => Some(&layout.terminals),
    }
}

/// The bar: the window buttons, the way back and forward, the tabs of the place in front, then
/// the chips.
pub fn bar(bench: &Workbench, window: &Window, cx: &mut Context<Workbench>) -> impl IntoElement {
    #[cfg(target_os = "macos")]
    keep_window_buttons_level(window);
    let roomy = window.viewport_size().width >= px(ROOMY_BAR);
    let tabs = strip_with_tabs(bench).map(|strip| strip_area(bench, &strip, cx));
    div()
        .id("top-bar")
        .flex()
        .flex_none()
        .h(px(bar_height()))
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .pt(px(tabs_top()))
                .child(window_grip())
                .when(cfg!(target_os = "macos"), |bar| {
                    bar.child(div().w(px(80.)).flex_none())
                })
                .child(div().occlude().child(crate::visits::arrows(bench, cx)))
                .child(div().flex_1().min_w_0().h_full().ml(SPACE_2).children(tabs))
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .occlude()
                        .gap(SPACE_1)
                        .ml(SPACE_4)
                        .pr(if cfg!(target_os = "windows") {
                            SPACE_2
                        } else {
                            SPACE_2H
                        })
                        .children(crate::tasks::cards(bench, cx))
                        .children(crate::team_presence::pile(bench, cx))
                        .children(crate::calls::chip(bench, cx))
                        .child(crate::swarm::chip(bench, cx))
                        .child(crate::hosts::bar::devices(bench, cx))
                        .children(crate::overload::chip(bench, roomy, cx))
                        .children(battery_chip(bench, cx))
                        .child(clock(cx))
                        .child(
                            glyph_chip(
                                "focus",
                                Icon::Focus,
                                match crate::keymap::hint(actions::FocusMode::ID, cx) {
                                    Some(keys) => {
                                        t!("Focus mode — hide rails — {keys}", keys = keys)
                                    }
                                    None => t!("Focus mode — hide rails").to_owned(),
                                },
                            )
                            .pressed(!bench.rails.side_open && !bench.rails.tab_open)
                            .on_click(|_, window, cx| {
                                crate::keymap::dispatch(actions::FocusMode::ID, window, cx)
                            }),
                        ),
                ),
        )
        .when(cfg!(target_os = "windows"), |bar| {
            bar.child(
                div()
                    .flex_none()
                    .w(px(1.))
                    .h(px(14.))
                    .my_auto()
                    .bg(Tokens::get(cx).border),
            )
            .child(window_controls(window, cx))
        })
}

const CAPTION_BUTTON_WIDTH: f32 = 46.;

const CAPTION_GLYPH: f32 = 12.;

pub(crate) fn window_controls(window: &Window, cx: &App) -> impl IntoElement {
    let t = Tokens::get(cx);
    let controls = window.window_controls();
    let maximized = window.is_maximized();
    let fullscreen = window.is_fullscreen();
    let ink = if window.is_window_active() {
        t.text_secondary
    } else {
        t.text_tertiary
    };
    let hover_bg = t.surface_hover;
    let active_bg = t.surface_active;
    let hover_ink = t.text_primary;
    let close_hover = gpui_kit::rgb(0xc42b1c);
    let close_active = gpui_kit::rgb(0xb32619);
    let close_ink = gpui_kit::rgb(0xffffff);

    let button = |id: &'static str, area: WindowControlArea, glyph: Icon| {
        div()
            .id(id)
            .flex_none()
            .w(px(CAPTION_BUTTON_WIDTH))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .window_control_area(area)
            .text_color(ink)
            .child(ui::icon(glyph, CAPTION_GLYPH))
    };

    // No on_click outside fullscreen: gpui_windows handles HTMINBUTTON, HTMAXBUTTON
    // (including Snap Layouts and maximize/restore toggle), and HTCLOSE on WM_NCLBUTTONUP
    // only when event propagation is not stopped.
    div()
        .id("window-controls")
        .flex_none()
        .h_full()
        .flex()
        .items_stretch()
        .when(controls.minimize, |row| {
            row.child(
                button(
                    "window-minimize",
                    WindowControlArea::Min,
                    Icon::WindowMinimize,
                )
                .hover(move |style| style.bg(hover_bg).text_color(hover_ink))
                .active(move |style| style.bg(active_bg).text_color(hover_ink))
                .when(fullscreen, |button| {
                    button.clicks_keep_cursor(|_, window, _| window.minimize_window())
                }),
            )
        })
        .when(controls.maximize, |row| {
            let glyph = if maximized || fullscreen {
                Icon::WindowRestore
            } else {
                Icon::WindowMaximize
            };
            row.child(
                button("window-maximize", WindowControlArea::Max, glyph)
                    .hover(move |style| style.bg(hover_bg).text_color(hover_ink))
                    .active(move |style| style.bg(active_bg).text_color(hover_ink))
                    .when(fullscreen, |button| {
                        button.clicks_keep_cursor(|_, window, _| window.toggle_fullscreen())
                    }),
            )
        })
        .child(
            button("window-close", WindowControlArea::Close, Icon::WindowClose)
                .hover(move |style| style.bg(close_hover).text_color(close_ink))
                .active(move |style| style.bg(close_active).text_color(close_ink))
                .when(fullscreen, |button| {
                    button.clicks_keep_cursor(|_, window, _| window.remove_window())
                }),
        )
}

/// The bar's empty room, under everything it holds: a press there moves the window and a
/// double-click zooms it. What the bar holds blocks the mouse from it, so a tab only drags.
fn window_grip() -> impl IntoElement {
    div()
        .id("window-grip")
        .absolute()
        .inset_0()
        .window_control_area(WindowControlArea::Drag)
        .when(!cfg!(target_os = "windows"), |grip| {
            grip.on_mouse_down(gpui_kit::MouseButton::Left, |event, window, _| match event
                .click_count
            {
                2 => window.titlebar_double_click(),
                _ => window.start_window_move(),
            })
        })
}

/// The strip's tabs, sharing its width as `StripFit` works out, the new-tab button after them,
/// and a fade on an edge the strip scrolls past.
fn strip_area(bench: &Workbench, strip: &Strip, cx: &mut Context<Workbench>) -> AnyElement {
    let fit = bench.strip.fit.clone();
    let ids: Vec<String> = bench.tabs(strip).iter().map(|tab| tab.id.clone()).collect();
    let width = fit.shared(&ids);
    let named = width.is_none_or(|width| width >= NAMED_FROM);
    let (copy, tabs, drawn) = strip_tabs(bench, strip, width, named, cx);
    let scroll = bench.strip.scroll.clone();
    let scrolled = -f32::from(scroll.offset().x);
    let beyond = f32::from(scroll.max_offset().x);
    let edges = (scrolled > 0.5, beyond - scrolled > 0.5);
    let bar = bench.parts.bar.entity_id();
    let redraw = move |window: &mut Window, cx: &mut App| {
        window.defer(cx, move |window, cx| {
            cx.notify(bar);
            window.refresh();
        })
    };
    let measured = {
        let (fit, keep_items) = (fit.clone(), bench.strip.glide.borrow().keep_items(0));
        move |bounds: Vec<gpui_kit::Bounds<gpui_kit::Pixels>>, window: &mut Window, cx: &mut App| {
            if named {
                let mut natural = fit.natural.borrow_mut();
                for (id, bounds) in drawn.iter().zip(&bounds) {
                    let Some(id) = id else { continue };
                    let wide = f32::from(bounds.size.width);
                    match width {
                        Some(width) if wide >= width - 0.5 => natural.remove(id),
                        _ => natural.insert(id.clone(), wide),
                    };
                }
                if natural.len() > 256 {
                    let kept: std::collections::HashSet<&str> =
                        drawn.iter().filter_map(|id| id.as_deref()).collect();
                    natural.retain(|id, _| kept.contains(id.as_str()));
                }
            }
            let now = (
                -f32::from(scroll.offset().x) > 0.5,
                f32::from(scroll.max_offset().x + scroll.offset().x) > 0.5,
            );
            let shared = fit.shared(&ids);
            let moved = match (shared, width) {
                (Some(shared), Some(width)) => (shared - width).abs() > 0.5,
                (shared, width) => shared.is_some() != width.is_some(),
            };
            if moved || now != edges {
                redraw(window, cx);
            }
            keep_items(bounds, window, cx);
        }
    };
    let roomed = {
        let fit = fit.clone();
        move |bounds: gpui_kit::Bounds<gpui_kit::Pixels>, window: &mut Window, cx: &mut App| {
            let room = f32::from(bounds.size.width) - NEW_TAB - TAB_GAP;
            if (fit.room.get() - room).abs() > 0.5 {
                fit.room.set(room);
                redraw(window, cx);
            }
        }
    };
    let faded = !crate::see_through::clear(cx);
    let surface = Tokens::get(cx).surface_sunken;
    let fade = |angle: f32| {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(FADE))
            .bg(gpui_kit::linear_gradient(
                angle,
                gpui_kit::linear_color_stop(surface, 0.),
                gpui_kit::linear_color_stop(Hsla { a: 0., ..surface }, 1.),
            ))
    };
    let glide = bench.strip.glide.borrow();
    div()
        .on_children_prepainted(glide.keep_origin())
        .id("tab-row")
        .relative()
        .size_full()
        .flex()
        .items_center()
        .gap(px(TAB_GAP))
        .child(
            div()
                .h_full()
                .min_w_0()
                .overflow_hidden()
                .relative()
                .flex()
                .children(copy)
                .child(
                    crate::settings::leaves(div(), cx)
                        .on_children_prepainted(measured)
                        .id("tab-strip")
                        .occlude()
                        .h_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(TAB_GAP))
                        .overflow_x_scroll()
                        .track_scroll(&bench.strip.scroll)
                        .children(tabs),
                )
                .when(faded && edges.0, |strip| strip.child(fade(90.).left_0()))
                .when(faded && edges.1, |strip| strip.child(fade(270.).right_0())),
        )
        .child(div().occlude().child(new_tab_button()))
        .child(
            canvas(
                move |bounds, window, cx| roomed(bounds, window, cx),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .into_any_element()
}

/// The bar's `+`: a menu of the two kinds of tab the bar holds, agents and terminals.
fn new_tab_button() -> impl IntoElement {
    let choices = [
        (PaneKind::Agent, actions::NewChat::ID),
        (PaneKind::Terminal, actions::NewTerminal::ID),
    ];
    ui::menu_button(
        "new-tab-menu",
        gpui_kit::Anchor::TopLeft,
        IconButton::new("new-tab", Icon::Plus, t!("New tab")).glyph(13.),
        move |mut popup, _, cx| {
            for (kind, command) in choices {
                let kind = crate::pane_kind::of(kind);
                popup = popup.item(
                    ui::MenuRow::new(kind.label)
                        .icon(kind.icon)
                        .when_some(crate::keymap::hint(command, cx), |row, keys| row.hint(keys))
                        .item(cx)
                        .on_click(move |_, window, cx| {
                            crate::keymap::dispatch(command, window, cx)
                        }),
                );
            }
            popup
        },
    )
}

/// What the strip remembers between draws to move its tabs: those drawn last, for telling
/// those that have just opened and closed, where they were, for the chosen surface to glide
/// between them, how far they are scrolled, with the tab last scrolled into view, and how
/// they share its width.
#[derive(Default)]
pub struct StripMotion {
    pub(crate) seen: std::cell::RefCell<motion::ListMemory<LayoutTab>>,
    pub(crate) glide: std::cell::RefCell<motion::GlideTrack>,
    pub(crate) scroll: gpui_kit::ScrollHandle,
    pub(crate) scrolled_to: std::cell::RefCell<Option<String>>,
    pub(crate) fit: Rc<StripFit>,
}

/// The strip's tabs: one just opened widens into its place, and one just closed narrows away,
/// unless the strip changed most of its tabs at once, as another project's does. The chosen
/// surface glides to the tab brought to the front; that copy comes first.
fn strip_tabs(
    bench: &Workbench,
    strip: &Strip,
    width: Option<f32>,
    named: bool,
    cx: &mut Context<Workbench>,
) -> (Option<AnyElement>, Vec<AnyElement>, Vec<Option<String>>) {
    let front = bench.tab().map(|tab| tab.id.clone());
    let listed = bench.tabs(strip);
    let shown = listed
        .iter()
        .map(|tab| (tab.id.clone(), tab.clone()))
        .collect();
    let lasting = motion::TAB_ARRIVAL
        .grow
        .duration
        .max(motion::TAB_DEPARTURE.close.duration);
    let mut seen = bench.strip.seen.borrow_mut();
    let (arriving, left) = seen.update(format!("{strip:?}"), shown, 2, lasting);
    let mut order: Vec<String> = listed.iter().map(|tab| tab.id.clone()).collect();
    for gone in left {
        order.insert(gone.at.min(order.len()), gone.id.clone());
    }
    let mut scrolled_to = bench.strip.scrolled_to.borrow_mut();
    if *scrolled_to != front {
        if let Some(at) = order.iter().position(|id| Some(id) == front.as_ref()) {
            bench.strip.scroll.scroll_to_item(at);
        }
        // A tab that is still growing in has not reached its width, so it is scrolled to again.
        if !front.as_ref().is_some_and(|front| arriving.contains(front)) {
            *scrolled_to = front.clone();
        }
    }
    let mut glide = bench.strip.glide.borrow_mut();
    let glided = glide.choose(front.clone(), cx.reduce_motion());
    glide.set_order(order);
    let chosen = crate::see_through::chosen_surface(Tokens::get(cx));
    let copy = glide.copy(move |copy| copy.rounded(crate::theme::radius_2()).bg(chosen));
    let fit = Fit { width, named };
    let mut measured: Vec<Option<String>> = (listed.iter())
        .map(|tab| (!arriving.contains(&tab.id)).then(|| tab.id.clone()))
        .collect();
    let mut drawn: Vec<AnyElement> = listed
        .iter()
        .map(|tab| {
            let active = front.as_deref() == Some(tab.id.as_str());
            let drawn = strip_tab(bench, strip, tab, active, glided && active, true, fit, cx);
            match arriving.contains(&tab.id) {
                true => {
                    let key = SharedString::from(format!("tab-arrive:{}", tab.id));
                    motion::arriving(key, motion::TAB_ARRIVAL, drawn).into_any_element()
                }
                false => drawn,
            }
        })
        .collect();
    for gone in left {
        let tab = strip_tab(bench, strip, &gone.item, false, false, false, fit, cx);
        let key = SharedString::from(format!("tab-depart:{}", gone.id));
        let tab = motion::departing(key, gone.since, motion::TAB_DEPARTURE, tab);
        let at = gone.at.min(drawn.len());
        drawn.insert(at, tab.into_any_element());
        measured.insert(at, None);
    }
    (copy, drawn, measured)
}

/// A tab of the strip; one that is `live` takes clicks, one drawn only while it closes does not.
#[allow(clippy::too_many_arguments)]
fn strip_tab(
    bench: &Workbench,
    strip: &Strip,
    tab: &LayoutTab,
    active: bool,
    glided: bool,
    live: bool,
    fit: Fit,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let tab_id = tab.id.clone();
    let mut base = Tab::new(
        SharedString::from(format!("tab-{}", tab.id)),
        label(bench, tab),
    )
    .label_width(TITLE_WIDTH)
    .width(fit.width)
    .active(active)
    .glided(glided)
    .italic(tab.preview);
    if live {
        base = base
            .on_click(cx.listener({
                let (strip, tab) = (strip.clone(), tab_id.clone());
                move |bench, event: &ClickEvent, _, _| match event.click_count() {
                    2 => bench.keep_tab(&strip, &tab),
                    _ => bench.activate_tab(&strip, &tab),
                }
            }))
            .on_close(cx.listener({
                let strip = strip.clone();
                move |bench, _, _, cx| {
                    bench.close_tabs_asking(strip.clone(), vec![tab_id.clone()], cx)
                }
            }));
    }
    let view = first_view(&tab.pane);
    let shown = match view {
        Some((PaneKind::Agent, target)) => match match strip {
            Strip::Project(project) => bench.agent_in(project, target),
            Strip::Terminals => None,
        } {
            Some(agent) => base
                .mark(agent.mark(19., cx))
                .note(agent.beside().filter(|_| fit.named).map(SharedString::from))
                .counts(crate::agents::counts(&agent, cx))
                .tail(
                    bench
                        .sound_mark(format!("tab-sound-{}", tab.id), &agent.id, cx)
                        .or_else(|| ui::turn_mark(&agent.id, agent.turn.as_ref())),
                ),
            None => base,
        },
        Some((kind, target)) => {
            let unsaved = kind == PaneKind::Files
                && bench
                    .editors
                    .read(cx)
                    .is_dirty(&crate::editor::FileKey::new(bench.place(), target), cx);
            let file_icon = (kind == PaneKind::Files)
                .then(|| Path::new(target).file_name())
                .flatten()
                .and_then(|name| crate::file_icons::icon(&name.to_string_lossy(), cx));
            base.mark(match file_icon {
                Some(icon) => gpui_kit::img(icon).size(px(14.)).into_any_element(),
                None => {
                    let (icon, tint) = view_mark(bench, kind, target, &t);
                    ui::picture(icon, 13., tint).into_any_element()
                }
            })
            .tail(match ssh_link(bench, kind, target) {
                _ if kind == PaneKind::Desk => {
                    bench.sound_mark(format!("tab-sound-{}", tab.id), target, cx)
                }
                Some(link) => Some(ui::dot(link, cx).into_any_element()),
                None if unsaved => Some(
                    div()
                        .size(px(6.))
                        .rounded_full()
                        .bg(t.warn)
                        .into_any_element(),
                ),
                None if kind == PaneKind::Files => bench
                    .files
                    .letter(Path::new(target), cx)
                    .map(IntoElement::into_any_element),
                None => None,
            })
        }
        None => base,
    };
    if !live {
        return div().flex().min_w_0().child(shown).into_any_element();
    }
    let menu = tab_menu(strip, tab, cx);
    let drawn = div()
        .id(SharedString::from(format!("tab-menu-{}", tab.id)))
        .flex()
        .min_w_0()
        .child(shown)
        .context_menu(ui::menu(menu))
        .into_any_element();
    let index = bench
        .tabs(strip)
        .iter()
        .position(|other| other.id == tab.id)
        .unwrap_or(0);
    let dragged = crate::drag::DraggedTab {
        strip: strip.clone(),
        tab: tab.id.clone(),
        label: label(bench, tab),
    };
    let reorder = bench
        .reorder
        .as_ref()
        .filter(|reorder| reorder.strip == *strip && cx.has_active_drag());
    crate::drag::tab(drawn, dragged, index, reorder, &cx.entity()).into_any_element()
}

/// A view's icon and its colour: a terminal over SSH shows a server, and one whose process
/// failed is red.
pub(crate) fn view_mark(
    bench: &Workbench,
    kind: PaneKind,
    target: &str,
    t: &Tokens,
) -> (Icon, Hsla) {
    let session = (kind == PaneKind::Terminal)
        .then(|| bench.session(target))
        .flatten();
    match session {
        Some(session) if session.ssh_alias.is_some() => (Icon::Server, t.ssh),
        Some(session) if crate::terminal::process_failed(session) => (Icon::Terminal, t.danger),
        _ => (
            crate::pane_kind::of(kind).icon,
            crate::pane_kind::tint(kind, t),
        ),
    }
}

/// How an SSH terminal's connection stands, for its tab's dot.
fn ssh_link(bench: &Workbench, kind: PaneKind, target: &str) -> Option<ui::Tone> {
    let session = bench
        .session(target)
        .filter(|_| kind == PaneKind::Terminal)?;
    session.ssh_alias.as_ref()?;
    Some(match session.ssh {
        Some(SshLink::Connected) => ui::Tone::Ok,
        Some(SshLink::Connecting) => ui::Tone::Pending,
        Some(SshLink::Disconnected) => ui::Tone::Failed,
        None => ui::Tone::Idle,
    })
}

/// What right-clicking a tab offers, wherever it is listed: an agent's menu for an
/// agent's tab, else the tab's own. It is made when the menu opens, since a strip draws
/// hundreds of tabs and each menu looks through every tab and agent.
pub fn tab_menu(
    strip: &Strip,
    tab: &LayoutTab,
    cx: &Context<Workbench>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let (bench, strip, tab) = (cx.entity().downgrade(), strip.clone(), tab.id.clone());
    move |popup, window, cx| {
        let made = bench.update(cx, |bench, cx| {
            let tab = bench.tabs(&strip).iter().find(|other| other.id == tab)?;
            let agent_menu = match first_view(&tab.pane) {
                Some((PaneKind::Agent, agent)) => AgentMenu::new(bench, agent, cx),
                _ => None,
            };
            Some((
                TabMenu::new(bench, &strip, tab, cx),
                agent_menu,
                bench.separable(tab, cx),
            ))
        });
        let Ok(Some((tab_menu, agent_menu, separable))) = made else {
            return popup;
        };
        let popup = match &agent_menu {
            Some(menu) => menu.build(popup, window, cx),
            None => tab_menu.build(popup),
        };
        let Some((view, kind)) = separable else {
            return popup;
        };
        let (strip, tab) = (strip.clone(), tab.clone());
        popup.separator().item(
            PopupMenuItem::new(if kind == PaneKind::Files {
                t!("Move Focused File Back to Editor")
            } else {
                t!("Move Focused Pane Back to Tab Bar")
            })
            .on_click(on_bench(&bench, move |bench, _| {
                bench.separate_pane(&strip, &tab, &view)
            })),
        )
    }
}

/// What right-clicking a strip tab offers, as today's tab menu does.
struct TabMenu {
    bench: WeakEntity<Workbench>,
    strip: Strip,
    tab: String,
    kind: Option<PaneKind>,
    /// The file a Files tab shows, and that path inside its project.
    file: Option<(String, String)>,
    named: bool,
    /// The address an SSH terminal connects to.
    ssh: Option<String>,
    label: SharedString,
    /// The other tabs Close Others closes, which leaves agents' tabs open.
    others: Vec<String>,
    /// The strip's file tabs in order, each with whether it is saved, for a file tab's closes.
    files: Vec<(String, bool)>,
}

impl TabMenu {
    fn new(bench: &Workbench, strip: &Strip, tab: &LayoutTab, cx: &Context<Workbench>) -> Self {
        let view = first_view(&tab.pane);
        let project = match strip {
            Strip::Project(id) => bench
                .projects()
                .iter()
                .find(|project| &project.id == id)
                .map(|project| project.path.clone()),
            Strip::Terminals => None,
        };
        let file = view
            .filter(|(kind, _)| *kind == PaneKind::Files)
            .map(|(_, path)| {
                let relative = project
                    .as_deref()
                    .and_then(|project| Path::new(path).strip_prefix(project).ok())
                    .map_or_else(
                        || path.clone(),
                        |inside| inside.to_string_lossy().into_owned(),
                    );
                (path.clone(), relative)
            });
        Self {
            bench: cx.entity().downgrade(),
            strip: strip.clone(),
            tab: tab.id.clone(),
            kind: view.map(|(kind, _)| kind),
            file,
            named: tab.title.is_some(),
            ssh: view
                .filter(|(kind, _)| *kind == PaneKind::Terminal)
                .and_then(|(_, id)| bench.session(id)?.ssh_alias.clone()),
            label: label(bench, tab),
            others: bench
                .tabs(strip)
                .iter()
                .filter(|other| other.id != tab.id)
                .filter(|other| !matches!(first_view(&other.pane), Some((PaneKind::Agent, _))))
                .map(|other| other.id.clone())
                .collect(),
            files: bench
                .tabs(strip)
                .iter()
                .filter_map(|other| match first_view(&other.pane)? {
                    (PaneKind::Files, path) => Some((
                        other.id.clone(),
                        !bench
                            .editors
                            .read(cx)
                            .is_dirty(&crate::editor::FileKey::new(bench.place(), path), cx),
                    )),
                    _ => None,
                })
                .collect(),
        }
    }

    fn build(&self, mut popup: PopupMenu) -> PopupMenu {
        let (strip, tab) = (self.strip.clone(), self.tab.clone());
        if self.kind == Some(PaneKind::Terminal) {
            let (strip, tab, label) = (strip.clone(), tab.clone(), self.label.to_string());
            popup = popup.item(
                PopupMenuItem::new(t!("Rename…"))
                    .icon(Icon::Pencil)
                    .on_click(on_bench(&self.bench, move |bench, cx| {
                        let (strip, tab) = (strip.clone(), tab.clone());
                        bench.prompt(
                            t!("Rename tab"),
                            label.clone(),
                            move |bench, name, _, _| {
                                if !name.is_empty() {
                                    bench.rename_tab(&strip, &tab, &name);
                                }
                            },
                            cx,
                        );
                    })),
            );
        }
        if self.kind == Some(PaneKind::Terminal) && self.named {
            let (strip, tab) = (strip.clone(), tab.clone());
            popup = popup.item(
                PopupMenuItem::new(t!("Use Automatic Name"))
                    .icon(Icon::Wand)
                    .on_click(on_bench(&self.bench, move |bench, _| {
                        bench.rename_tab(&strip, &tab, "")
                    })),
            );
        }
        if let Some(alias) = self.ssh.clone() {
            popup = popup.item(
                PopupMenuItem::new(t!("Set up Sikemux here…"))
                    .icon(Icon::Server)
                    .on_click(on_bench(&self.bench, move |bench, _| {
                        bench.open_install_pane(&alias)
                    })),
            );
        }
        if self.kind == Some(PaneKind::Terminal) {
            popup = popup.separator();
        }
        if self.file.is_some() {
            return self.file_closes(popup);
        }
        if self.kind != Some(PaneKind::Agent) {
            let (strip, tab) = (strip.clone(), tab.clone());
            popup = popup.item(
                PopupMenuItem::new(t!("Duplicate"))
                    .icon(Icon::CopyPlus)
                    .on_click(on_bench(&self.bench, move |bench, _| {
                        bench.duplicate_tab(&strip, &tab)
                    })),
            );
        }
        let close = {
            let (strip, tab) = (strip.clone(), tab);
            on_bench(&self.bench, move |bench, cx| {
                bench.close_tabs_asking(strip.clone(), vec![tab.clone()], cx)
            })
        };
        let others = self.others.clone();
        popup = popup
            .item(
                PopupMenuItem::new(t!("Close"))
                    .icon(Icon::Close)
                    .action(Box::new(crate::workbench::actions::CloseTab))
                    .on_click(close),
            )
            .item(
                PopupMenuItem::new(t!("Close Others"))
                    .icon(Icon::Close)
                    .disabled(others.is_empty())
                    .on_click(on_bench(&self.bench, move |bench, cx| {
                        bench.close_tabs_asking(strip.clone(), others.clone(), cx)
                    })),
            );
        popup
    }

    /// A file tab's closes and paths, as the Mac's file tab menu has them.
    fn file_closes(&self, popup: PopupMenu) -> PopupMenu {
        let strip = self.strip.clone();
        let at = self.files.iter().position(|(id, _)| *id == self.tab);
        let ids = |files: &[(String, bool)]| files.iter().map(|(id, _)| id.clone()).collect();
        let left: Vec<String> = at.map_or(Vec::new(), |at| {
            ids(self.files.get(..at).unwrap_or_default())
        });
        let right: Vec<String> = at.map_or(Vec::new(), |at| {
            ids(self.files.get(at + 1..).unwrap_or_default())
        });
        let others: Vec<String> = ids(&self.files)
            .into_iter()
            .filter(|id: &String| *id != self.tab)
            .collect();
        let saved: Vec<String> = self
            .files
            .iter()
            .filter(|(_, saved)| *saved)
            .map(|(id, _)| id.clone())
            .collect();
        let all: Vec<String> = ids(&self.files);
        let close = |label: &'static str, tabs: Vec<String>, always: bool| {
            let strip = strip.clone();
            PopupMenuItem::new(label)
                .icon(Icon::Close)
                .disabled(!always && tabs.is_empty())
                .on_click(on_bench(&self.bench, move |bench, cx| {
                    bench.close_tabs_asking(strip.clone(), tabs.clone(), cx)
                }))
        };
        let mut popup = popup
            .item(
                close(t!("Close"), vec![self.tab.clone()], true)
                    .action(Box::new(crate::workbench::actions::CloseTab)),
            )
            .item(close(t!("Close Others"), others, false))
            .item(close(t!("Close to the Left"), left, false))
            .item(close(t!("Close to the Right"), right, false))
            .item(close(t!("Close Saved"), saved, false))
            .item(close(t!("Close All"), all, true));
        if let Some((path, relative)) = &self.file {
            let (copied, relative, revealed) = (path.clone(), relative.clone(), path.clone());
            popup = popup
                .separator()
                .item(
                    PopupMenuItem::new(t!("Copy Path"))
                        .icon(Icon::Copy)
                        .on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                            window.push_notification(toast::success(t!("Copied path")), cx);
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Copy Relative Path"))
                        .icon(Icon::Copy)
                        .on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(relative.clone()));
                            window
                                .push_notification(toast::success(t!("Copied relative path")), cx);
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new(crate::i18n::tr(ui::REVEAL))
                        .icon(Icon::Folder)
                        .on_click(move |_, _, cx| cx.reveal_path(Path::new(&revealed))),
                );
        }
        popup
    }
}

/// A menu item's click, doing `work` on the store.
pub(crate) fn on_bench(
    bench: &WeakEntity<Workbench>,
    work: impl Fn(&mut Workbench, &mut Context<Workbench>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let bench = bench.clone();
    move |_, _, cx| {
        let _ = bench.update(cx, |bench, cx| work(bench, cx));
    }
}

/// A tab's name: the person's, else what its first view shows.
pub fn label(bench: &Workbench, tab: &LayoutTab) -> SharedString {
    match &tab.title {
        Some(title) => title.clone().into(),
        None => view_label(bench, &tab.pane),
    }
}

/// What a pane is called by the first view in it: its agent's task, its shell's title or its kind.
pub fn view_label(bench: &Workbench, pane: &Pane) -> SharedString {
    match first_view(pane) {
        Some((PaneKind::Agent, target)) => bench
            .agent_by_id(target)
            .map_or_else(|| t!("Agent").into(), |agent| agent.title.into()),
        Some((PaneKind::Terminal, target)) => bench
            .session(target)
            .and_then(|session| {
                session
                    .window_title
                    .clone()
                    .or_else(|| session.title.clone())
                    .or_else(|| session.shell.clone())
            })
            .map_or_else(|| t!("Terminal").into(), SharedString::from),
        Some((PaneKind::Files, target)) => Path::new(target).file_name().map_or_else(
            || t!("Files").into(),
            |name| SharedString::from(name.to_string_lossy().into_owned()),
        ),
        Some((kind, _)) => crate::pane_kind::of(kind).label.into(),
        None => "".into(),
    }
}

/// The kind of a pane's first view and what it shows, which name the tab holding it.
pub fn first_view(pane: &Pane) -> Option<(PaneKind, &String)> {
    crate::panes::views(pane)
        .next()
        .map(|view| (view.kind, view.target))
}

fn clock(cx: &App) -> impl IntoElement {
    let t = Tokens::get(cx);
    let now = chrono::Local::now();
    div()
        .flex()
        .items_baseline()
        .px(px(CHIP_INSET))
        .font_features(crate::theme::tabular())
        .child(
            ui::text(
                now.format("%-I:%M").to_string(),
                TEXT_XS,
                FontWeight::SEMIBOLD,
            )
            .text_color(t.text_secondary),
        )
        .child(
            ui::text(now.format("%p").to_string(), TEXT_3XS, FontWeight::SEMIBOLD)
                .letter_spacing(0.06)
                .ml(SPACE_1)
                .text_color(t.text_tertiary),
        )
}

/// How long a tab asked to close stays closing in the window if the core never says it
/// went, such as when its closing failed.
const CLOSE_SETTLES: Duration = Duration::from_secs(2);

impl Workbench {
    /// Brings forward the project's tab showing `target`, opening one when none does.
    pub fn show(&self, kind: PaneKind, target: &str, title: Option<&str>) {
        if let Some(project) = self.project() {
            let tab = OpenTab::new(At::project(&project.id), kind, target);
            self.open_in_front(OpenTab {
                title: title.map(str::to_owned),
                ..tab
            });
        }
    }

    pub fn open_in_front(&self, tab: OpenTab) {
        self.target().call_typed::<call::OpenTab>(tab);
    }

    pub fn open_here(&self, tab: OpenTab) {
        Target::here(&self.asks).call_typed::<call::OpenTab>(tab);
    }

    /// Brings forward the tab `by` places from the one in front, among those `same`
    /// accepts, going round the strip.
    pub(crate) fn step_tab(&self, by: isize, same: impl Fn(&LayoutTab, &LayoutTab) -> bool) {
        let (Some(strip), Some(front)) = (self.strip(), self.tab()) else {
            return;
        };
        let tabs: Vec<&LayoutTab> = self
            .tabs(&strip)
            .iter()
            .filter(|tab| same(tab, front))
            .collect();
        let Some(at) = tabs.iter().position(|tab| tab.id == front.id) else {
            return;
        };
        let to = (at as isize + by).rem_euclid(tabs.len() as isize) as usize;
        if let Some(tab) = tabs.get(to) {
            self.activate_tab(&strip, &tab.id);
        }
    }

    /// Brings forward the tab at `place` in the strip, counting from one, or the last tab.
    pub(crate) fn go_to_tab(&self, place: Option<usize>) {
        let Some(strip) = self.strip() else {
            return;
        };
        let tabs = self.tabs(&strip);
        if let Some(tab) = place.map_or(tabs.last(), |place| tabs.get(place - 1)) {
            self.activate_tab(&strip, &tab.id);
        }
    }

    /// Turns the tab rail to its terminals, and brings forward the first one in the strip in
    /// front, else opens one.
    pub(crate) fn focus_terminal(&mut self, cx: &mut Context<Self>) {
        self.show_rail_page(TabRailPage::Terminals, cx);
        let terminal = self.strip().and_then(|strip| {
            let tab = self.tabs(&strip).iter().find(|tab| {
                tabs::first_view(&tab.pane).is_some_and(|(kind, _)| kind == PaneKind::Terminal)
            })?;
            Some((strip.clone(), tab.id.clone()))
        });
        match terminal {
            Some((strip, tab)) => self.activate_tab(&strip, &tab),
            None => self.new_terminal(cx),
        }
    }

    /// Makes the panes of the tab in front, for the kinds made the first time one shows, in
    /// whichever of its splits.
    pub(crate) fn make_front_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tell_reach(cx);
        let mut kinds: Vec<PaneKind> = Vec::new();
        if let Some(tab) = self.tab() {
            for view in crate::panes::views(&tab.pane) {
                if !kinds.contains(&view.kind) {
                    kinds.push(view.kind);
                }
            }
        }
        for kind in kinds {
            crate::pane_kind::make(kind, self, window, cx);
        }
    }

    /// The strip in front: the terminals shown instead of a project, else the
    /// project in front.
    pub fn strip(&self) -> Option<Strip> {
        self.strip_ref().map(StripRef::owned)
    }

    pub(crate) fn strip_ref(&self) -> Option<StripRef<'_>> {
        let layout = &self.shown()?.layout;
        if layout.terminals_in_front {
            return Some(StripRef::Terminals);
        }
        self.project().map(|project| StripRef::Project(&project.id))
    }

    pub(crate) fn layout_of(&self, strip: &Strip) -> Option<&ProjectLayout> {
        strip_layout(&self.shown()?.layout, strip)
    }

    pub fn tabs(&self, strip: &Strip) -> &[LayoutTab] {
        self.layout_of(strip)
            .map_or(&[], |layout| layout.tabs.as_slice())
    }

    /// The tab in front in the strip in front.
    pub fn tab(&self) -> Option<&LayoutTab> {
        self.front_tab(&self.strip()?)
    }

    /// The tab in front in `strip`. While the one in front is closing, it is the one the core
    /// brings forward in its place: the latest open one the person had in front, else the next
    /// open tab after it, else the nearest before it.
    pub fn front_tab(&self, strip: &Strip) -> Option<&LayoutTab> {
        let layout = self.layout_of(strip)?;
        let tabs = layout.tabs.as_slice();
        let open = |tab: &&LayoutTab| !self.closing(&tab.id);
        let active = layout
            .active
            .as_deref()
            .and_then(|id| tabs.iter().position(|tab| tab.id == id));
        let recent = self
            .shown()
            .map_or(&[][..], |view| view.layout.recent.as_slice());
        let latest = || {
            recent
                .iter()
                .find_map(|id| tabs.iter().find(|tab| &tab.id == id).filter(open))
        };
        match active.and_then(|at| Some((at, tabs.get(at)?))) {
            Some((_, tab)) if open(&tab) => Some(tab),
            Some((at, _)) => latest().or_else(|| {
                (tabs.iter().skip(at))
                    .find(open)
                    .or_else(|| tabs.iter().take(at).rev().find(open))
            }),
            None => tabs.iter().find(open),
        }
    }

    /// Whether `tab` was asked to close a moment ago and the layout has not caught up yet.
    pub(crate) fn closing(&self, tab: &str) -> bool {
        self.closing_tabs
            .borrow()
            .get(tab)
            .is_some_and(|asked| asked.elapsed() < CLOSE_SETTLES)
    }

    /// Forgets the tabs asked to close that the layout no longer lists, or that it has had
    /// time to answer for.
    pub(crate) fn settle_closing(&self) {
        let Some(layout) = self.shown().map(|view| &view.layout) else {
            return;
        };
        let listed = |id: &str| {
            std::iter::once(&layout.terminals)
                .chain(layout.projects.values())
                .any(|strip| strip.tabs.iter().any(|tab| tab.id == id))
        };
        self.closing_tabs
            .borrow_mut()
            .retain(|id, asked| asked.elapsed() < CLOSE_SETTLES && listed(id));
    }

    pub fn activate_tab(&self, strip: &Strip, tab: &str) {
        if !self.closing(tab) {
            self.target()
                .call_typed::<call::ActivateTab>(TabParams::new(strip.at(), tab));
        }
    }

    /// Moves a tab to `to` in its strip, counted as the strip is now.
    pub fn move_tab(&self, strip: &Strip, tab: &str, to: usize) {
        if !self.closing(tab) {
            self.target().call_typed::<call::MoveTab>(TabParams {
                to: Some(to),
                ..TabParams::new(strip.at(), tab)
            });
        }
    }

    /// Keeps a tab opened to look at, so the next one opens beside it.
    pub fn keep_tab(&self, strip: &Strip, tab: &str) {
        if !self.closing(tab) {
            self.target()
                .call_typed::<call::KeepTab>(TabParams::new(strip.at(), tab));
        }
    }

    pub fn close_tabs(&self, strip: &Strip, tabs: &[String]) {
        self.close_tabs_on(&self.target(), strip, tabs);
    }

    pub(crate) fn close_tabs_on(&self, target: &Target, strip: &Strip, tabs: &[String]) {
        let tabs: Vec<String> = (tabs.iter())
            .filter(|tab| !self.closing(tab))
            .cloned()
            .collect();
        if tabs.is_empty() {
            return;
        }
        let asked = std::time::Instant::now();
        self.closing_tabs
            .borrow_mut()
            .extend(tabs.iter().map(|tab| (tab.clone(), asked)));
        target.call_typed::<call::CloseTabs>(TabsParams {
            at: strip.at(),
            tabs,
        });
    }

    /// Names a tab; an empty name gives back the one its view gives it.
    pub fn rename_tab(&self, strip: &Strip, tab: &str, title: &str) {
        if !self.closing(tab) {
            self.target().call_typed::<call::RenameTab>(TabParams {
                title: Some(title.to_owned()),
                ..TabParams::new(strip.at(), tab)
            });
        }
    }

    /// Opens a copy of a tab beside it, with new shells for its terminals.
    pub fn duplicate_tab(&self, strip: &Strip, tab: &str) {
        if !self.closing(tab) {
            self.target()
                .call_typed::<call::DuplicateTab>(TabParams::new(strip.at(), tab));
        }
    }
}

/// Whether two tabs show the same kind of pane, as ⌃LayoutTab steps between them.
pub(crate) fn same_kind(tab: &LayoutTab, front: &LayoutTab) -> bool {
    let kind = |tab: &LayoutTab| tabs::first_view(&tab.pane).map(|(kind, _)| kind);
    kind(tab) == kind(front)
}

/// What the tab's first view of `kind` shows, among its splits.
pub fn shows(tab: &LayoutTab, kind: PaneKind) -> Option<&String> {
    crate::panes::views(&tab.pane)
        .find(|view| view.kind == kind)
        .map(|view| view.target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_sit_one_pane_gap_from_the_top_and_from_the_panes() {
        for (density, gap) in [(0.85, 6.), (1., 10.), (1.15, 14.)] {
            crate::theme::wear_spacing(density, gap);
            let under_tabs = bar_height() - (tabs_top() + crate::ui::tab_height());
            assert_eq!(tabs_top(), crate::theme::gap());
            assert_eq!(
                under_tabs + crate::skeleton::room_beside_bar(),
                crate::theme::gap()
            );
            let buttons_middle = window_buttons_at().y.as_f32() + WINDOW_BUTTON_SIZE / 2.;
            assert_eq!(buttons_middle, tabs_top() + crate::ui::tab_height() / 2.);
        }
    }

    use gpui::{
        size, Bounds, Entity, FocusHandle, Modifiers, Render, TestAppContext, VisualTestContext,
    };
    use gpui_kit::AppContext as _;
    use serde_json::json;
    use sikemux_view::device::DeviceView;
    use tokio::sync::mpsc;

    use crate::core::{Ask, Link, Update};
    use crate::hosts::Place;

    /// Stands in for the window's root: it holds the keys and keeps the commands it is sent.
    struct Bar {
        focus: FocusHandle,
        ran: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (chat, terminal) = (self.ran.clone(), self.ran.clone());
            div()
                .id("bar")
                .track_focus(&self.focus)
                .size_full()
                .on_action(move |_: &actions::NewChat, _, _| chat.borrow_mut().push("agent"))
                .on_action(move |_: &actions::NewTerminal, _, _| {
                    terminal.borrow_mut().push("terminal")
                })
                .child(div().p(px(40.)).child(new_tab_button()))
        }
    }

    fn drawn(window: &mut VisualTestContext, id: &str) -> Vec<Bounds<Pixels>> {
        window.update(|window, _| {
            gpui_base::test_support::snapshots(window)
                .into_iter()
                .filter(|element| element.visible())
                .filter(|element| element.path().iter().any(|part| part.to_string() == id))
                .map(|element| element.bounds())
                .collect()
        })
    }

    fn settle(window: &mut VisualTestContext) {
        for _ in 0..3 {
            window.update(|window, _| window.refresh());
            window.run_until_parked();
        }
    }

    fn click(window: &mut VisualTestContext, id: &str) {
        let at = drawn(window, id);
        assert!(!at.is_empty(), "{id} is drawn");
        window.simulate_click(at[0].center(), Modifiers::none());
        settle(window);
    }

    fn link() -> (
        Link,
        mpsc::UnboundedSender<Update>,
        mpsc::UnboundedReceiver<Ask>,
    ) {
        let (updates, from_core) = mpsc::unbounded_channel();
        let (asks, asked) = mpsc::unbounded_channel();
        let link = Link {
            updates: from_core,
            asks,
        };
        (link, updates, asked)
    }

    fn bar(cx: &mut TestAppContext) -> (&mut VisualTestContext, Rc<RefCell<Vec<&'static str>>>) {
        let (link, _, _) = link();
        let asks = link.asks;
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
            crate::keymap::install(asks, cx);
            crate::keymap::bind(&Default::default(), cx);
        });
        let ran = Rc::new(RefCell::new(Vec::new()));
        let kept = ran.clone();
        let (_, window) = cx.add_window_view(|window, cx| {
            let bar = cx.new(|cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                Bar { focus, ran: kept }
            });
            gpui_kit::base::Root::new(bar, window, cx)
        });
        window.simulate_resize(size(px(800.), px(600.)));
        settle(window);
        (window, ran)
    }

    fn open(window: &mut VisualTestContext) {
        click(window, "new-tab");
        assert_eq!(drawn(window, "Agent").len(), 1, "the menu offers an agent");
        assert_eq!(
            drawn(window, "Terminal").len(),
            1,
            "the menu offers a terminal"
        );
        for gone in [
            "Browser",
            "Simulator",
            "Files",
            "Changes",
            "Devices",
            "Swarm",
            "Mod",
        ] {
            assert!(drawn(window, gone).is_empty(), "{gone} is not in the menu");
        }
    }

    #[gpui::test]
    fn plus_offers_an_agent_and_a_terminal_and_opens_each(cx: &mut TestAppContext) {
        let (window, ran) = bar(cx);
        open(window);
        click(window, "Agent");
        assert!(
            drawn(window, "Agent").is_empty(),
            "the menu closes once picked"
        );
        open(window);
        click(window, "Terminal");
        assert_eq!(*ran.borrow(), ["agent", "terminal"]);
    }

    #[gpui::test]
    fn plus_menu_goes_by_keys_and_closes_on_escape_or_a_click_away(cx: &mut TestAppContext) {
        let (window, ran) = bar(cx);
        open(window);
        window.simulate_keystrokes("escape");
        settle(window);
        assert!(drawn(window, "Agent").is_empty(), "escape closes the menu");

        open(window);
        window.simulate_click(point(px(700.), px(500.)), Modifiers::none());
        settle(window);
        assert!(
            drawn(window, "Agent").is_empty(),
            "a click away closes the menu"
        );

        open(window);
        window.simulate_keystrokes("down down enter");
        settle(window);
        assert!(drawn(window, "Agent").is_empty(), "enter closes the menu");
        assert_eq!(*ran.borrow(), ["terminal"]);
    }

    fn view_with_project() -> DeviceView {
        let mut workspace = sikemux_view::workspace::Workspace::default();
        workspace.projects.push(
            serde_json::from_value(json!({
                "id": "project-1",
                "name": "sikemux",
                "path": "/tmp/sikemux",
                "createdAt": 1,
            }))
            .expect("project"),
        );
        workspace.launchers.push(
            serde_json::from_value(json!({
                "id": "claude",
                "provider": "claude",
                "label": "Claude",
                "permissionMode": "auto",
                "configOptions": null,
            }))
            .expect("launcher"),
        );
        DeviceView {
            workspace,
            sessions: Vec::new(),
            chats: Vec::new(),
            attentions: Vec::new(),
            recent: Vec::new(),
            inbox: Default::default(),
            calls: Vec::new(),
            now: Vec::new(),
            pins: Vec::new(),
            layout: Default::default(),
            account: None,
            face_style: Default::default(),
            load: None,
            alerts: Vec::new(),
            updates: None,
            chief_targets: Vec::new(),
            host_kind: Default::default(),
            attention: None,
            swarm_safety: None,
            shed: None,
            voice_call: None,
            thoughts_need_you: 0,
        }
    }

    #[gpui::test]
    fn new_chat_starts_a_chat_with_no_picker_between(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
        });
        let (link, updates, mut asked) = link();
        let mut made = None;
        let (_, window) = cx.add_window_view(|window, cx| {
            let bench = cx.new(|cx| Workbench::new(link, window, cx));
            made = Some(bench.clone());
            gpui_kit::base::Root::new(bench, window, cx)
        });
        let bench: Entity<Workbench> = made.expect("workbench made");
        window.simulate_resize(size(px(1200.), px(800.)));
        updates
            .send(Update::View(Place::This, Box::new(view_with_project())))
            .expect("window listens");
        settle(window);
        while asked.try_recv().is_ok() {}

        window.update(|window, cx| crate::keymap::dispatch(actions::NewChat::ID, window, cx));
        settle(window);

        let mut started = false;
        while let Ok(ask) = asked.try_recv() {
            started |= matches!(ask, Ask::StartChat(_));
        }
        assert!(started, "the chat starts at once");
        window.update(|_, cx| {
            let bench = bench.read(cx);
            assert!(bench.overlays.palette.is_none(), "no palette opens first");
        });
    }
}
