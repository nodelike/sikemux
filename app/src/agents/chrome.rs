use std::collections::{HashMap, HashSet};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Bounds, Context, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Pixels, SharedString, Styled,
};
use sikemux_view::prefs::TabRailPage;
use sikemux_wire::protocol::AgentGroup;

use crate::agents::picker::picker;
use crate::agents::rows::AgentRow;
use crate::agents::tags;
use crate::icons::Icon;
use crate::rail::Rail;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_3XS, TEXT_XS,
};
use crate::ui::{self, Clicks, IconButton, Segmented};
use crate::workbench::actions::{self, CommandId};
use crate::workbench::Workbench;

/// Depth of the top/bottom rail edge fades; list padding matches this so resting rows sit clear.
pub(crate) const EDGE_FADE: f32 = 14.;

pub(super) fn header(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let blocked = bench.no_chat_reason();
    let add = (blocked.clone()).unwrap_or_else(|| t!("Choose agent").into());
    header_frame(
        picker(bench, cx),
        tags::button(bench, cx).into_iter().chain([
            IconButton::new("search", Icon::Search, t!("Filter recent chats"))
                .pressed(bench.filter.is_some())
                .on_click(cx.listener(|bench, _, window, cx| {
                    bench.toggle_filter(window, cx);
                    bench.redraw_rail(Rail::Agents, cx);
                }))
                .into_any_element(),
            IconButton::new("start-agent", Icon::Plus, add)
                .disabled(blocked.is_some())
                .on_click(|_, window, cx| {
                    crate::keymap::dispatch(actions::ChooseAgent::ID, window, cx)
                })
                .into_any_element(),
        ]),
        bench,
        cx,
    )
}

fn header_frame(
    title: impl IntoElement,
    buttons: impl IntoIterator<Item = AnyElement>,
    bench: &Workbench,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    div()
        .flex_none()
        .pt(SPACE_1H)
        .pr(SPACE_1H)
        .pb(SPACE_1H)
        .pl(SPACE_2H)
        .border_b(crate::theme::border())
        .border_color(t.line_soft)
        .child(
            div()
                .min_h(px(28.))
                .flex()
                .items_center()
                .justify_between()
                .gap(SPACE_2)
                .child(title)
                .child(
                    div().flex().gap(SPACE_0).children(buttons).child(
                        IconButton::new(
                            "hide-tab-rail",
                            Icon::PanelRight,
                            if bench.rails.tab_open {
                                t!("Hide agents rail")
                            } else {
                                t!("Keep agents rail open")
                            },
                        )
                        .on_click(
                            cx.listener(|bench, _, _, cx| bench.toggle_rail(Rail::Agents, cx)),
                        ),
                    ),
                ),
        )
}

pub(super) fn pages(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let border = Tokens::get(cx).border;
    let page = |id: &'static str,
                glyph: Icon,
                label: SharedString,
                shown: TabRailPage,
                cx: &mut Context<Workbench>| {
        IconButton::new(id, glyph, label)
            .width(32.)
            .pressed(bench.rails.page == shown)
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.show_rail_page(shown, cx);
            }))
    };
    div()
        .relative()
        .flex_none()
        .h(px(35.))
        .px(SPACE_2)
        .py(SPACE_1)
        .flex()
        .justify_center()
        .gap(SPACE_1)
        .border_t(crate::theme::border())
        .border_color(border)
        .child(page(
            "page-agents",
            Icon::Agent,
            t!("Agents").into(),
            TabRailPage::Agents,
            cx,
        ))
        .children(
            bench
                .rail_pages()
                .contains(&TabRailPage::Terminals)
                .then(|| {
                    div()
                        .relative()
                        .child(page(
                            "page-terminals",
                            Icon::Terminal,
                            t!("Terminals").into(),
                            TabRailPage::Terminals,
                            cx,
                        ))
                        .when(super::terminal_pages::any_failed(bench), |page| {
                            page.child(ui::corner_dot(Tokens::get(cx).danger, cx))
                        })
                }),
        )
        .children(bench.rail_pages().contains(&TabRailPage::Files).then(|| {
            page(
                "page-files",
                Icon::File,
                t!("Files").into(),
                TabRailPage::Files,
                cx,
            )
        }))
        .child(page(
            "page-pages",
            Icon::Library,
            t!("Library").into(),
            TabRailPage::Pages,
            cx,
        ))
        .child(page(
            "page-mods",
            Icon::Puzzle,
            t!("Mods").into(),
            TabRailPage::Mods,
            cx,
        ))
        .children(
            super::limits::button(bench, cx)
                .map(|button| div().absolute().top(SPACE_1).right(SPACE_2).child(button)),
        )
}

