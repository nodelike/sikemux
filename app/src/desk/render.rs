//! Desk pane chrome, page viewport, ribbons, and auxiliary desk views.

use std::collections::HashMap;
use std::path::Path;

use gpui_kit::component::button::{Button as KitButton, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, Entity, ExternalPaths, FocusHandle, Focusable,
    FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window,
};
use gpui_native_view::native_view;
use sikemux_browser::find::Step;
use sikemux_browser::ProjectedTab;
use sikemux_pages::page_id_of;
use sikemux_view::layout::{Pane, PaneKind};
use sikemux_view::runs::RunStatus;

use super::address;
use super::artifact_bar;
use super::dialog;
use super::find;
use super::login;
use super::tabs::{
    frame, pill, pill_with_options, tab_menu, tab_pin_button, tab_row, tab_strip, ArtifactTabMenu,
    DeskTab,
};
use super::versions;
use super::width;
use super::{DeskItem, DeskKind, DisplayedPage, Page, BLIND_FILL_BADGE_TTL, PAGE_TAB, SIM_TAB};
use crate::icons::Icon;
use crate::theme::{
    radius_2, radius_3, radius_4, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, TEXT_SM, TEXT_XS,
};
use crate::ui::find_bar::{FindNext, FindPrevious};
use crate::ui::{self, Clicks, IconButton};
use crate::workbench::Workbench;

fn snip_toggle(bench: &Workbench, agent: &str, cx: &Context<Workbench>) -> IconButton {
    let label = match crate::keymap::hint(crate::workbench::actions::Snip::ID, cx) {
        Some(keys) => t!("Snip to chat {keys}", keys = keys),
        None => t!("Snip to chat").to_owned(),
    };
    let agent = agent.to_owned();
    IconButton::new("desk-snip", Icon::Snip, label)
        .glyph(13.)
        .pressed(bench.desks.read(cx).snipping(&agent))
        .on_click(cx.listener(move |bench, _, _, cx| {
            crate::keymap::count(crate::workbench::actions::Snip::ID.name(), cx);
            bench.toggle_snip(&agent, cx)
        }))
}

/// What the address bar shows for a page: a local file as its path, a blank page as nothing.
pub(super) fn shown_address(tab: &sikemux_browser::BrowserTab) -> String {
    if let Some(path) = &tab.local_file {
        crate::ui::path::tilde(
            &path.to_string_lossy(),
            crate::ui::path::this_home().as_deref(),
        )
    } else if tab.url == sikemux_browser::BLANK_URL {
        String::new()
    } else {
        tab.url.clone()
    }
}

/// The page's address for the person's default browser: a local file as a file URL.
pub(super) fn external_address(tab: &sikemux_browser::BrowserTab) -> Option<String> {
    match &tab.local_file {
        Some(path) => url::Url::from_file_path(path).ok().map(String::from),
        None => (tab.url != sikemux_browser::BLANK_URL).then(|| tab.url.clone()),
    }
}

/// WebKit paints a blank page white, so the desk leaves it off and shows its own ground.
pub(super) fn idle_blank(tab: &sikemux_browser::BrowserTab) -> bool {
    tab.url == sikemux_browser::BLANK_URL && !tab.loading
}

fn loading_artifact(tab: &sikemux_browser::BrowserTab) -> bool {
    tab.loading && !tab.document_ready && tab.local_file.as_deref().and_then(page_id_of).is_some()
}

fn artifact_loading(focus: Option<&FocusHandle>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .when_some(focus, |el, focus| el.track_focus(focus))
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_2)
        .child(ui::working(18., t.text_tertiary))
        .child(
            ui::text(t!("Loading artifact…"), TEXT_XS, FontWeight::NORMAL)
                .text_color(t.text_tertiary),
        )
        .into_any_element()
}

pub(super) fn view_of(pane: &Pane, kind: PaneKind, target: &str) -> Option<String> {
    crate::panes::views(pane)
        .find(|view| view.kind == kind && view.target == target)
        .map(|view| view.id.clone())
}

/// A desk's head, its strip of tabs beside the kind switch, as tall as the Mac's.
pub(super) const HEAD: f32 = 34.;
/// The gap a pane keeps inside its cell, which the desk's edge keeps round the switch.
pub(super) const GAP: f32 = 5.;
/// The corner's box: its two buttons 2pt apart, a gap short of the head, each kind as far from
/// the box's edge on every side.
const KINDS: f32 = 2.;
const KIND_W: f32 = 24.;
const KIND_H: f32 = 21.;
const KIND_GAP: f32 = 2.;
pub(super) const SWITCH_H: f32 = HEAD - GAP;
const SWITCH_INSET: f32 = (SWITCH_H - KIND_H) / 2.;
pub(super) const SWITCH_W: f32 = KINDS * KIND_W + (KINDS - 1.) * KIND_GAP + 2. * SWITCH_INSET;
/// A desk tab's width, and the narrowest it gets before the strip scrolls.
pub(super) const PILL_W: f32 = 180.;
pub(super) const PILL_MIN: f32 = 120.;
/// The hover group of a desk tab, whose × shows while the pointer is on it.
pub(super) const DESK_PILL: &str = "desk-pill";

/// The speaker a page's tab shows while the page makes sound.
fn sounding(cx: &App) -> AnyElement {
    let speaker = ui::icon(Icon::Volume, 12.).text_color(Tokens::get(cx).accent);
    ui::gives_way(DESK_PILL, speaker).into_any_element()
}

/// A desk of another host, which this app does not show yet.
fn elsewhere(bench: &Workbench, host: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let name = bench.host_name(host);
    ui::pane(cx)
        .flex()
        .items_center()
        .justify_center()
        .child(ui::meta(t!("This runs on {name}", name = name), cx))
        .into_any_element()
}

/// Where the keys go in the agent's Work.
pub(crate) fn work_focus(bench: &Workbench, agent: &str, cx: &App) -> Option<FocusHandle> {
    let page = bench.desks.read(cx).work_pages.get(agent)?;
    Some(crate::work::focus_of(page, cx))
}

/// Where the keys go in the agent's desk while it shows a page, a mod, or its Work.
pub(crate) fn page_focus(bench: &Workbench, agent: &str, cx: &App) -> Option<FocusHandle> {
    let desks = bench.desks.read(cx);
    match bench.desk_kind(agent, cx) {
        DeskKind::Pages => desks
            .page(bench.window_id, agent)
            .map(|page| page.focus.clone()),
        DeskKind::Mods => desks
            .mod_shown(agent)
            .and_then(|id| bench.mod_panes.get(id))
            .map(|pane| pane.read(cx))
            .filter(|pane| pane.shows_on(agent))
            .map(crate::mod_pane::ModPane::focus_handle),
        DeskKind::Tasks => work_focus(bench, agent, cx),
        _ => None,
    }
}

pub fn pane(
    bench: &Workbench,
    drawn: crate::panes::DrawnTab<'_>,
    agent: &str,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    if let crate::hosts::Place::Account(host) = drawn.place {
        let desks = bench.desks.read(cx);
        if desks.mods_on(agent).next().is_none()
            && desks.terminals_on(agent).next().is_none()
            && !desks.has_tabs(agent)
        {
            return elsewhere(bench, host, cx);
        }
    }
    let local_desk = matches!(drawn.place, crate::hosts::Place::This);
    let kind = bench.desk_kind(agent, cx);
    let head = head(bench, drawn, agent, kind, cx);
    let shown = match kind {
        DeskKind::Simulator => simulator_desk(bench, agent, cx),
        DeskKind::Calls => calls_desk(bench, agent, cx),
        DeskKind::Tasks => tasks_desk(bench, agent, false, cx),
        DeskKind::Pages
        | DeskKind::Files
        | DeskKind::Terminals
        | DeskKind::Mods
        | DeskKind::Team => pages_desk(bench, drawn, agent, window, cx),
    };
    let drop_group = SharedString::from(format!("desk-drop-{agent}"));
    let content = div()
        .relative()
        .size_full()
        .min_w_0()
        .flex()
        .flex_col()
        .when(local_desk, |pane| {
            takes_file_drops(pane.group(drop_group.clone()), agent, cx)
        })
        .child(head)
        .child(shown)
        .when(local_desk && cx.has_active_drag(), |pane| {
            pane.child(drop_hint(drop_group, cx))
        });
    frame(bench, agent, kind, content, cx)
}

fn takes_file_drops(
    pane: gpui_kit::Div,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> gpui_kit::Div {
    let from_external = agent.to_owned();
    let from_tree = agent.to_owned();
    pane.on_drop(cx.listener(move |bench, dropped: &ExternalPaths, _, cx| {
        bench.open_dropped_files_on_desk(&from_external, dropped.paths().to_vec(), cx);
    }))
    .on_drop(
        cx.listener(move |bench, dropped: &crate::drag::DraggedPath, _, cx| {
            bench.open_dropped_files_on_desk(&from_tree, vec![dropped.path.clone()], cx);
        }),
    )
}

fn drop_hint(group: SharedString, cx: &App) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    // Uses `group_drag_over` on the desk pane rather than `drag_over` on a deferred overlay so
    // occluded composers inside the desk keep this hint hidden and paint their own drop target.
    div()
        .group("desk-drop-hint")
        .absolute()
        .inset_0()
        .pt(px(HEAD))
        .px(px(10.))
        .pb(px(10.))
        .invisible()
        .group_drag_over::<ExternalPaths>(group.clone(), |style| style.visible())
        .group_drag_over::<crate::drag::DraggedPath>(group, |style| style.visible())
        .child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .border(crate::theme::border())
                .border_dashed()
                .border_color(t.border_selected)
                .rounded(radius_4())
                .bg(Hsla {
                    a: 0.86,
                    ..t.surface_sunken
                })
                .child(
                    ui::text(
                        t!("Drop files to open on desk"),
                        TEXT_SM,
                        FontWeight::MEDIUM,
                    )
                    .text_color(t.text_primary),
                ),
        )
}

