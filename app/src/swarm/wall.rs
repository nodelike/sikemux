//! The wall: every agent a tile, in bands by host or by project, with what waits in line under
//! the band it will start in.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, AnyElement, Context, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled,
};
use sikemux_view::device::HostKind;
use sikemux_view::swarm_safety::{
    MemoryPressureLevel, QueuedSpawnView, SwarmAgentState, SwarmAgentView, SwarmClashEdge,
    SwarmSafetyView,
};

use super::model::{self, Group, Synced};
use crate::icons::Icon;
use crate::theme::{
    self, inside_pane_radius, radius_1, radius_2, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2,
    SPACE_2H, SPACE_3, SPACE_3H, TEXT_2XS, TEXT_3XS_H, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, Button, Clicks, IconButton, Variant};
use crate::workbench::Workbench;

/// The narrowest a tile draws, wide enough to say who an agent is and where without cutting it
/// short, and the room between tiles.
const MIN_TILE: f32 = 320.;
const GAP: f32 = 12.;
const TILE: &str = "swarm-tile";

pub fn wall(bench: &Workbench, view: &SwarmSafetyView, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let columns = bench.swarm.columns.get().max(1) as usize;
    let bands: Vec<AnyElement> = model::groups(view, bench.swarm.by_project)
        .iter()
        .map(|group| band(bench, view, group, columns, &t, cx))
        .collect();
    let measured = bench.swarm.columns.clone();
    div()
        .id("swarm-wall")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(SPACE_3H)
        .pb(SPACE_3H)
        .child(
            div()
                .w_full()
                .on_children_prepainted(move |bounds, window, cx| {
                    let Some(width) = bounds.first().map(|bounds| f32::from(bounds.size.width))
                    else {
                        return;
                    };
                    let fit = ((width + GAP) / (MIN_TILE + GAP)).floor().clamp(1., 8.) as u16;
                    if measured.replace(fit) != fit {
                        ui::redraw_after_paint(window, cx);
                    }
                })
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(SPACE_3)
                        .children(bands),
                ),
        )
        .into_any_element()
}

/// What the page says over either view: each clash, and how the last Sync all went.
pub(super) fn callouts(
    bench: &Workbench,
    view: &SwarmSafetyView,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let mut callouts: Vec<AnyElement> = (view.clashes.iter().enumerate())
        .map(|(at, clash)| clash_callout(at, clash, t, cx))
        .collect();
    callouts.extend(synced_callout(bench, view, t, cx));
    callouts
}

/// A line across the page on `tint`'s wash, with what can be done about it at its end.
fn callout(glyph: Icon, tint: Hsla, t: &Tokens) -> gpui_kit::Div {
    div()
        .flex_none()
        .min_h(px(34.))
        .px(SPACE_3)
        .py(SPACE_1H)
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .rounded(inside_pane_radius())
        .bg(tint.opacity(0.1))
        .border(theme::border())
        .border_color(tint.opacity(0.22))
        .text_color(t.text_secondary)
        .child(ui::icon(glyph, 13.).text_color(tint))
}

fn clash_callout(
    at: usize,
    clash: &SwarmClashEdge,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let a = model::named(clash.agent_a_name.as_ref());
    let b = model::named(clash.agent_b_name.as_ref());
    let files = match clash.paths.as_slice() {
        [] => t!("{count} files", count = clash.path_count),
        [only] => only.clone(),
        [first, ..] => t!(
            "{file} and {more} more",
            file = first,
            more = clash.path_count.saturating_sub(1)
        ),
    };
    let open = |id: &str, label: String, key: &'static str| {
        let id = id.to_owned();
        Button::new((key, at), label, Variant::Outline)
            .sized(22., 8., TEXT_2XS)
            .on_click(cx.listener(move |bench, _, _, cx| bench.open_swarm_agent(&id, cx)))
    };
    callout(Icon::Warning, t.danger, t)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(SPACE_2)
                .child(
                    ui::text(
                        t!("{a} and {b} both changed", a = a, b = b),
                        TEXT_XS,
                        FontWeight::MEDIUM,
                    )
                    .flex_none()
                    .text_color(t.text_primary),
                )
                .child(
                    ui::mono(files, TEXT_2XS, cx)
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(t.text_secondary),
                ),
        )
        .child(open(
            &clash.agent_a,
            t!("Open {name}", name = a),
            "swarm-clash-a",
        ))
        .child(open(
            &clash.agent_b,
            t!("Open {name}", name = b),
            "swarm-clash-b",
        ))
        .into_any_element()
}