pub(super) fn files_header(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let title = ui::text(t!("Files"), TEXT_XS, FontWeight::MEDIUM).text_color(t.text_primary);
    let chip = (bench.folded_in_front())
        .filter(|folded| folded.copies.len() > 1)
        .and_then(|folded| crate::copies::copy_chip("files-copy", bench, &folded, cx));
    let title = div()
        .flex()
        .flex_1()
        .items_center()
        .justify_between()
        .gap(SPACE_2)
        .child(title)
        .children(chip);
    header_frame(title, [], bench, cx)
}

pub(crate) fn page_header(
    title: impl Into<SharedString>,
    bench: &Workbench,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let title = ui::text(title, TEXT_XS, FontWeight::MEDIUM).text_color(t.text_primary);
    header_frame(title, [], bench, cx)
}

/// A rail page's header with `buttons` at its end.
pub(crate) fn page_header_with(
    title: impl Into<SharedString>,
    buttons: impl IntoIterator<Item = AnyElement>,
    bench: &Workbench,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let title = ui::text(title, TEXT_XS, FontWeight::MEDIUM).text_color(t.text_primary);
    header_frame(title, buttons, bench, cx)
}

pub(super) fn other_host(bench: &Workbench) -> Option<SharedString> {
    match bench.chosen_host() {
        crate::hosts::HostChoice::Account(key) => Some(bench.host_name(&key)),
        _ => None,
    }
}

pub(crate) fn rail_empty(
    glyph: Icon,
    title: impl Into<SharedString>,
    press: Option<(CommandId, &'static str)>,
    cx: &App,
) -> AnyElement {
    let press = press.and_then(|(command, doing)| {
        let keys = crate::keymap::hint(command, cx)?;
        Some(
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(Tokens::get(cx).text_tertiary)
                .child(t!("Press"))
                .child(ui::kbd(keys, cx))
                .child(doing),
        )
    });
    let mut state = ui::EmptyState::new(glyph, title);
    if let Some(press) = press {
        state = state.action(press);
    }
    state.into_any_element()
}

#[derive(Default)]
pub(super) struct OutOfSight {
    above: Vec<(Bounds<Pixels>, Option<String>)>,
    below: Vec<(Bounds<Pixels>, Option<String>)>,
}

/// Reads last-drawn bounds before rows are laid out again.
pub(super) fn out_of_sight(
    bench: &Workbench,
    agents: &[AgentRow],
    chief_led: &HashSet<String>,
) -> OutOfSight {
    let view = bench.rails.scroll.bounds();
    let mut unseen = OutOfSight::default();
    // Folded, Open's rows are not drawn, and where they last were no longer holds.
    if view.size.height <= px(0.) || !super::shows(bench, super::OPEN) {
        return unseen;
    }
    let lead_of: HashMap<&str, &str> = (agents.iter())
        .filter_map(|agent| Some((agent.id.as_str(), agent.lead.as_deref()?)))
        .collect();
    let glide = bench.rails.glide.borrow();
    for agent in agents
        .iter()
        .filter(|agent| agent.group == AgentGroup::Blocked)
    {
        let id = match agent.chief {
            true => format!("chief:{}", agent.project),
            false => agent.id.clone(),
        };
        let (row, unfold) = match glide.drawn_at(&id) {
            Some(row) => (row, None),
            None => {
                let mut at = agent.id.as_str();
                let mut found = None;
                for _ in 0..agents.len() {
                    let Some(&lead) = lead_of.get(at) else {
                        break;
                    };
                    if let Some(row) = glide.drawn_at(lead) {
                        found = Some((row, Some(lead.to_owned())));
                        break;
                    }
                    at = lead;
                }
                let found = found.or_else(|| {
                    chief_led.contains(at).then(|| {
                        let key = format!("chief:{}", agent.project);
                        glide.drawn_at(&key).map(|row| (row, Some(key)))
                    })?
                });
                let Some(found) = found else {
                    continue;
                };
                found
            }
        };
        if row.bottom() <= view.top() + px(EDGE_FADE) {
            unseen.above.push((row, unfold));
        } else if row.top() >= view.bottom() - px(EDGE_FADE) {
            unseen.below.push((row, unfold));
        }
    }
    unseen
}

impl OutOfSight {
    pub(super) fn chip(&self, above: bool, cx: &mut Context<Workbench>) -> Option<AnyElement> {
        let (rows, glyph) = match above {
            true => (&self.above, Icon::ArrowUp),
            false => (&self.below, Icon::ArrowDown),
        };
        let (nearest, unfold) = match above {
            true => rows
                .iter()
                .max_by(|a, b| f32::from(a.0.top()).total_cmp(&f32::from(b.0.top()))),
            false => rows
                .iter()
                .min_by(|a, b| f32::from(a.0.top()).total_cmp(&f32::from(b.0.top()))),
        }
        .cloned()?;
        let t = Tokens::get(cx).clone();
        let pill = div()
            .id(match above {
                true => "needs-you-above",
                false => "needs-you-below",
            })
            .rounded(px(10.))
            .bg(crate::see_through::overlay(t.surface, &t))
            .shadow(theme::shadow_small())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .h(px(20.))
                    .px(SPACE_2)
                    .rounded(px(10.))
                    .bg(t.warn.opacity(0.2))
                    .text_color(t.warn)
                    .child(ui::icon(glyph, 11.).text_color(t.warn))
                    .child(ui::text(t!("Needs you"), TEXT_3XS, FontWeight::MEDIUM))
                    .when(rows.len() > 1, |pill| {
                        pill.child(
                            ui::text(rows.len().to_string(), TEXT_3XS, FontWeight::MEDIUM)
                                .font_features(theme::tabular()),
                        )
                    }),
            )
            .clicks(cx.listener(move |bench, _, _, cx| {
                if let Some(key) = &unfold {
                    if bench.rails.folded_teams.remove(key) {
                        bench.rails.folded_teams_rev = bench.rails.folded_teams_rev.wrapping_add(1);
                    }
                }
                let scroll = &bench.rails.scroll;
                let view = scroll.bounds();
                let by = match above {
                    true => view.top() + px(EDGE_FADE) - nearest.top(),
                    false => view.bottom() - px(EDGE_FADE) - nearest.bottom(),
                };
                let offset = scroll.offset();
                scroll.set_offset(gpui_kit::point(offset.x, offset.y + by));
                bench.redraw_rail(Rail::Agents, cx);
            }));
        let at = div().absolute().left_0().right_0().flex().justify_center();
        Some(
            match above {
                true => at.top(px(4.)),
                false => at.bottom(px(4.)),
            }
            .child(pill)
            .into_any_element(),
        )
    }
}