/// The desk's head: every tab on it in the order they came, the + that opens more, and the
/// button that shows the desk alone. Alone, the desk hides its chat's header, so the header's
/// terminal button stands here.
fn head(
    bench: &Workbench,
    drawn: crate::panes::DrawnTab<'_>,
    agent: &str,
    kind: DeskKind,
    cx: &mut Context<Workbench>,
) -> gpui_kit::Div {
    let desks = bench.desks.read(cx);
    let strip = desks.strips.get(agent).cloned();
    let projected: Vec<ProjectedTab> = desks.projected.get(agent).cloned().unwrap_or_default();
    let borrowed_to = desks.borrowed_to.clone();
    let front_item = desks.front_item(agent).cloned();
    let any_projected_active = projected.iter().any(|item| item.active_on_desk);
    let held: Vec<DeskItem> = desks.items.get(agent).cloned().unwrap_or_default();
    let simulator = cfg!(target_os = "macos")
        && (desks.holds_simulator(agent) || bench.sims.read(cx).holds(agent));
    let order: HashMap<String, usize> = (desks.order.get(agent).into_iter().flatten())
        .enumerate()
        .map(|(at, key)| (key.clone(), at))
        .collect();
    let arrival = |key: &str| order.get(key).copied().unwrap_or(usize::MAX);
    let front_item = front_item.as_ref();
    let lit = matches!(
        kind,
        DeskKind::Pages | DeskKind::Files | DeskKind::Terminals | DeskKind::Mods | DeskKind::Team
    );
    let root = bench.agent_by_id(agent).and_then(|row| {
        bench
            .projects()
            .iter()
            .find(|project| project.id == row.project)
            .map(|project| project.path.clone())
    });
    let acting = bench
        .agent_by_id(agent)
        .map(|row| (crate::theme::brand(&row.provider, cx), row));
    ui::forget_spots(|| format!("desk-page-{agent}-"));
    ui::forget_spots(|| format!("desk-item-{agent}-"));
    ui::forget_spots(|| format!("desk-close-{agent}-"));
    let mut tabs: Vec<(usize, bool, AnyElement)> = Vec::new();
    let pages = strip
        .as_deref()
        .map_or(&[][..], |strip| strip.tabs.as_slice());
    let narrowed = bench.narrowed_on(agent);
    let in_ask = |page: &sikemux_browser::BrowserTab| {
        narrowed.is_none_or(|ask| page.active || ask.pages.iter().any(|it| it.id == page.id))
    };
    for page in pages.iter().filter(|page| in_ask(page)) {
        let base_label = if !page.title.is_empty() {
            page.title.clone()
        } else if page.url == sikemux_browser::BLANK_URL {
            t!("New tab").to_owned()
        } else {
            page.url.clone()
        };
        let borrowed_target = borrowed_to.get(&page.id);
        let label = match borrowed_target {
            Some(target) => match bench.agent_handle(target) {
                Some(name) => t!(
                    "{title} · with @{target}",
                    title = base_label,
                    target = name
                ),
                None => t!("{title} · borrowed", title = base_label),
            },
            None => base_label,
        };
        let shown = lit && !any_projected_active && page.active && front_item.is_none();
        let artifact_id = page.local_file.as_deref().and_then(page_id_of);
        let is_artifact = page.is_artifact();
        let is_preview = is_artifact && !page.pinned;
        let (switch_agent, switch_tab, switch_title) =
            (agent.to_owned(), page.id.clone(), label.clone());
        let (close_agent, close_tab) = (agent.to_owned(), page.id.clone());
        let favicon = page
            .favicon
            .as_deref()
            .and_then(|icon| bench.desks.read(cx).favicon(icon));
        let t = Tokens::get(cx);
        let mark_ink = if shown {
            t.text_secondary
        } else {
            t.text_tertiary
        };
        let mark = match favicon {
            _ if page.loading => Spinner::new()
                .with_size(px(13.))
                .color(t.text_tertiary)
                .into_any_element(),
            _ if is_artifact && page.pinned => ui::icon(Icon::Pin, 11.5)
                .text_color(mark_ink)
                .flex_none()
                .into_any_element(),
            None if is_artifact || page.local_file.is_some() => ui::icon(Icon::Presentation, 12.5)
                .text_color(mark_ink)
                .flex_none()
                .into_any_element(),
            favicon => ui::favicon(favicon, 13., cx),
        };
        let mark = if borrowed_target.is_some() {
            div()
                .flex_none()
                .opacity(0.55)
                .child(mark)
                .into_any_element()
        } else {
            mark
        };
        let at_work = acting
            .as_ref()
            .filter(|_| tab_shows_agent_driving(page))
            .map(|(tint, row)| (*tint, row.mark(16., cx)));
        let pin_action = is_artifact.then(|| {
            let (pin_agent, pin_tab, pin_title) =
                (agent.to_owned(), page.id.clone(), label.clone());
            let next_pinned = !page.pinned;
            let pin_id = SharedString::from(format!("desk-tab-{}-pin", page.id));
            let pin_icon = if page.pinned { Icon::PinOff } else { Icon::Pin };
            let pin_tip = if page.pinned {
                t!("Unpin tab")
            } else {
                t!("Pin tab")
            };
            tab_pin_button(
                pin_id,
                pin_icon,
                pin_tip,
                cx.listener(move |bench, _, _, cx| {
                    bench.set_tab_pinned(&pin_agent, &pin_tab, &pin_title, next_pinned, cx);
                }),
                cx,
            )
            .into_any_element()
        });
        let tab_tip = if is_preview {
            Some(t!("{title} · preview, double-click to pin", title = label))
        } else {
            None
        };
        let artifact_menu = is_artifact.then(|| ArtifactTabMenu {
            page_id: artifact_id.map(str::to_owned),
            title: label.clone(),
            pinned: page.pinned,
            local_file: page.local_file.clone(),
        });
        let tab = pill_with_options(
            SharedString::from(format!("desk-tab-{}", page.id)),
            mark,
            label,
            shown,
            is_preview,
            at_work,
            pin_action,
            ui::spot(|| format!("desk-close-{agent}-{}", page.title)),
            cx.listener(move |bench, _, _, cx| {
                bench.with_engine(cx, |engine| {
                    engine.close_tab_by_person(&close_agent, &close_tab)
                })
            }),
            cx,
        )
        .when(page.playing_audio, |tab| tab.child(sounding(cx)))
        .when_some(tab_tip, |tab, tip| tab.tooltip(ui::tooltip(tip)))
        .children(ui::spot(|| format!("desk-page-{agent}-{}", page.title)))
        .clicks(
            cx.listener(move |bench, event: &gpui_kit::ClickEvent, _, cx| {
                bench.desks.update(cx, |desks, cx| {
                    desks.cancel_opening_artifact(&switch_agent, cx);
                    desks.turn_to_pages(&switch_agent, cx);
                });
                if event.click_count() >= 2 && is_preview {
                    bench.set_tab_pinned(&switch_agent, &switch_tab, &switch_title, true, cx);
                }
                bench.with_engine(cx, |engine| engine.switch_tab(&switch_agent, &switch_tab));
            }),
        )
        .context_menu(ui::menu(tab_menu(
            cx.weak_entity(),
            agent,
            DeskTab::Page {
                id: page.id.clone(),
                url: page.url.clone(),
                artifact: artifact_menu,
            },
            None,
        )));
        let arrived = arrival(&format!("{PAGE_TAB}{}", page.id));
        tabs.push((arrived, shown, tab.into_any_element()));
    }
    for projected_item in &projected {
        let page = &projected_item.tab;
        let owner = &projected_item.owner_agent_id;
        let label = if !page.title.is_empty() {
            page.title.clone()
        } else if page.url == sikemux_browser::BLANK_URL {
            t!("New tab").to_owned()
        } else {
            page.url.clone()
        };
        let shown = lit && projected_item.active_on_desk && front_item.is_none();
        let mark = desk_agent_mark(bench, owner, 13., cx);
        let (switch_agent, switch_tab) = (agent.to_owned(), page.id.clone());
        let (close_owner, close_tab) = (owner.clone(), page.id.clone());
        let tooltip_text = handover_tooltip(bench.agent_handle(owner).as_deref());
        let tab = pill(
            SharedString::from(format!("desk-projected-{}", page.id)),
            mark,
            label.clone(),
            shown,
            None,
            ui::spot(|| format!("desk-close-{agent}-{}", page.title)),
            cx.listener(move |bench, _, _, cx| {
                bench.with_engine(cx, |engine| {
                    engine.close_tab_by_person(&close_owner, &close_tab)
                })
            }),
            cx,
        )
        .when(page.playing_audio, |tab| tab.child(sounding(cx)))
        .tooltip(ui::tooltip(tooltip_text))
        .clicks(cx.listener(move |bench, _, _, cx| {
            bench.desks.update(cx, |desks, cx| {
                desks.cancel_opening_artifact(&switch_agent, cx);
                desks.turn_to_pages(&switch_agent, cx);
            });
            bench.with_engine(cx, |engine| engine.switch_tab(&switch_agent, &switch_tab));
        }))
        .context_menu(ui::menu(tab_menu(
            cx.weak_entity(),
            agent,
            DeskTab::Projected {
                owner: owner.clone(),
                id: page.id.clone(),
                url: page.url.clone(),
            },
            None,
        )));
        let arrived = arrival(&format!("{PAGE_TAB}{}", page.id));
        tabs.push((arrived, shown, tab.into_any_element()));
    }
    let item_in_ask = |item: &DeskItem| match (item, narrowed) {
        (DeskItem::File(path), Some(ask)) => {
            front_item.is_some_and(|front| front.same(item))
                || ask.files.iter().any(|file| Path::new(file) == path)
        }
        _ => true,
    };
    for (index, item) in held
        .iter()
        .enumerate()
        .filter(|(_, item)| item_in_ask(item))
    {
        let shown = lit && front_item.is_some_and(|front| front.same(item));
        let (mark, label) = match item {
            DeskItem::File(path) => {
                let name = path.file_name().map_or_else(
                    || path.to_string_lossy().into_owned(),
                    |name| name.to_string_lossy().into_owned(),
                );
                (crate::files::file_glyph(&name, cx), name)
            }
            DeskItem::Terminal {
                place,
                session,
                title,
            } => {
                let (icon, tint) =
                    crate::tabs::terminal_mark(bench, place, *session, Tokens::get(cx));
                let shell = (bench
                    .desks
                    .read(cx)
                    .shells
                    .contains(&(place.clone(), *session)))
                .then(|| bench.session_at(place, *session))
                .flatten();
                let port = shell.and_then(|shell| bench.served_by(place, shell.id));
                let name = shell.map_or_else(|| title.clone(), crate::terminal::desk_name_of);
                let label = match port {
                    Some((port, _)) => format!("{name} :{port}"),
                    None => name,
                };
                (ui::picture(icon, 13., tint), label)
            }
            DeskItem::Mod(id) => {
                let info = bench.mod_info(id);
                let icon = crate::mods::icon_named(info.and_then(|info| info.icon.as_deref()));
                (
                    ui::picture(icon, 13., Tokens::get(cx).text_secondary),
                    info.map_or_else(|| id.clone(), |info| info.name.clone()),
                )
            }
            DeskItem::TeamThread(id) => crate::chat::team_thread::tab(bench, id, cx),
        };
        let (pick_agent, pick_item) = (agent.to_owned(), item.clone());
        let (close_agent, close_item) = (agent.to_owned(), item.clone());
        let tab = pill(
            SharedString::from(format!("desk-item-{agent}-{index}")),
            mark,
            label.clone(),
            shown,
            None,
            ui::spot(|| format!("desk-close-{agent}-{label}")),
            cx.listener(move |bench, _, _, cx| {
                bench.close_desk_item(&close_agent, close_item.clone(), cx);
                bench.parts.redraw_stage(cx);
                bench.parts.redraw(&bench.parts.agents, cx);
            }),
            cx,
        )
        .children(ui::spot(|| format!("desk-item-{agent}-{label}")))
        .clicks(cx.listener(move |bench, _, _, cx| {
            bench.desks.update(cx, |desks, cx| {
                desks.show_kind(&pick_agent, DeskKind::Pages, cx);
                desks.bring_front(&pick_agent, pick_item.clone(), cx)
            });
            bench.parts.redraw(&bench.parts.agents, cx);
        }))
        .context_menu(ui::menu(tab_menu(
            cx.weak_entity(),
            agent,
            DeskTab::Item(item.clone()),
            root.clone(),
        )));
        tabs.push((arrival(&item.key()), shown, tab.into_any_element()));
    }
    if simulator {
        let shown = kind == DeskKind::Simulator;
        let sims = bench.sims.read(cx);
        let label = sims
            .device_name(agent)
            .map_or_else(|| t!("Simulator").to_owned(), str::to_owned);
        let at_work = acting
            .as_ref()
            .filter(|_| sims.acting(agent))
            .map(|(tint, row)| (*tint, row.mark(16., cx)));
        let (show_agent, close_agent) = (agent.to_owned(), agent.to_owned());
        let tab = pill(
            SharedString::from(format!("desk-simulator-{agent}")),
            ui::picture(Icon::Phone, 13., Tokens::get(cx).text_secondary),
            label,
            shown,
            at_work,
            None,
            cx.listener(move |bench, _, _, cx| {
                bench.close_simulator(&close_agent, cx);
                bench.parts.redraw_stage(cx);
            }),
            cx,
        )
        .clicks(cx.listener(move |bench, _, _, cx| bench.show_simulator(&show_agent, cx)))
        .context_menu(ui::menu(tab_menu(
            cx.weak_entity(),
            agent,
            DeskTab::Simulator,
            None,
        )));
        tabs.push((arrival(SIM_TAB), shown, tab.into_any_element()));
    }
    sikemux_base::sort::by_key(&mut tabs, |(arrived, ..)| *arrived);
    let front = tabs.iter().position(|(_, shown, _)| *shown);
    let row = (tabs.into_iter()).fold(tab_row(bench, agent, cx), |row, (.., tab)| row.child(tab));
    let has_switch = !bench.is_child_agent(agent);
    let alone = shown_alone(bench, drawn.tab, agent);
    let runs_here = alone
        && bench.agent_by_id(agent).is_some_and(|row| {
            (bench.project_by_id(drawn.place, &row.project))
                .is_some_and(|project| bench.runs_processes_of(drawn.place, project))
        });
    let terminal = runs_here.then(|| {
        let button = terminal_button("desk-terminal", bench, agent, cx);
        div()
            .flex_none()
            .pr(SPACE_0)
            .child(button.glyph(13.).width(24.).height(24.))
    });
    div()
        .w_full()
        .min_w_0()
        .h(px(HEAD))
        .flex_none()
        .flex()
        .items_center()
        .when(has_switch, |bar| bar.pl(px(SWITCH_W + GAP - 1.)))
        .pr(SPACE_1H)
        .child(tab_strip(bench, agent, row, front, cx))
        .child(div().flex_none().pl(SPACE_1).child(add_menu(agent, cx)))
        .child(div().flex_1().min_w(SPACE_1))
        .children(terminal)
        .child(alone_toggle(alone, agent, cx))
}