/// How the Sync all pressed here went, once every project answered.
fn synced_callout(
    bench: &Workbench,
    view: &SwarmSafetyView,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let since = bench.swarm.synced_since?;
    if bench.swarm.syncing > 0 {
        return None;
    }
    let runs: Vec<_> = (view.sync_runs.iter())
        .filter(|run| run.synced_at_ms >= since)
        .collect();
    if runs.is_empty() {
        return None;
    }
    let sum = |of: fn(&sikemux_view::worktree::SyncAllWorktreesResult) -> usize| {
        runs.iter().map(|run| of(&run.result)).sum::<usize>()
    };
    let (synced, current) = (sum(|run| run.synced), sum(|run| run.up_to_date));
    let clashes = sum(|run| run.conflicts);
    let skipped = sum(|run| run.skipped_dirty + run.skipped_busy);
    let failed = sum(|run| run.errors);
    let base = match runs.as_slice() {
        [only] => only
            .result
            .base_branch
            .clone()
            .zip(only.result.base_sha.clone()),
        _ => None,
    };
    let moved = synced + current;
    let clean = clashes == 0 && failed == 0 && skipped == 0;
    let head = match (&base, clean) {
        _ if moved + clashes + failed + skipped == 0 => t!("No checkout to sync").to_owned(),
        (Some((branch, sha)), true) => t!(
            "Every checkout is on {branch} at {sha}",
            branch = branch,
            sha = sha.chars().take(7).collect::<String>()
        ),
        (_, true) => t!("Every checkout is on its base").to_owned(),
        (_, false) if moved == 0 => t!("Nothing moved").to_owned(),
        (_, false) => t!("Synced what could move").to_owned(),
    };
    let mut parts = Vec::new();
    if synced > 0 {
        parts.push(t!("{count} synced", count = synced));
    }
    if current > 0 {
        parts.push(t!("{count} already up to date", count = current));
    }
    if skipped > 0 {
        parts.push(t!(
            "{count} left alone, busy or uncommitted",
            count = skipped
        ));
    }
    if clashes > 0 {
        parts.push(t!("{count} clashed", count = clashes));
    }
    if failed > 0 {
        parts.push(t!("{count} failed", count = failed));
    }
    let (glyph, tint) = match (clashes > 0 || failed > 0, clean && moved > 0) {
        (true, _) => (Icon::Warning, t.danger),
        (false, true) => (Icon::CheckCircle, t.live),
        (false, false) => (Icon::InfoCircle, t.warn),
    };
    Some(
        callout(glyph, tint, t)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(SPACE_2)
                    .child(
                        ui::text(head, TEXT_XS, FontWeight::MEDIUM)
                            .flex_none()
                            .text_color(t.text_primary),
                    )
                    .child(
                        ui::text(parts.join(" · "), TEXT_2XS, FontWeight::NORMAL)
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .font_features(theme::tabular()),
                    ),
            )
            .child(
                IconButton::new("swarm-synced-close", Icon::Close, t!("Dismiss"))
                    .compact()
                    .on_click(cx.listener(|bench, _, _, cx| {
                        bench.swarm.synced_since = None;
                        bench.parts.redraw_stage(cx);
                    })),
            )
            .into_any_element(),
    )
}