pub(crate) fn faded(list: impl IntoElement, cx: &App) -> gpui_kit::Div {
    let wrap = div().relative().flex_1().min_h_0().child(list);
    if crate::see_through::clear(cx) {
        return wrap;
    }
    let surface = Tokens::get(cx).surface;
    let edge = |angle: f32| {
        div()
            .absolute()
            .left_0()
            .right_0()
            .h(px(EDGE_FADE))
            .bg(gpui_kit::linear_gradient(
                angle,
                gpui_kit::linear_color_stop(surface, 0.),
                gpui_kit::linear_color_stop(Hsla { a: 0., ..surface }, 1.),
            ))
    };
    wrap.child(edge(180.).top_0()).child(edge(0.).bottom_0())
}

pub(super) fn scope_switch(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let scope = vec![
        (
            Icon::Folder,
            SharedString::from(
                bench
                    .project()
                    .map(|project| project.name.clone())
                    .unwrap_or_default(),
            ),
        ),
        (Icon::Stack, SharedString::from(t!("All projects"))),
    ];
    let org = (bench.project())
        .filter(|project| project.org_project.is_some())
        .and_then(|project| crate::org_projects::org_of(bench, project))
        .map(|(id, name)| ui::org_mark(name, id, 13., cx).into_any_element());
    Segmented::new("scope", scope, usize::from(bench.rails.all_projects))
        .mark(0, org)
        .waiting(1, waiting_elsewhere(bench))
        .on_select(cx.listener(|bench, all: &usize, _, cx| {
            bench.rails.all_projects = *all == 1;
            bench.keep_rails(cx);
            bench.redraw_rail(Rail::Agents, cx);
        }))
}

fn waiting_elsewhere(bench: &Workbench) -> usize {
    let (Some(view), Some(here)) = (bench.shown(), bench.project()) else {
        return 0;
    };
    let path = here.path.to_string_lossy();
    (view.inbox.needs.iter())
        .filter(|(project, _)| **project != here.id && **project != path)
        .map(|(_, count)| count)
        .sum()
}