/// What a desk's + opens on it, and its list while the desk is empty.
#[derive(Clone, Copy, PartialEq)]
enum Opening {
    Browser,
    File,
    Terminal,
    Simulator,
    Pages,
}

impl Opening {
    fn all() -> impl Iterator<Item = Opening> {
        [
            Opening::Browser,
            Opening::File,
            Opening::Terminal,
            Opening::Simulator,
            Opening::Pages,
        ]
        .into_iter()
        .filter(|opening| cfg!(target_os = "macos") || *opening != Opening::Simulator)
    }

    fn icon(self) -> Icon {
        match self {
            Opening::Browser => Icon::Globe,
            Opening::File => Icon::File,
            Opening::Terminal => Icon::Terminal,
            Opening::Simulator => Icon::Phone,
            Opening::Pages => Icon::Library,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Opening::Browser => t!("Browser"),
            Opening::File => t!("File"),
            Opening::Terminal => t!("Terminal"),
            Opening::Simulator => t!("Simulator"),
            Opening::Pages => t!("Library"),
        }
    }

    /// The command whose shortcut opens the same on the desk in front.
    fn command(self) -> Option<crate::workbench::actions::CommandId> {
        match self {
            Opening::Browser => Some(crate::workbench::actions::NewPage::ID),
            Opening::File => Some(crate::workbench::actions::OpenFile::ID),
            Opening::Terminal => Some(crate::workbench::actions::NewTerminal::ID),
            Opening::Simulator | Opening::Pages => None,
        }
    }

    fn keys(self, cx: &App) -> Option<SharedString> {
        crate::keymap::hint(self.command()?, cx)
    }

    fn open(
        self,
        bench: &mut Workbench,
        agent: &str,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        if let Some(command) = self.command() {
            crate::keymap::count(command.name(), cx);
        }
        match self {
            Opening::Browser => {
                bench
                    .desks
                    .update(cx, |desks, cx| desks.turn_to_pages(agent, cx));
                bench.new_page(agent, cx);
            }
            Opening::File => bench.find_for_desk(agent, window, cx),
            Opening::Terminal => bench.open_desk_shell(agent, cx),
            Opening::Simulator => bench.show_simulator(agent, cx),
            Opening::Pages => bench.open_rail_on(sikemux_view::prefs::TabRailPage::Pages, cx),
        }
        bench.parts.redraw_stage(cx);
    }
}