/// One band: its head, its tiles in rows of `columns`, then what waits in line for it.
fn band(
    bench: &Workbench,
    view: &SwarmSafetyView,
    group: &Group<'_>,
    columns: usize,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let mut rows = Vec::new();
    for row in group.agents.chunks(columns) {
        let empty = columns.saturating_sub(row.len());
        // Each tile sits in a bare cell: a cell with its own padding would come out wider than
        // the empty ones that fill a short row.
        let tiles: Vec<gpui_kit::Div> = (row.iter())
            .map(|agent| {
                div()
                    .flex_1()
                    .min_w_0()
                    .child(tile(bench, view, agent, t, cx))
            })
            .collect();
        rows.push(
            div()
                .w_full()
                .flex()
                .gap(px(GAP))
                .children(tiles)
                .children((0..empty).map(|_| div().flex_1().min_w_0())),
        );
    }
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(band_head(group, bench.swarm.by_project, t, cx))
        .child(div().w_full().flex().flex_col().gap(px(GAP)).children(rows))
        .when(!group.queued.is_empty(), |band| {
            band.child(div().mt(px(GAP)).child(queue(view, &group.queued, t, cx)))
        })
        .into_any_element()
}

/// A band's head: what it is, how many it holds, then how much of the host it uses or what
/// the project spends.
fn band_head(
    group: &Group<'_>,
    by_project: bool,
    t: &Tokens,
    cx: &Context<Workbench>,
) -> AnyElement {
    let (glyph, tint) = match group.host {
        _ if by_project => (Icon::Folder, t.text_tertiary),
        Some(host) if host.kind == HostKind::Server => (Icon::Server, t.ssh),
        _ => (Icon::Laptop, t.host),
    };
    let own = group.host.map_or(0, |host| host.active_agents);
    let count = match (group.agents.len(), own) {
        (0, 1) => t!("1 agent of its own at work").to_owned(),
        (0, own) => t!("{count} agents of its own at work", count = own),
        (1, _) => t!("1 agent").to_owned(),
        (count, _) => t!("{count} agents", count = count),
    };
    let fact = |label: &'static str, value: String, tint: Hsla| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(ui::text(label, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary))
            .child(ui::mono(value, TEXT_3XS_H, cx).text_color(tint))
    };
    let host_facts = group.host.filter(|_| !by_project).map(|host| {
        let pressed = host.memory_pressure != MemoryPressureLevel::Normal;
        let tint = match host.memory_pressure {
            MemoryPressureLevel::Normal => t.text_secondary,
            MemoryPressureLevel::Warn => t.warn,
            MemoryPressureLevel::Critical => t.danger,
        };
        let share = match host.memory_total_bytes {
            0 => 0.,
            total => (host.memory_used_bytes as f32 / total as f32).clamp(0., 1.),
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(SPACE_3)
            .when(!host.reachable, |facts| {
                facts.child(
                    ui::text(t!("Out of reach"), TEXT_2XS, FontWeight::MEDIUM)
                        .text_color(t.text_tertiary),
                )
            })
            .when(host.memory_total_bytes > 0, |facts| {
                facts.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .child(
                            ui::text(t!("RAM"), TEXT_2XS, FontWeight::NORMAL)
                                .text_color(t.text_tertiary),
                        )
                        .child(
                            div()
                                .w(px(54.))
                                .h(px(3.))
                                .rounded_full()
                                .bg(t.text_primary.opacity(0.08))
                                .child(div().h_full().w(relative(share)).rounded_full().bg(
                                    match pressed {
                                        true => tint,
                                        false => t.text_tertiary,
                                    },
                                )),
                        )
                        .child(
                            ui::mono(
                                format!(
                                    "{} / {} GB",
                                    crate::hosts::page::model::gb(host.memory_used_bytes),
                                    model::whole_gb(host.memory_total_bytes)
                                ),
                                TEXT_3XS_H,
                                cx,
                            )
                            .text_color(tint),
                        ),
                )
            })
            .children(
                host.cpu_percent
                    .map(|cpu| fact(t!("CPU"), format!("{cpu}%"), t.text_secondary)),
            )
    });
    div()
        .h(px(34.))
        .px(SPACE_0)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::icon(glyph, 13.).text_color(tint))
        .child(
            ui::text(group.name.clone(), TEXT_XS, FontWeight::SEMIBOLD)
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(t.text_primary),
        )
        .child(ui::text(count, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary))
        .when(!group.queued.is_empty(), |head| {
            head.child(
                div()
                    .flex_none()
                    .h(px(16.))
                    .px(SPACE_1H)
                    .flex()
                    .items_center()
                    .rounded(radius_1())
                    .bg(t.warn.opacity(0.12))
                    .child(
                        ui::text(
                            t!("{count} in line", count = group.queued.len()),
                            TEXT_2XS,
                            FontWeight::MEDIUM,
                        )
                        .text_color(t.warn),
                    ),
            )
        })
        .child(div().flex_1())
        .children(host_facts)
        .when(by_project && group.burn > 0., |head| {
            head.child(
                ui::mono(model::rate(group.burn), TEXT_3XS_H, cx).text_color(t.text_secondary),
            )
        })
        .into_any_element()
}

