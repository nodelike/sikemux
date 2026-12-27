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
use std::path::Path;
use std::time::Duration;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::WindowExt;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, point, px, App, ClickEvent, ClipboardItem, Context, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, Point, SharedString, StatefulInteractiveElement, Styled,
    WeakEntity, Window, WindowControlArea,
};
use sikemux_view::layout::{Pane, PaneKind, Tab as LayoutTab};

use crate::agents::menu::AgentMenu;
use crate::icons::Icon;
use crate::theme::{Tokens, SPACE_1, SPACE_2, SPACE_2H, SPACE_4, TEXT_3XS, TEXT_XS};
use crate::toast;
use crate::ui::{self, Clicks, IconButton};
use crate::workbench::{Strip, StripRef, Workbench};

/// Where the bar's row starts: one pane gap down, the same room as the panes leave under it.
fn row_top() -> f32 {
    crate::theme::gap()
}

/// The bar across the window's top: the window buttons and the chips on one row. It ends where
/// they do, so the gap under it is the panes' own gap.
pub fn bar_height() -> f32 {
    row_top() + crate::ui::tab_height()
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
    let top = row_top() + (crate::ui::tab_height() - WINDOW_BUTTON_SIZE) / 2.;
    point(px(16.), px(top))
}

#[cfg(target_os = "macos")]
thread_local! {
    static WINDOW_BUTTONS: std::cell::RefCell<
        std::collections::HashMap<gpui_kit::WindowId, Point<Pixels>>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(target_os = "macos")]
fn keep_window_buttons_level(window: &Window) {
    let id = window.window_handle().window_id();
    let at = window_buttons_at();
    let moved = WINDOW_BUTTONS.with(|placed| placed.borrow_mut().insert(id, at) != Some(at));
    if moved {
        window.set_traffic_light_position(at);
    }
}

pub(crate) fn forget_window_buttons(window_id: gpui_kit::WindowId) {
    #[cfg(target_os = "macos")]
    WINDOW_BUTTONS.with(|placed| {
        placed.borrow_mut().remove(&window_id);
    });
    #[cfg(not(target_os = "macos"))]
    let _ = window_id;
}

/// How wide the window is, in points, before the overload chip keeps its words.
const ROOMY_BAR: f32 = 1360.;

/// The tabs of `strip` in `layout`, which may be any host's.
pub(crate) fn strip_layout<'a>(layout: &'a Layout, strip: &Strip) -> Option<&'a ProjectLayout> {
    match strip {
        Strip::Project(id) => layout.projects.get(id),
        Strip::Terminals => Some(&layout.terminals),
    }
}

/// The bar: the window buttons, the way back and forward, open space that moves the window, then
/// the chips. It holds no tabs: the rail, the switcher and splits go between chats.
pub fn bar(bench: &Workbench, window: &Window, cx: &mut Context<Workbench>) -> impl IntoElement {
    #[cfg(target_os = "macos")]
    keep_window_buttons_level(window);
    let roomy = window.viewport_size().width >= px(ROOMY_BAR);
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
                .pt(px(row_top()))
                .child(window_grip())
                .when(cfg!(target_os = "macos"), |bar| {
                    bar.child(div().w(px(80.)).flex_none())
                })
                .child(div().occlude().child(crate::visits::arrows(bench, cx)))
                .children(crate::fronts::scope_pill(bench, cx))
                .child(div().flex_1())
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
                        .children(crate::process_share::chip(bench, roomy, cx))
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

/// A terminal's icon and colour on `place`: SSH terminals show a server, failed ones are red.
pub(crate) fn terminal_mark(
    bench: &Workbench,
    place: &crate::hosts::Place,
    session: sikemux_wire::protocol::SessionId,
    t: &Tokens,
) -> (Icon, Hsla) {
    match bench.session_at(place, session) {
        Some(session) if session.ssh_alias.is_some() => (Icon::Server, t.ssh),
        Some(session) if crate::terminal::process_failed(session) => (Icon::Terminal, t.danger),
        _ => (
            crate::pane_kind::of(PaneKind::Terminal).icon,
            crate::pane_kind::tint(PaneKind::Terminal, t),
        ),
    }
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

/// What right-clicking a tab offers, wherever it is listed: an agent's menu for an
/// agent's tab, else the tab's own. It is made when the menu opens, since a rail lists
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
                t!("Move Focused Pane Out of the Split")
            })
            .on_click(on_bench(&bench, move |bench, _| {
                bench.separate_pane(&strip, &tab, &view)
            })),
        )
    }
}

/// What right-clicking a tab that is no agent's offers.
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
        Some((PaneKind::Terminal, target)) => bench.session(target).map_or_else(
            || t!("Terminal").into(),
            |session| crate::terminal::name_of(session).into(),
        ),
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

    /// Brings forward the tab `by` places from the one in front, going round its project's tabs.
    pub(crate) fn step_tab(&self, by: isize) {
        let (Some(strip), Some(front)) = (self.strip(), self.tab()) else {
            return;
        };
        let tabs = self.tabs(&strip);
        let Some(at) = tabs.iter().position(|tab| tab.id == front.id) else {
            return;
        };
        let to = (at as isize + by).rem_euclid(tabs.len() as isize) as usize;
        if let Some(tab) = tabs.get(to) {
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
        if self
            .local_front
            .terminals_in_front
            .unwrap_or(layout.terminals_in_front)
        {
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
        let active = self
            .local_front
            .active_tabs
            .get(strip)
            .map(String::as_str)
            .filter(|id| tabs.iter().any(|tab| tab.id == *id && !self.closing(id)))
            .or(layout.active.as_deref())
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

/// The agents whose chats the tab shows, one for each of its splits that holds one.
pub fn chats(tab: &LayoutTab) -> impl Iterator<Item = &String> {
    crate::panes::views(&tab.pane)
        .filter(|view| view.kind == PaneKind::Agent)
        .map(|view| view.target)
}

/// What the tab's first view of `kind` shows, among its splits.
pub fn shows(tab: &LayoutTab, kind: PaneKind) -> Option<&String> {
    crate::panes::views(&tab.pane)
        .find(|view| view.kind == kind)
        .map(|view| view.target)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn tabs_sit_one_pane_gap_from_the_top_and_from_the_panes() {
        for (density, gap) in [(0.85, 6.), (1., 10.), (1.15, 14.)] {
            crate::theme::wear_spacing(density, gap);
            let under_tabs = bar_height() - (row_top() + crate::ui::tab_height());
            assert_eq!(row_top(), crate::theme::gap());
            assert_eq!(
                under_tabs + crate::skeleton::room_beside_bar(),
                crate::theme::gap()
            );
            let buttons_middle = window_buttons_at().y.as_f32() + WINDOW_BUTTON_SIZE / 2.;
            assert_eq!(buttons_middle, row_top() + crate::ui::tab_height() / 2.);
        }
    }

    use gpui::{size, Entity, TestAppContext, VisualTestContext};
    use gpui_kit::AppContext as _;
    use serde_json::json;
    use sikemux_view::device::DeviceView;
    use tokio::sync::mpsc;

    use crate::core::{Ask, Link, Update};
    use crate::hosts::Place;

    fn settle(window: &mut VisualTestContext) {
        for _ in 0..3 {
            window.update(|window, _| window.refresh());
            window.run_until_parked();
        }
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
            asks: asks.into(),
        };
        (link, updates, asked)
    }

    pub(crate) fn view_with_project() -> DeviceView {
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
            org_creation: Default::default(),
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