/// The + at the end of a desk's tabs, listing what can be opened on it.
fn add_menu(agent: &str, cx: &Context<Workbench>) -> impl IntoElement {
    let (bench, agent) = (cx.weak_entity(), agent.to_owned());
    ui::menu_button(
        "desk-add",
        gpui_kit::Anchor::TopLeft,
        IconButton::new("desk-add-button", Icon::Plus, t!("Open on this desk"))
            .glyph(13.)
            .width(24.)
            .height(24.),
        move |popup, _, cx| {
            let Some(workbench) = bench.upgrade() else {
                return popup;
            };
            let workbench = workbench.read(cx);
            let here = workbench.place() == crate::hosts::Place::This;
            let folder = workbench.watched.project.as_deref();
            let runs = folder.is_some_and(|folder| crate::tasks::offered(workbench, folder));
            let openings = Opening::all()
                .filter(|opening| here || matches!(opening, Opening::Browser | Opening::Terminal));
            let popup = openings.fold(popup, |popup, opening| {
                let (bench, agent) = (bench.clone(), agent.clone());
                popup.item(
                    ui::MenuRow::new(opening.label())
                        .icon(opening.icon())
                        .when_some(opening.keys(cx), |row, keys| row.hint(keys))
                        .item(cx)
                        .on_click(move |_, window, cx| {
                            let _ = bench
                                .update(cx, |bench, cx| opening.open(bench, &agent, window, cx));
                        }),
                )
            });
            if !runs {
                return popup;
            }
            commands(&bench, workbench, &agent, popup.separator(), cx)
        },
    )
}

/// The project's own commands, then adding one. A click starts a command, or shows the terminal
/// of one that already runs.
fn commands(
    bench: &WeakEntity<Workbench>,
    shown: &Workbench,
    agent: &str,
    popup: PopupMenu,
    cx: &App,
) -> PopupMenu {
    let folder = shown.watched.project.as_deref().unwrap_or_default();
    let runs = &shown.feeds.in_front().runs;
    let popup = popup.item(ui::menu_label(t!("Commands")));
    let popup = crate::tasks::own(shown, folder).fold(popup, |popup, task| {
        let (bench, agent, id) = (bench.clone(), agent.to_owned(), task.id.clone());
        let run = crate::tasks::run_of(runs, folder, task);
        let running = run.map(|listed| listed.run.execution_id.clone());
        let tone = run.map(|listed| match listed.run.status {
            RunStatus::Running => ui::Tone::Ok,
            _ => ui::Tone::Pending,
        });
        popup.item(
            ui::MenuRow::new(task.label.clone())
                .icon(Icon::Run)
                .when_some(tone, |row, tone| row.tail(move |cx| ui::dot(tone, cx)))
                .item(cx)
                .on_click(move |_, _, cx| {
                    let _ = bench.update(cx, |bench, cx| match &running {
                        Some(run) => bench.show_run_on_desk(run.clone(), &agent, cx),
                        None => bench.start_task_on_desk(&id, &agent, cx),
                    });
                }),
        )
    });
    let bench = bench.clone();
    popup.item(
        ui::MenuRow::new(t!("Add a command…"))
            .icon(Icon::Plus)
            .item(cx)
            .on_click(move |_, window, cx| {
                let _ = bench.update(cx, |bench, cx| bench.add_task(window, cx));
            }),
    )
}

/// Whether `agent`'s desk fills `tab`, its chat out of sight.
fn shown_alone(bench: &Workbench, tab: &sikemux_view::layout::Tab, agent: &str) -> bool {
    crate::panes::views(&tab.pane)
        .find(|view| view.kind == PaneKind::Desk && view.target == agent)
        .is_some_and(|desk| bench.panes.zoomed.as_deref() == Some(desk.id.as_str()))
}

/// The button that opens a terminal on `agent`'s desk, as ⌘T does for the chat in front, the
/// one whose button names those keys.
pub(crate) fn terminal_button(
    id: &'static str,
    bench: &Workbench,
    agent: &str,
    cx: &Context<Workbench>,
) -> IconButton {
    use crate::workbench::actions::NewTerminal;
    let keys = (bench.chat_for_new_terminal().as_deref() == Some(agent))
        .then(|| crate::keymap::hint(NewTerminal::ID, cx))
        .flatten();
    let label = match keys {
        Some(keys) => t!("New terminal on the desk {keys}", keys = keys),
        None => t!("New terminal on the desk").to_owned(),
    };
    let agent = agent.to_owned();
    IconButton::new(id, Icon::Terminal, label).on_click(cx.listener(move |bench, _, _, cx| {
        crate::keymap::count(NewTerminal::ID.name(), cx);
        bench.open_desk_shell(&agent, cx);
    }))
}

/// The button that shows the desk alone, filling its tab, or brings its agent back beside it,
/// as ⌘K does.
fn alone_toggle(alone: bool, agent: &str, cx: &Context<Workbench>) -> IconButton {
    use crate::workbench::actions::DeskAlone;
    let label = match crate::keymap::hint(DeskAlone::ID, cx) {
        Some(keys) => t!("Show desk alone {keys}", keys = keys),
        None => t!("Show desk alone").to_owned(),
    };
    let agent = agent.to_owned();
    IconButton::new("desk-alone", Icon::Resize, label)
        .glyph(12.)
        .pressed(alone)
        .on_click(cx.listener(move |bench, _, _, cx| {
            crate::keymap::count(DeskAlone::ID.name(), cx);
            bench.toggle_desk_alone_of(&agent, cx);
        }))
}

/// The row under a desk's head: the page's address, a simulator's controls, the calls' own
/// tabs or the tasks' counts.
fn second_row(cx: &App) -> gpui_kit::Div {
    div()
        .h(px(38.))
        .flex_none()
        .flex()
        .items_center()
        .gap(SPACE_0)
        .px(SPACE_1H)
        .py(SPACE_1)
        .border_b(crate::theme::border())
        .border_color(Tokens::get(cx).border)
}

/// A subtle pill in the browser toolbar whenever the host recently blind-filled or blind-uploaded
/// from Vault on this agent's desk.
fn blind_fill_pill(
    bench: &Workbench,
    agent: &str,
    front: Option<&sikemux_browser::BrowserTab>,
    cx: &App,
) -> Option<AnyElement> {
    let desks = bench.desks.read(cx);
    let badge = desks.blind_fills.get(agent)?;
    if badge.at.elapsed() >= BLIND_FILL_BADGE_TTL {
        return None;
    }
    if !badge.domain.is_empty() {
        if let Some(tab_host) = front
            .and_then(|tab| url::Url::parse(&tab.url).ok())
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        {
            let target = badge.domain.to_ascii_lowercase();
            if tab_host != target && !tab_host.ends_with(&format!(".{target}")) {
                return None;
            }
        }
    }
    let t = Tokens::get(cx);
    let label = if badge.upload {
        t!("Blind-uploaded · hidden from agents")
    } else {
        t!("Blind-filled · hidden from agents")
    };
    let tip = format!("{label} ({})", badge.label);
    Some(
        div()
            .id(SharedString::from(format!("blind-fill-pill-{agent}")))
            .flex_none()
            .h(px(22.))
            .px(SPACE_2)
            .flex()
            .items_center()
            .gap(SPACE_1)
            .rounded(px(11.))
            .bg(t.warn.opacity(0.12))
            .border(crate::theme::border())
            .border_color(t.warn.opacity(0.32))
            .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.warn)
            .tooltip(ui::tooltip(tip))
            .child(ui::icon(Icon::ShieldCheck, 12.).text_color(t.warn))
            .child(label)
            .into_any_element(),
    )
}

fn handoff_pill(
    bench: &Workbench,
    agent: &str,
    is_projected: bool,
    front: Option<&sikemux_browser::BrowserTab>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    if is_projected {
        return None;
    }
    let tab = front?;
    if tab.local_file.is_some() || tab.url.is_empty() || tab.url == sikemux_browser::BLANK_URL {
        return None;
    }
    let t = Tokens::get(cx);
    if tab.person_locked {
        let owner = agent.to_owned();
        let tab_id = tab.id.clone();
        let label = match bench.agent_handle(agent) {
            Some(who) => t!("Hand to @{who}", who = who),
            None => t!("Hand to agent").to_owned(),
        };
        let tip = t!("Release your hold on this tab so the agent can drive it");
        return Some(
            div()
                .id(SharedString::from(format!("handoff-pill-{}", tab.id)))
                .flex_none()
                .h(px(22.))
                .px(SPACE_2)
                .flex()
                .items_center()
                .gap(SPACE_1)
                .rounded(px(11.))
                .bg(t.accent.opacity(0.12))
                .hover(|s| s.bg(t.accent.opacity(0.22)))
                .border(crate::theme::border())
                .border_color(t.accent.opacity(0.32))
                .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.accent)
                .tooltip(ui::tooltip(tip))
                .clicks(cx.listener(move |bench, _, _, cx| {
                    bench.hand_tab_to_agent(&owner, &tab_id, cx);
                }))
                .child(ui::icon(Icon::HandOff, 12.).text_color(t.accent))
                .child(label)
                .into_any_element(),
        );
    }
    let handoff = tab.handoff.as_ref()?;
    let from_who = handoff
        .from_label
        .clone()
        .or_else(|| {
            bench
                .agent_handle(&handoff.from_agent_id)
                .map(|who| format!("@{who}"))
        })
        .unwrap_or_else(|| t!("an agent").to_owned());
    let label = t!("From {who}", who = from_who.as_str());
    let tip = match handoff.note.as_deref() {
        Some(note) if !note.is_empty() => format!("{label}: {note}"),
        _ => t!("Handed over from {who}", who = from_who.as_str()),
    };
    Some(
        div()
            .id(SharedString::from(format!("handoff-from-{}", tab.id)))
            .flex_none()
            .h(px(22.))
            .px(SPACE_2)
            .flex()
            .items_center()
            .gap(SPACE_1)
            .rounded(px(11.))
            .bg(t.surface_raised)
            .border(crate::theme::border())
            .border_color(t.border)
            .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .tooltip(ui::tooltip(tip))
            .child(ui::icon(Icon::HandOff, 12.).text_color(t.text_tertiary))
            .child(label)
            .into_any_element(),
    )
}