/// A small mark at the end of a tile's first row: a clash, how its last sync went, or the kind
/// of checkout it works in.
fn badge(
    view: &SwarmSafetyView,
    agent: &SwarmAgentView,
    t: &Tokens,
) -> Option<(SharedString, Hsla, Option<Icon>, SharedString)> {
    if let Some(clash) = model::clash_of(view, &agent.agent_id) {
        let other = match clash.agent_a == agent.agent_id {
            true => clash.agent_b_name.as_ref(),
            false => clash.agent_a_name.as_ref(),
        };
        let why = format!("{}: {}", model::named(other), model::clash_words(clash));
        return Some((t!("clash").into(), t.danger, None, why.into()));
    }
    let tree = agent.worktree.as_ref()?;
    let on = match &tree.base {
        Some(base) => t!(
            "On {branch}, from {base}",
            branch = tree.branch,
            base = base
        ),
        None => t!("On {branch}", branch = tree.branch),
    };
    match model::synced(agent) {
        Some(Synced::Clash) => {
            let why = t!(
                "The last sync clashed in {count} files and was put back as it was",
                count = tree.last_sync_conflicts.len()
            );
            return Some((t!("sync clash").into(), t.danger, None, why.into()));
        }
        Some(Synced::Failed) => {
            let why = t!("The last sync could not run in this checkout");
            return Some((t!("sync failed").into(), t.warn, None, why.into()));
        }
        _ => {}
    }
    match tree.is_snapshot {
        true => Some((
            t!("snapshot").into(),
            t.text_tertiary,
            Some(Icon::Camera),
            t!("Works in a snapshot of a folder outside Git. Sync all leaves it as it is.").into(),
        )),
        false => Some((
            SharedString::default(),
            t.text_tertiary,
            Some(Icon::Git),
            on.into(),
        )),
    }
}