/// The pages, files and terminals of a desk, the one in front under the address bar while it
/// is a page, or what can be opened while the desk holds nothing.
fn pages_desk(
    bench: &Workbench,
    drawn: crate::panes::DrawnTab<'_>,
    agent: &str,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let desks = bench.desks.read(cx);
    let front_item = desks.front_item(agent).cloned();
    let opening = desks.opening_artifacts.get(agent).cloned();
    let has_tabs = desks.has_tabs(agent);
    let projected_front = desks
        .displayed_page(agent)
        .and_then(|page| page.projected().cloned());
    let own_front = desks.displayed_page(agent).and_then(|page| match page {
        DisplayedPage::Own(tab) => Some(tab.clone()),
        DisplayedPage::Projected(_) => None,
    });
    let borrowed_target = own_front
        .as_ref()
        .and_then(|tab| desks.projected_to(&tab.id).map(str::to_owned));
    let front_owned = projected_front
        .as_ref()
        .map(|item| item.tab.clone())
        .or(own_front);
    let front = front_owned.as_ref();
    let front_owner = projected_front
        .as_ref()
        .map(|item| item.owner_agent_id.as_str())
        .unwrap_or(agent);
    if let Some(item) = front_item {
        let shown = match item {
            DeskItem::File(path) => crate::editor::pane(
                bench,
                &cx.entity(),
                drawn.place,
                &path.to_string_lossy(),
                drawn.in_front,
                window,
                cx,
            ),
            DeskItem::Terminal { place, session, .. } => crate::terminal::pane_for_desk(
                bench,
                &cx.entity(),
                &place,
                &session.to_string(),
                cx,
            ),
            DeskItem::Mod(id) => mod_pane(bench, agent, &id, cx),
            DeskItem::TeamThread(id) => crate::chat::team_thread::pane(bench, agent, &id, cx),
        };
        return div().flex_1().min_h_0().child(shown).into_any_element();
    }
    let no_pages = !has_tabs;
    if let crate::hosts::Place::Account(host) = drawn.place {
        if no_pages && opening.is_none() {
            return elsewhere(bench, host, cx);
        }
    }
    let artifact = opening
        .as_ref()
        .map(|pending| {
            let title = (bench.pages.page(&pending.id))
                .map(|page| page.title.clone())
                .or_else(|| pending.title.clone())
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| t!("Artifact").to_owned());
            (pending.id.clone(), title, None)
        })
        .or_else(|| {
            front.and_then(|tab| {
                let id = page_id_of(tab.local_file.as_deref()?)?;
                let title = (bench.pages.page(id))
                    .map(|page| page.title.clone())
                    .unwrap_or_else(|| tab.title.clone());
                let title = if title.is_empty() {
                    t!("Artifact").to_owned()
                } else {
                    title
                };
                Some((id.to_owned(), title, Some(tab.id.clone())))
            })
        });
    let older = artifact.as_ref().and_then(|(id, _, tab)| {
        let standing = bench.pages.standing(id).filter(|standing| standing.older)?;
        let shown = versions::Shown {
            agent: agent.to_owned(),
            id: id.clone(),
            tab: tab.clone()?,
        };
        Some((shown, standing, desks.bar_narrow(agent)))
    });
    let shown = opening
        .as_ref()
        .map(|pending| pending.id.clone())
        .or_else(|| bench.page_on_desk(agent, cx));
    let received_sender = shown
        .as_deref()
        .and_then(|page_id| bench.pages.page(page_id))
        .and_then(|page| page.from_teammate.clone())
        .map(|sender| (shown.clone().unwrap_or_default(), sender));
    let is_received_chat = received_sender
        .as_ref()
        .is_some_and(|(_, sender)| sender.kind == sikemux_calls::harness::ReceivedKind::Chat);
    let foot = shown
        .as_ref()
        .filter(|_| !is_received_chat && !bench.work_beside(agent, cx))
        .map(|_| page_foot(bench, agent, cx));
    if foot.is_none() {
        bench.with_engine(cx, |engine| {
            engine.set_foot(agent, None);
            Ok(())
        });
    }
    let asked = (shown.as_deref()).and_then(|page| bench.asked_about(page, agent, cx));
    let shown_front = front.filter(|_| opening.is_none());
    let is_projected = projected_front.is_some();
    let snip = (opening.is_none()).then(|| snip_toggle(bench, agent, cx));
    let external = shown_front.and_then(external_address);
    let bar = second_row(cx).map(|bar| match artifact {
        Some((id, title, tab_id)) => artifact_bar::populate(
            bar,
            bench,
            agent,
            artifact_bar::ArtifactBarInput {
                id,
                title,
                owner: front_owner.to_owned(),
                tab_id,
                asked_call_id: asked.map(|call| call.id),
                snip,
                external,
            },
            cx,
        ),
        None => navigation(
            bar,
            bench,
            agent,
            front_owner,
            is_projected,
            shown_front,
            window,
            cx,
        )
        .children(shown_front.map(|tab| width::chip(bench, front_owner, &tab.id, cx)))
        .children(handoff_pill(
            bench,
            front_owner,
            is_projected,
            shown_front,
            cx,
        ))
        .children(blind_fill_pill(bench, front_owner, shown_front, cx))
        .children(snip)
        .children(external.map(|address| {
            IconButton::new(
                "desk-open-external",
                Icon::ExternalLink,
                t!("Open in default browser"),
            )
            .glyph(13.)
            .on_click(move |_, _, cx| cx.open_url(&address))
        })),
    });
    let dialog = shown_front.filter(|tab| tab.dialog.is_some());
    let takeover = projected_front.as_ref().filter(|_| opening.is_none());
    let received = received_sender.as_ref().filter(|_| opening.is_none());
    let more = [
        dialog.is_some(),
        takeover.is_some(),
        older.is_some(),
        received.is_some(),
    ]
    .into_iter()
    .filter(|waiting| *waiting)
    .count()
    .saturating_sub(1);
    // The page is held until its dialog is answered, so that comes first. Who sent it can wait.
    let notice = if dialog.is_some() {
        dialog::banner(bench, front_owner, dialog, more, cx)
    } else if let Some(item) = takeover {
        Some(takeover_ribbon(bench, item, more, cx))
    } else if let Some((shown, standing, narrow)) = older {
        Some(versions::banner(shown, &standing, narrow, more, cx))
    } else {
        received.map(|(page_id, sender)| received_item_ribbon(bench, page_id, sender, cx))
    };
    let borrowed_view = match (
        opening.is_none() && !no_pages,
        borrowed_target.as_deref(),
        front,
        bench
            .desks
            .read(cx)
            .page(bench.window_id, agent)
            .map(|page| page.focus.clone()),
    ) {
        (true, Some(target_desk), Some(tab), Some(focus)) => {
            Some(borrowed_placeholder(bench, target_desk, tab, &focus, cx))
        }
        _ => None,
    };
    let page = bench.desks.read(cx).page(bench.window_id, agent);
    let show_bar = !no_pages || opening.is_some();
    let body = div()
        .flex_1()
        .min_h_0()
        .mx(px(1.))
        .mb(px(1.))
        .relative()
        .key_context("BrowserPage")
        .on_action(cx.listener({
            let agent = agent.to_owned();
            move |bench, _: &find::FindInPage, window, cx| bench.open_page_find(&agent, window, cx)
        }))
        .on_action(cx.listener({
            let agent = agent.to_owned();
            move |bench, _: &FindNext, _, cx| bench.find_on_page(&agent, Step::Next, cx)
        }))
        .on_action(cx.listener({
            let agent = agent.to_owned();
            move |bench, _: &FindPrevious, _, cx| bench.find_on_page(&agent, Step::Previous, cx)
        }))
        .when(opening.is_some(), |body| {
            body.child(artifact_loading(page.map(|page| &page.focus), cx))
        })
        .when(opening.is_none(), |body| {
            let live_body = |page: &Page| match front {
                Some(tab) if idle_blank(tab) => div()
                    .track_focus(&page.focus)
                    .size_full()
                    .into_any_element(),
                _ => {
                    let live = match front {
                        Some(tab) if loading_artifact(tab) => {
                            artifact_loading(Some(&page.focus), cx)
                        }
                        _ => native_view(
                            SharedString::from(format!("desk-page-{agent}")),
                            &page.surface,
                        )
                        .track_focus(&page.focus)
                        .size_full()
                        .into_any_element(),
                    };
                    match front.filter(|tab| width::shows_all(bench, front_owner, tab, cx)) {
                        Some(tab) => width::all(bench, front_owner, tab, live, cx),
                        None => live,
                    }
                }
            };
            body.map(|body| match borrowed_view {
                Some(placeholder) => body.child(placeholder),
                None => body.children(page.filter(|_| !no_pages).map(live_body)),
            })
            .when(no_pages, |body| body.child(on_this_desk(agent, cx)))
        })
        .children(foot)
        .children(find::bar(bench, agent, cx))
        .children(shown_front.and_then(|tab| login::popover(bench, tab, cx)))
        .children(address::overlay(bench, agent, cx));
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .when(show_bar, |content| content.child(bar))
        .children(notice)
        .child(body)
        .into_any_element()
}