/// One agent: its face and title, its line, then who it is and what it uses.
fn tile(
    bench: &Workbench,
    view: &SwarmSafetyView,
    agent: &SwarmAgentView,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let row = bench.agent_by_id(&agent.agent_id);
    let frozen = agent.state == SwarmAgentState::Frozen;
    let quiet = frozen
        || matches!(
            agent.state,
            SwarmAgentState::Asleep | SwarmAgentState::Stopped
        );
    let clashing = model::clash_of(view, &agent.agent_id).is_some();
    let mark = super::mark(agent, row.as_ref(), 16., cx);
    let line = model::line(agent, row.as_ref(), cx);
    let dot = div().flex_none().size(px(6.)).rounded_full();
    let dot = match model::state_tint(agent.state, t) {
        Some(tint) => dot.bg(tint),
        None => dot.border(theme::border()).border_color(t.text_tertiary),
    };
    let badge = badge(view, agent, t).map(|(word, tint, glyph, why)| {
        div()
            .id(SharedString::from(format!(
                "swarm-badge-{}",
                agent.agent_id
            )))
            .flex_none()
            .h(px(15.))
            .flex()
            .items_center()
            .gap(px(3.))
            .when(!word.is_empty(), |badge| {
                badge.px(SPACE_1).rounded(radius_1()).bg(tint.opacity(0.12))
            })
            .children(glyph.map(|glyph| ui::icon(glyph, 11.).text_color(tint)))
            .when(!word.is_empty(), |badge| {
                badge.child(ui::text(word, 10., FontWeight::MEDIUM).text_color(tint))
            })
            .tooltip(ui::tooltip(why))
    });
    let name = model::handle(agent);
    let place = match bench.swarm.by_project {
        true => agent.host_name.clone(),
        false => model::project_name(agent),
    };
    let who = match name {
        Some(name) if !agent.is_chief => format!("{name} · {place}"),
        _ => place,
    };
    let memory = agent.memory_rss_bytes.map(model::memory);
    let heavy = (agent.memory_rss_bytes)
        .filter(|bytes| *bytes >= model::HEAVY_BYTES)
        .map(model::memory);
    let cpu = (agent.cpu_tenths)
        .map(|cpu| t!("{percent}% CPU", percent = (f32::from(cpu) / 10.).round()));
    let spent = ui::numbers::money(agent.session_spend_usd);
    let working = matches!(
        agent.state,
        SwarmAgentState::Working | SwarmAgentState::Starting
    );
    let id = agent.agent_id.clone();
    let stop = working.then(|| {
        let id = id.clone();
        IconButton::new(
            SharedString::from(format!("swarm-stop-{id}")),
            Icon::Stop,
            t!("Stop its turn"),
        )
        .compact()
        .on_click(cx.listener(move |bench, _, _, cx| {
            cx.stop_propagation();
            bench.stop_swarm_agent(&id);
        }))
    });
    // One figure on the tile: what it burns while it works, else what it has cost. The rest is
    // in its tip.
    let spend = match working && agent.burn_rate_usd_per_hour > 0. {
        true => Some(model::rate(agent.burn_rate_usd_per_hour)),
        false => (agent.session_spend_usd >= model::WORTH_SAYING_USD).then(|| spent.clone()),
    };
    let tip = [t!("Open the chat").to_owned()]
        .into_iter()
        .chain(agent.model.as_ref().map(|model| ui::model_name(model)))
        .chain(memory)
        .chain(cpu)
        .chain((agent.session_spend_usd > 0.).then(|| t!("{amount} spent", amount = spent)))
        .collect::<Vec<_>>()
        .join(" · ");
    div()
        .id(SharedString::from(format!("swarm-tile-{id}")))
        .group(TILE)
        .relative()
        .w_full()
        .px(SPACE_3H)
        .py(SPACE_3)
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .rounded(inside_pane_radius())
        .bg(t.surface_raised.opacity(0.55))
        .border(theme::border())
        .border_color(match clashing {
            true => t.danger.opacity(0.55),
            false => t.border.opacity(0.7),
        })
        .hover(|tile| tile.bg(t.surface_hover))
        .tooltip(ui::tooltip(tip))
        .clicks(cx.listener(move |bench, _, _, cx| bench.open_swarm_agent(&id, cx)))
        .child(
            div()
                .h(px(18.))
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(mark)
                .child(
                    ui::text(model::title(agent), TEXT_XS_H, FontWeight::MEDIUM)
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(match quiet {
                            true => t.text_tertiary,
                            false => t.text_primary,
                        }),
                )
                .children(badge)
                .child(ui::gives_way(TILE, ui::mark(&agent.cli, 12., cx)))
                // Centred on the mark it takes the place of, clear of a clash badge beside it.
                .children(stop.map(|stop| ui::hover_actions(TILE).right(px(-6.)).child(stop))),
        )
        .child(
            div()
                .h(px(16.))
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(dot)
                .child(
                    ui::mono(line.word, TEXT_3XS_H, cx)
                        .flex_none()
                        .text_color(line.tint),
                )
                .when(!line.rest.is_empty(), |row| {
                    row.child(
                        ui::mono(line.rest, TEXT_3XS_H, cx)
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(match quiet {
                                true => t.text_disabled,
                                false => t.text_secondary,
                            }),
                    )
                }),
        )
        .child(
            div()
                .h(px(16.))
                .flex()
                .items_center()
                .gap(SPACE_2H)
                .text_color(t.text_tertiary)
                .child(
                    ui::text(who, TEXT_3XS_H, FontWeight::NORMAL)
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis(),
                )
                .children(heavy.map(|memory| {
                    ui::text(memory, TEXT_3XS_H, FontWeight::NORMAL)
                        .flex_none()
                        .font_features(theme::tabular())
                        .text_color(t.warn)
                }))
                .children(spend.map(|spend| {
                    ui::text(spend, TEXT_3XS_H, FontWeight::NORMAL)
                        .flex_none()
                        .font_features(theme::tabular())
                        .text_color(t.text_secondary)
                })),
        )
        .into_any_element()
}