pub(super) fn desk_agent_mark(
    bench: &Workbench,
    agent_id: &str,
    size: f32,
    cx: &App,
) -> AnyElement {
    match bench.agent_by_id(agent_id) {
        Some(row) if row.chief => ui::chief_mark(size),
        Some(row) => row.mark(size, cx),
        None => ui::icon(Icon::Agent, size)
            .text_color(Tokens::get(cx).text_tertiary)
            .flex_none()
            .into_any_element(),
    }
}

pub(super) fn handover_actor(handle: Option<&str>) -> String {
    match handle {
        Some(name) => format!("@{name}"),
        None => t!("an agent").to_owned(),
    }
}

pub(super) fn handover_tooltip(handle: Option<&str>) -> String {
    match handle {
        Some(who) => t!("Handed over by @{who}", who = who),
        None => t!("Handed over by an agent").to_owned(),
    }
}

/// How many notices wait behind the one shown, said beside its buttons.
pub(super) fn more_notices(more: usize, cx: &App) -> Option<impl IntoElement> {
    let label = match more {
        0 => return None,
        1 => t!("1 more notice").to_owned(),
        count => t!("{count} more notices", count = count),
    };
    Some(ui::meta(label, cx).flex_none())
}

/// Quiet inline attribution ribbon above an artifact or read-only chat snapshot sent by a teammate.
fn received_item_ribbon(
    bench: &Workbench,
    page_id: &str,
    sender: &sikemux_calls::harness::PageSender,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let face = crate::task_list::face(&sender.person, 18., &bench.asks, cx);
    let heading = match sender.project_name.as_deref().filter(|p| !p.is_empty()) {
        Some(project) => t!(
            "{who} sent this · {project}",
            who = sender.person.name,
            project = project
        ),
        None => t!("{who} sent this", who = sender.person.name),
    };
    let is_chat = sender.kind == sikemux_calls::harness::ReceivedKind::Chat;
    let continue_btn = is_chat.then(|| {
        let id = page_id.to_owned();
        ui::Button::new(
            "received-chat-continue",
            t!("Continue here"),
            ui::Variant::Primary,
        )
        .sized(24., 10., 11.5)
        .on_click(cx.listener(move |bench, _, _, cx| {
            bench.continue_received_chat(&id, cx);
        }))
    });
    let read_only = is_chat.then(|| {
        div()
            .flex_none()
            .h(px(20.))
            .px(px(6.))
            .rounded(crate::theme::radius_1())
            .border(crate::theme::border())
            .border_color(t.border_strong)
            .flex()
            .items_center()
            .text_size(crate::theme::ui_text(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .child(t!("Read only"))
    });
    div()
        .flex_none()
        .w_full()
        .px(px(12.))
        .py(px(8.))
        .bg(t.surface_raised)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(18.))
                        .rounded_full()
                        .overflow_hidden()
                        .flex_none()
                        .child(face),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(crate::theme::ui_text(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(heading),
                )
                .children(read_only)
                .child(div().flex_1())
                .children(continue_btn),
        )
        .children(sender.note.as_deref().map(|note| {
            div()
                .ml(px(26.))
                .pl(px(8.))
                .border_l(crate::theme::border())
                .border_color(t.border_strong)
                .text_size(crate::theme::ui_text(12.))
                .text_color(t.text_secondary)
                .child(note.to_owned())
        }))
        .into_any_element()
}

/// The slim bar over another agent's live tab: who handed it over and the two ways to hand it
/// back, or, for one only looked at, whose desk it is on and the way back there.
fn takeover_ribbon(
    bench: &Workbench,
    projected: &ProjectedTab,
    more: usize,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let owner = projected.owner_agent_id.clone();
    let tab_id = projected.tab.id.clone();
    let asked = bench.takeover_ask(&tab_id).is_some();
    let who = handover_actor(bench.agent_handle(&owner).as_deref());
    let profile = bench.non_default_profile_name(projected.tab.profile_id.as_deref());
    let whose = div()
        .flex_none()
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text_primary)
        .child(who);
    let quiet = |words: SharedString| div().flex_none().text_color(t.text_secondary).child(words);
    let dot = || div().flex_none().text_color(t.text_disabled).child("·");
    let words = div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .text_size(crate::theme::ui_text(12.))
        .child(desk_agent_mark(bench, &owner, 14., cx))
        .map(|row| match asked {
            true => row.child(whose).child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_secondary)
                    .child(t!("is waiting for you")),
            ),
            false => row
                .child(quiet(t!("Open on the desk of").into()))
                .child(whose),
        })
        .when_some(profile, |row, name| {
            row.child(dot()).child(quiet(name.into()))
        });
    let back = ui::Button::new(
        SharedString::from(format!("takeover-return-{tab_id}")),
        match asked {
            true => t!("Return unfinished"),
            false => t!("Return"),
        },
        ui::Variant::Ghost,
    )
    .sized(24., 8., 12.)
    .on_click({
        let (owner, tab_id) = (owner.clone(), tab_id.clone());
        cx.listener(move |bench, _, _, cx| match asked {
            true => bench.return_takeover_unfinished(&owner, &tab_id, cx),
            false => bench.return_borrowed_tab_here(&tab_id, cx),
        })
    });
    let done = asked.then(|| {
        ui::Button::new(
            SharedString::from(format!("takeover-done-{tab_id}")),
            t!("Done"),
            ui::Variant::Primary,
        )
        .icon(Icon::Check)
        .sized(24., 10., 12.)
        .on_click(cx.listener(move |bench, _, _, cx| {
            bench.finish_takeover(None, &owner, &tab_id, cx);
        }))
    });
    div()
        .h(px(36.))
        .flex_none()
        .w_full()
        .pl(px(12.))
        .pr(px(8.))
        .flex()
        .items_center()
        .justify_between()
        .gap(SPACE_2)
        .bg(t.surface_raised)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .child(words)
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .children(more_notices(more, cx))
                .child(back)
                .children(done),
        )
        .into_any_element()
}

/// Calm child-desk state while its live tab is projected onto another desk.
fn borrowed_placeholder(
    bench: &Workbench,
    target_desk: &str,
    tab: &sikemux_browser::BrowserTab,
    focus: &FocusHandle,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let target_name = bench.agent_handle(target_desk);
    let profile = bench.non_default_profile_name(tab.profile_id.as_deref());
    let heading = match &target_name {
        Some(target) => t!("Handed to @{target}", target = target),
        None => t!("Handed to another desk").to_owned(),
    };
    let detail = match (&target_name, profile) {
        (Some(target), Some(profile)) => t!(
            "Live on @{target}'s desk · {profile}",
            target = target,
            profile = profile
        ),
        (Some(target), None) => t!("Live on @{target}'s desk", target = target),
        (None, Some(profile)) => t!("Live on another desk · {profile}", profile = profile),
        (None, None) => t!("Live on another desk").to_owned(),
    };
    let tab_id = tab.id.clone();
    div()
        .track_focus(focus)
        .size_full()
        .px(px(24.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_2)
        .child(ui::icon(Icon::Hand, 18.).text_color(t.text_tertiary))
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .text_size(crate::theme::ui_text(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(desk_agent_mark(bench, target_desk, 14., cx))
                .child(heading),
        )
        .child(
            div()
                .text_size(crate::theme::ui_text(12.))
                .text_color(t.text_tertiary)
                .child(detail),
        )
        .child(
            div().mt(SPACE_1).child(
                ui::Button::new(
                    SharedString::from(format!("takeover-return-here-{}", tab.id)),
                    t!("Return here"),
                    ui::Variant::Outline,
                )
                .sized(28., 12., 12.5)
                .on_click(cx.listener(move |bench, _, _, cx| {
                    bench.return_borrowed_tab_here(&tab_id, cx);
                })),
            ),
        )
        .into_any_element()
}

/// Back, forward, reload and the address of the agent's tab in front, at the start of its bar.
#[allow(clippy::too_many_arguments)]
fn navigation(
    bar: gpui_kit::Div,
    bench: &Workbench,
    agent: &str,
    front_owner: &str,
    is_projected: bool,
    front: Option<&sikemux_browser::BrowserTab>,
    window: &Window,
    cx: &Context<Workbench>,
) -> gpui_kit::Div {
    let t = Tokens::get(cx).clone();
    let page = bench.desks.read(cx).page(bench.window_id, agent);
    let front_tab_id = front.map(|tab| tab.id.clone());
    let (back_owner, back_tab) = (front_owner.to_owned(), front_tab_id.clone());
    let (fwd_owner, fwd_tab) = (front_owner.to_owned(), front_tab_id.clone());
    let (reload_owner, reload_tab) = (front_owner.to_owned(), front_tab_id);
    bar.child(
        IconButton::new("desk-back", Icon::Chevron, t!("Back"))
            .glyph(11.)
            .turned(std::f32::consts::PI)
            .disabled(!front.is_some_and(|tab| tab.can_go_back))
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.with_engine(cx, |engine| match (is_projected, back_tab.as_deref()) {
                    (true, Some(tab_id)) => engine.history_tab(&back_owner, tab_id, -1),
                    _ => engine.history(&back_owner, -1),
                })
            })),
    )
    .child(
        IconButton::new("desk-forward", Icon::Chevron, t!("Forward"))
            .glyph(11.)
            .disabled(!front.is_some_and(|tab| tab.can_go_forward))
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.with_engine(cx, |engine| match (is_projected, fwd_tab.as_deref()) {
                    (true, Some(tab_id)) => engine.history_tab(&fwd_owner, tab_id, 1),
                    _ => engine.history(&fwd_owner, 1),
                })
            })),
    )
    .child(
        IconButton::new("desk-reload", Icon::Refresh, t!("Reload"))
            .glyph(12.)
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.with_engine(cx, |engine| match (is_projected, reload_tab.as_deref()) {
                    (true, Some(tab_id)) => engine.reload_tab_by_id(&reload_owner, tab_id),
                    _ => engine.reload(&reload_owner),
                })
            })),
    )
    .children(page.map(|page| {
        let floating = (bench.desks.read(cx).floating.as_ref())
            .is_some_and(|floating| floating.agent == agent);
        let focused = page.address.read(cx).focus_handle(cx).is_focused(window);
        div()
            .flex_1()
            .min_w_0()
            .h(px(26.))
            .ml(SPACE_1)
            .flex()
            .items_center()
            .rounded(radius_2())
            .border(crate::theme::border())
            .border_color(if focused {
                t.border_selected
            } else {
                gpui_kit::transparent_black()
            })
            .bg(if focused {
                t.surface_sunken.opacity(0.8)
            } else {
                t.text_primary.opacity(0.05)
            })
            .when(!focused, |field| {
                field.hover(move |field| field.bg(t.text_primary.opacity(0.08)))
            })
            .when(!floating, |field| {
                let pill = front.map(|tab| profile_pill(bench, front_owner, tab, cx));
                field
                    .children(pill.map(|pill| {
                        div()
                            .flex_none()
                            .pl(px(3.))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(pill)
                            .child(div().w(px(1.)).h(px(14.)).bg(t.border))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&page.address).appearance(false)),
                    )
                    .children(front.and_then(|tab| login::key(bench, tab, cx)))
            })
    }))
}