/// What waits in line, under a wall's band or over the map, each with Start now and Cancel.
pub(super) fn queue(
    view: &SwarmSafetyView,
    queued: &[&QueuedSpawnView],
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let why = (view.governor.throttle_reason.clone())
        .or_else(|| queued.first().map(|first| first.reason.clone()))
        .unwrap_or_default();
    let chips = queued.iter().map(|spawn| {
        let (go, drop) = (spawn.id.clone(), spawn.id.clone());
        let from = (spawn.lead_name.as_ref())
            .map(|lead| t!("asked for by {name}", name = model::named(Some(lead))));
        div()
            .flex_none()
            .h(px(24.))
            .pl(SPACE_2)
            .pr(px(3.))
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .rounded(radius_2())
            .border(theme::border())
            .border_color(t.border)
            .children((spawn.cli.as_ref()).map(|cli| ui::mark_tinted(cli, 12., t.text_tertiary)))
            .child(
                ui::text(spawn.title.clone(), TEXT_2XS, FontWeight::MEDIUM)
                    .max_w(px(220.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(t.text_secondary),
            )
            .children(from.map(|from| {
                ui::text(from, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary)
            }))
            .child(
                Button::new(
                    SharedString::from(format!("swarm-force-{go}")),
                    t!("Start now"),
                    Variant::Ghost,
                )
                .sized(18., 6., TEXT_2XS)
                .tooltip(t!("Start it now, past the limit that holds it"))
                .on_click(cx.listener(move |bench, _, _, cx| bench.force_spawn(go.clone(), cx))),
            )
            .child(
                IconButton::new(
                    SharedString::from(format!("swarm-cancel-{drop}")),
                    Icon::Close,
                    t!("Cancel this spawn"),
                )
                .compact()
                .on_click(cx.listener(move |bench, _, _, cx| bench.cancel_spawn(drop.clone(), cx))),
            )
    });
    div()
        .min_h(px(26.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(SPACE_2)
        .child(ui::icon(Icon::Hourglass, 12.).text_color(t.warn))
        .child(
            ui::text(
                match why.is_empty() {
                    true => t!("Waiting for room:").to_owned(),
                    false => t!("{why}, so these wait:", why = ui::sentence_case(&why)),
                },
                TEXT_XS,
                FontWeight::NORMAL,
            )
            .text_color(t.text_secondary),
        )
        .children(chips)
        .into_any_element()
}