/// Compact inline Browser Profile pill inside the address bar with flat row-action popover.
fn profile_pill(
    bench: &Workbench,
    agent: &str,
    tab: &sikemux_browser::BrowserTab,
    cx: &Context<Workbench>,
) -> impl IntoElement {
    use sikemux_view::browser_profiles::ProfileSource;

    let t = Tokens::get(cx).clone();
    let profiles = bench.browser_profiles();
    let (effective, inherited) = bench.resolved_tab_profile(agent, tab);
    let is_override = matches!(
        effective.source,
        ProfileSource::TabOverride | ProfileSource::AgentOverride
    );
    let compact_icon_only = profiles.len() <= 1 && !is_override;
    let glyph = if effective.source == ProfileSource::AgentOverride {
        Icon::Agent
    } else {
        Icon::User
    };
    let ink = if is_override {
        t.accent
    } else {
        t.text_tertiary
    };
    let tip = if is_override || effective.source != ProfileSource::Global {
        format!(
            "{} · {}",
            effective.profile.name,
            crate::browser_profiles::source_hint(&effective)
        )
    } else {
        format!("{} profile", effective.profile.name)
    };
    let bench_weak = cx.weak_entity();
    let agent_id = agent.to_owned();
    let tab_id = tab.id.clone();
    let active_profile_id = effective.profile.id.clone();
    let inherited_profile_id = is_override.then(|| inherited.profile.id.clone());

    KitButton::new(SharedString::from(format!("desk-profile-pill-{}", tab.id)))
        .ghost()
        .compact()
        .h(px(20.))
        .px(px(if compact_icon_only { 5. } else { 6. }))
        .rounded(crate::theme::radius_1())
        .when(is_override, |btn| btn.bg(t.accent.opacity(0.10)))
        .tooltip(tip)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS))
                .text_color(ink)
                .child(ui::icon(glyph, 11.5).text_color(ink))
                .when(!compact_icon_only, |row| {
                    row.child(
                        div()
                            .max_w(px(110.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(effective.profile.name),
                    )
                }),
        )
        .dropdown_menu_with_anchor(
            Anchor::TopLeft,
            ui::menu(move |menu, _window, cx| {
                crate::browser_profiles::profile_picker_menu(
                    menu,
                    bench_weak.clone(),
                    crate::browser_profiles::PickerMode::DeskTab {
                        agent_id: agent_id.clone(),
                        tab_id: tab_id.clone(),
                        active_profile_id: active_profile_id.clone(),
                        inherited_profile_id: inherited_profile_id.clone(),
                    },
                    cx,
                )
            }),
        )
}

/// The composer over the artifacts of `agent`'s desk, made the first time an artifact shows on it.
fn page_foot(
    bench: &Workbench,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> Entity<crate::calls::Foot> {
    if let Some(foot) = bench.desks.read(cx).page_feet.get(agent) {
        return foot.clone();
    }
    let foot = crate::calls::Foot::new(agent, cx);
    bench.desks.update(cx, |desks, _| {
        desks.page_feet.insert(agent.to_owned(), foot.clone());
    });
    foot
}

/// A mod on the agent's desk. Its one page shows in one desk at a time, so another desk in sight
/// with the same mod offers to take it.
fn mod_pane(bench: &Workbench, agent: &str, id: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let Some(pane) = bench.mod_panes.get(id) else {
        return div().into_any_element();
    };
    if pane.read(cx).shows_on(agent) {
        return div()
            .size_full()
            .mx(px(1.))
            .mb(px(1.))
            .child(pane.clone())
            .into_any_element();
    }
    let (pane, agent) = (pane.clone(), agent.to_owned());
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_2)
        .child(ui::meta(t!("Open on the desk beside this one"), cx))
        .child(
            ui::Button::new(
                SharedString::from(format!("mod-here-{id}")),
                t!("Show it here"),
                ui::Variant::Outline,
            )
            .on_click(cx.listener(move |bench, _, _, cx| {
                pane.update(cx, |pane, _| pane.move_to(&agent));
                bench.parts.redraw_stage(cx);
            })),
        )
        .into_any_element()
}

/// What an empty desk shows: the same choices as its +.
fn on_this_desk(agent: &str, cx: &Context<Workbench>) -> impl IntoElement {
    let rows = Opening::all().map(|opening| {
        let (bench, agent) = (cx.weak_entity(), agent.to_owned());
        ui::Button::new(
            SharedString::from(format!("desk-open-{}", opening.label())),
            opening.label(),
            ui::Variant::Ghost,
        )
        .icon(opening.icon())
        .keys(opening.keys(cx))
        .wide()
        .on_click(move |_, window, cx| {
            let _ = bench.update(cx, |bench, cx| opening.open(bench, &agent, window, cx));
        })
    });
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(220.))
                .flex()
                .flex_col()
                .gap(SPACE_0)
                .child(
                    ui::caps(t!("On this desk"), cx)
                        .text_color(Tokens::get(cx).text_tertiary)
                        .pb(SPACE_1)
                        .px(SPACE_2),
                )
                .children(rows),
        )
}

/// The desk's two corner buttons: the calls waiting on the person, with their count, and Work. Pressing the lit one goes back to the desk's tabs, except that the lit calls button
/// leaves a single open call for the full list first.
pub(super) fn kinds(
    bench: &Workbench,
    agent: &str,
    shown: DeskKind,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let calls = crate::calls::waiting_on_desk(bench, agent, cx);
    let one_call_open =
        (bench.desks.read(cx).call_pages.get(agent)).is_some_and(|page| page.read(cx).shows_one());
    let thumb_radius = (radius_3() - px(SWITCH_INSET)).max(px(0.));
    let mut row = div().flex().items_center().gap(px(KIND_GAP));
    for (id, icon, label, kind, count) in [
        ("desk-calls", Icon::Bell, t!("Asks"), DeskKind::Calls, calls),
        ("desk-tasks", Icon::ListTodo, t!("Work"), DeskKind::Tasks, 0),
    ] {
        let named = match count {
            0 => label.to_owned(),
            count => format!("{label} · {count}"),
        };
        let spot = format!("desk-kind-{agent}-{id}");
        let agent = agent.to_owned();
        let leaves_one_call = kind == DeskKind::Calls && one_call_open;
        let next = if shown == kind && !leaves_one_call {
            DeskKind::Pages
        } else {
            kind
        };
        row = row.child(
            div()
                .relative()
                .children(ui::spot(|| spot))
                .child(
                    IconButton::new(id, icon, named)
                        .glyph(13.)
                        .width(KIND_W)
                        .height(KIND_H)
                        .thumb()
                        .radius(thumb_radius)
                        .pressed(shown == kind)
                        .on_click(cx.listener(move |bench, _, _, cx| match next {
                            DeskKind::Calls => bench.show_calls(&agent, cx),
                            next => bench.show_desk_kind(&agent, next, cx),
                        })),
                )
                .when(kind == DeskKind::Calls && count > 0, |button| {
                    button.child(ui::count_badge(count, cx))
                }),
        );
    }
    row
}

/// The Calls page of `agent`'s desk, made the first time it is wanted.
pub(crate) fn call_page(
    bench: &Workbench,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> Entity<crate::calls::Page> {
    if let Some(page) = bench.desks.read(cx).call_pages.get(agent) {
        return page.clone();
    }
    let page = crate::calls::Page::new(bench, agent, cx);
    bench.desks.update(cx, |desks, _| {
        desks.call_pages.insert(agent.to_owned(), page.clone());
    });
    page
}

fn calls_desk(bench: &Workbench, agent: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let page = call_page(bench, agent, cx);
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(div().flex_1().min_h_0().child(page))
        .into_any_element()
}

/// The Work page of `agent`'s desk, made the first time it is wanted.
fn work_page(
    bench: &Workbench,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> Entity<crate::work::Page> {
    if let Some(page) = bench.desks.read(cx).work_pages.get(agent) {
        return page.clone();
    }
    let page = crate::work::Page::new(agent, bench.calls.clone(), cx);
    bench.desks.update(cx, |desks, _| {
        desks.work_pages.insert(agent.to_owned(), page.clone());
    });
    page
}

/// The Work page under its bar, on its agent's desk or, when `beside` one, in the chat's place
/// with a way back to the chat.
pub(crate) fn tasks_desk(
    bench: &Workbench,
    agent: &str,
    beside: bool,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let page = work_page(bench, agent, cx);
    let chat = beside.then(|| {
        let agent = agent.to_owned();
        IconButton::new("work-show-chat", Icon::Message, t!("Back to the chat"))
            .compact()
            .on_click(cx.listener(move |bench, _, _, cx| bench.open_agent(&agent, cx)))
    });
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            crate::work::frame(&page, cx)
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    second_row(cx)
                        .relative()
                        .px(SPACE_2)
                        .gap(SPACE_2)
                        .child(crate::work::band(&page, bench, cx))
                        .child(div().flex_1())
                        .children(crate::work::search_of(&page, cx))
                        .children(crate::work::more(&page, bench, cx))
                        .children(chat),
                )
                .child(div().flex_1().min_h_0().child(page)),
        )
        .into_any_element()
}

fn tab_shows_agent_driving(tab: &sikemux_browser::BrowserTab) -> bool {
    tab.acting && !tab.is_artifact()
}

fn simulator_desk(bench: &Workbench, agent: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            second_row(cx)
                .gap(SPACE_1)
                .children(crate::sim::pane::picker(bench, agent, cx))
                .when(bench.sims.read(cx).acting(agent), |row| {
                    row.child(ui::icon(Icon::Pointer, 11.).text_color(t.accent))
                })
                .child(div().flex_1())
                .child(crate::sim::pane::tools(bench, agent, cx)),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(crate::sim::pane::body(bench, agent, cx)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use std::rc::Rc;

    use gpui::{
        canvas, div, point, px, size, Context, ExternalPaths, FileDropEvent, InteractiveElement,
        IntoElement, ParentElement, PlatformInput, Render, SharedString, Styled, TestAppContext,
        Window,
    };
    use gpui_kit::prelude::FluentBuilder;
    use sikemux_browser::BrowserTab;

    use super::{drop_hint, loading_artifact, tab_shows_agent_driving};

    fn browser_tab(id: &str, acting: bool) -> BrowserTab {
        BrowserTab {
            id: id.into(),
            title: id.into(),
            url: format!("https://{id}.example.com"),
            active: false,
            loading: false,
            document_ready: false,
            can_go_back: false,
            can_go_forward: false,
            favicon: None,
            acting,
            local_file: None,
            background: false,
            dialog: None,
            profile_id: None,
            profile_override: false,
            profile_override_by: None,
            preview: false,
            pinned: false,
            artifact_group: None,
            handoff: None,
            person_locked: false,
            playing_audio: false,
        }
    }

    #[test]
    fn driving_highlight_applies_only_to_driven_non_artifact_browser_tabs() {
        let driven_browser = browser_tab("colab", true);
        let sibling_browser = browser_tab("docs", false);
        let mut preview_artifact = browser_tab("artifact-preview", true);
        preview_artifact.preview = true;
        let mut grouped_artifact = browser_tab("artifact-group", true);
        grouped_artifact.artifact_group = Some(("agent-1".into(), "Evidence".into()));
        let mut pinned_page_artifact = browser_tab("artifact-page", true);
        pinned_page_artifact.pinned = true;
        pinned_page_artifact.local_file = Some(PathBuf::from(
            "/tmp/pages/3b6b3e1234567890abcdef1234567890.html",
        ));

        assert!(tab_shows_agent_driving(&driven_browser));
        assert!(!tab_shows_agent_driving(&sibling_browser));
        assert!(!tab_shows_agent_driving(&preview_artifact));
        assert!(!tab_shows_agent_driving(&grouped_artifact));
        assert!(!tab_shows_agent_driving(&pinned_page_artifact));
    }

    struct DeskDropHarness {
        desk_drops: Rc<RefCell<Vec<Vec<PathBuf>>>>,
        composer_drops: Rc<RefCell<Vec<Vec<PathBuf>>>>,
        desk_hint_painted: Rc<Cell<bool>>,
        composer_hint_painted: Rc<Cell<bool>>,
    }

    impl Render for DeskDropHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let group = SharedString::from("desk-drop-test");
            let desk_drops = self.desk_drops.clone();
            let composer_drops = self.composer_drops.clone();
            let desk_hint_painted = self.desk_hint_painted.clone();
            let composer_hint_painted = self.composer_hint_painted.clone();
            let composer = div()
                .absolute()
                .left(px(100.))
                .right(px(100.))
                .bottom(px(20.))
                .h(px(120.))
                .occlude()
                .on_drop(move |dropped: &ExternalPaths, _, _| {
                    composer_drops.borrow_mut().push(dropped.paths().to_vec());
                })
                .when(cx.has_active_drag(), |area| {
                    area.child(gpui_kit::deferred(
                        div()
                            .absolute()
                            .inset(px(10.))
                            .invisible()
                            .drag_over::<ExternalPaths>(|style, _, _, _| style.visible())
                            .child(canvas(
                                |_, _, _| {},
                                move |_, _, _, _| composer_hint_painted.set(true),
                            )),
                    ))
                });
            div()
                .relative()
                .size_full()
                .group(group.clone())
                .on_drop(move |dropped: &ExternalPaths, _, _| {
                    desk_drops.borrow_mut().push(dropped.paths().to_vec());
                })
                .child(composer)
                .when(cx.has_active_drag(), |pane| {
                    pane.child(drop_hint(group, cx).child(canvas(
                        |_, _, _| {},
                        move |_, _, _, _| desk_hint_painted.set(true),
                    )))
                })
        }
    }

    #[gpui::test]
    fn dropping_files_on_desk_composer_attaches_there_instead_of_opening_on_desk(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
        });
        let desk_drops = Rc::new(RefCell::new(Vec::new()));
        let composer_drops = Rc::new(RefCell::new(Vec::new()));
        let desk_hint_painted = Rc::new(Cell::new(false));
        let composer_hint_painted = Rc::new(Cell::new(false));
        let (_, window) = cx.add_window_view({
            let desk_drops = desk_drops.clone();
            let composer_drops = composer_drops.clone();
            let desk_hint_painted = desk_hint_painted.clone();
            let composer_hint_painted = composer_hint_painted.clone();
            move |_, _| DeskDropHarness {
                desk_drops,
                composer_drops,
                desk_hint_painted,
                composer_hint_painted,
            }
        });
        window.simulate_resize(size(px(800.), px(600.)));
        window.run_until_parked();

        let over_composer = point(px(400.), px(520.));
        let over_desk = point(px(400.), px(200.));
        let image = PathBuf::from("/tmp/screenshot.png");
        let doc = PathBuf::from("/tmp/notes.md");

        window.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Entered {
                    position: over_composer,
                    paths: ExternalPaths(smallvec::smallvec![image.clone()]),
                }),
                cx,
            );
            desk_hint_painted.set(false);
            composer_hint_painted.set(false);
            window.draw(cx).clear(cx);
            assert!(
                composer_hint_painted.get(),
                "composer drop hint should paint while dragging over an occluded composer"
            );
            assert!(
                !desk_hint_painted.get(),
                "desk drop hint should stay hidden while dragging over an occluded composer"
            );
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Submit {
                    position: over_composer,
                }),
                cx,
            );
            window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Exited), cx);
        });
        assert_eq!(*composer_drops.borrow(), vec![vec![image]]);
        assert!(desk_drops.borrow().is_empty());

        window.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Entered {
                    position: over_desk,
                    paths: ExternalPaths(smallvec::smallvec![doc.clone()]),
                }),
                cx,
            );
            desk_hint_painted.set(false);
            composer_hint_painted.set(false);
            window.draw(cx).clear(cx);
            assert!(
                desk_hint_painted.get(),
                "desk drop hint should appear when dragging over desk outside composers"
            );
            assert!(
                !composer_hint_painted.get(),
                "composer drop hint should stay hidden when dragging outside the composer"
            );
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Submit {
                    position: over_desk,
                }),
                cx,
            );
            window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Exited), cx);
        });
        assert_eq!(*desk_drops.borrow(), vec![vec![doc]]);
        assert_eq!(composer_drops.borrow().len(), 1);
    }

    #[test]
    fn loading_artifact_unmasks_once_document_is_ready_even_while_subresources_load() {
        let mut artifact = browser_tab("artifact", false);
        artifact.local_file = Some(PathBuf::from(
            "/tmp/pages/14cc51e298c84e87b06f23baaac7f481.html",
        ));
        artifact.loading = true;
        artifact.document_ready = false;
        assert!(loading_artifact(&artifact));

        artifact.document_ready = true;
        assert!(!loading_artifact(&artifact));

        artifact.loading = false;
        assert!(!loading_artifact(&artifact));

        let mut web = browser_tab("web", false);
        web.loading = true;
        web.document_ready = false;
        assert!(!loading_artifact(&web));
    }
}
