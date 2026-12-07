//! The faces of the person's teammates, where each stands now: a pile on the top bar, a row
//! in the side rail, and the list both open.

use gpui_kit::base::{Button as BaseButton, Popover};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, img, px, Anchor, AnyElement, App, Context, Entity, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
};
use sikemux_calls::call;
use sikemux_view::layout::PaneKind;
use sikemux_view::teammates::{
    PresenceState, TeamPresence, TeamPresenceParams, Teammate, TeammatePresence,
};

use crate::core::Target;
use crate::icons::Icon;
use crate::picture::{Picture, Remote};
use crate::theme::{self, radius_2, radius_4, Tokens, SPACE_1, SPACE_1H};
use crate::ui::{self, Clicks};
use crate::workbench::{Strip, Workbench};

const POPOVER_WIDTH: f32 = 292.;
const PILE_FACE: f32 = 22.;
const PILE_OVERLAP: f32 = 5.;
const PILE_RING: f32 = 2.;
const PILE_SHOWN: usize = 3;
const ROW_FACE: f32 = 24.;
const RAIL_FACE: f32 = 18.;

/// The team as the core last said it, and whose work the list has open.
#[derive(Default)]
pub struct Team {
    shown: Option<TeamPresence>,
    opened: Option<String>,
    asking: bool,
    again: bool,
}

impl Team {
    fn opened(&self) -> Option<&TeammatePresence> {
        let member = self.opened.as_deref()?;
        (self.shown.as_ref()?.people.iter()).find(|teammate| teammate.person.member == member)
    }
}

/// Asks the core where the team stands, once at a time: a change heard while asking asks again.
pub(crate) fn moved(bench: &Workbench, cx: &mut App) {
    let team = bench.team.clone();
    let target = Target::here(&bench.asks);
    let project = bench.project().map(|project| project.id.clone());
    refresh(team, target, project, cx);
}

fn refresh(team: Entity<Team>, target: Target, project: Option<String>, cx: &mut App) {
    let busy = team.update(cx, |team, _| {
        team.again = team.asking;
        std::mem::replace(&mut team.asking, true)
    });
    if busy {
        return;
    }
    ask(team, target, project, cx);
}

fn ask(team: Entity<Team>, target: Target, project: Option<String>, cx: &mut App) {
    let asked = target.request_typed::<call::TeamPresence>(TeamPresenceParams {
        project: project.clone(),
    });
    cx.spawn(async move |cx| {
        let heard = asked.await;
        let again = team.update(cx, |team, cx| {
            if let Ok(shown) = heard {
                if team.shown != shown {
                    team.shown = shown;
                    cx.notify();
                }
            }
            team.asking = std::mem::take(&mut team.again);
            team.asking
        });
        if again {
            cx.update(|cx| ask(team, target, project, cx));
        }
    })
    .detach();
}

/// The bar's pile of up to three faces, those who need the person first, the rest a muted
/// count after them; none outside an org.
pub(crate) fn pile(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let shown = bench.team.read(cx).shown.clone()?;
    if shown.people.is_empty() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let hover = t.surface_hover;
    let resting_ring = t.surface_sunken;
    let hover_ring = t.surface_sunken.blend(hover);
    let more = shown.people.len().saturating_sub(PILE_SHOWN);
    let faces = stack(
        &shown.people,
        Stack {
            size: PILE_FACE,
            ring: PILE_RING,
            overlap: PILE_OVERLAP,
            ring_color: resting_ring,
            hover_ring,
        },
        bench,
        cx,
    );
    let words = tip(&shown);
    let weak = cx.entity().downgrade();
    let team = bench.team.clone();
    let opened = popover_of("team-pile-popover", Anchor::TopRight, &team, &weak).trigger_with(
        move |open, _, _| {
            BaseButton::new("team-pile")
                .accessibility_label(words.clone())
                .group("team-pile")
                .h(px(26.))
                .pl(px(2.))
                .pr(px(if more > 0 { 7. } else { 2. }))
                .flex()
                .items_center()
                .gap(px(4.))
                .rounded_full()
                .cursor_pointer()
                .when(!open, |pile| pile.tooltip(ui::tooltip(words.clone())))
                .map(|pile| match open {
                    true => pile.bg(hover),
                    false => pile.hover(move |style| style.bg(hover)),
                })
                .child(faces)
                .when(more > 0, |pile| {
                    pile.child(
                        ui::text(format!("+{more}"), theme::TEXT_XS, FontWeight::MEDIUM)
                            .font_features(theme::tabular())
                            .text_color(t.text_tertiary),
                    )
                })
                .into_any_element()
        },
    );
    Some(opened.into_any_element())
}

/// The side rail's one row for the team, opening the same list as the bar's pile.
pub(crate) fn rail_row(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let shown = bench.team.read(cx).shown.clone()?;
    if shown.people.is_empty() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let hover = t.surface_hover;
    let ring = t.surface;
    let faces = stack(
        &shown.people,
        Stack {
            size: RAIL_FACE,
            ring: 1.5,
            overlap: 5.,
            ring_color: ring,
            hover_ring: ring,
        },
        bench,
        cx,
    );
    let mark = ui::org_mark(&shown.org_name, &shown.org, 16., cx);
    let online = shown.online();
    let more = shown.people.len().saturating_sub(PILE_SHOWN);
    let org_name: SharedString = shown.org_name.clone().into();
    let weak = cx.entity().downgrade();
    let team = bench.team.clone();
    let opened = popover_of("team-rail-popover", Anchor::BottomLeft, &team, &weak).trigger_with(
        move |open, _, _| {
            BaseButton::new("team-rail-row")
                .accessibility_label(org_name.clone())
                .mx(SPACE_1H)
                .h(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(radius_2())
                .cursor_pointer()
                .map(|row| match open {
                    true => row.bg(hover),
                    false => row.hover(move |style| style.bg(hover)),
                })
                .child(mark)
                .child(
                    ui::text(org_name.clone(), theme::TEXT_SM, FontWeight::MEDIUM)
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(t.text_secondary),
                )
                .child(faces)
                .when(more > 0, |row| {
                    row.child(
                        ui::text(format!("+{more}"), theme::TEXT_3XS, FontWeight::MEDIUM)
                            .font_features(theme::tabular())
                            .text_color(t.text_tertiary),
                    )
                })
                .child(
                    ui::text(
                        t!("{count} online", count = online),
                        theme::TEXT_3XS,
                        FontWeight::NORMAL,
                    )
                    .font_features(theme::tabular())
                    .text_color(t.text_tertiary),
                )
                .into_any_element()
        },
    );
    Some(div().pb(SPACE_1).child(opened).into_any_element())
}

fn tip(shown: &TeamPresence) -> SharedString {
    t!(
        "{org}, {count} online",
        org = shown.org_name,
        count = shown.online()
    )
    .into()
}

fn popover_of(
    id: &'static str,
    anchor: Anchor,
    team: &Entity<Team>,
    bench: &WeakEntity<Workbench>,
) -> Popover {
    let on_open = (team.clone(), bench.clone());
    let content = (team.clone(), bench.clone());
    Popover::new(id)
        .anchor(anchor)
        .offset(SPACE_1H)
        .on_open_change(move |open, _, cx| {
            let (team, bench) = &on_open;
            team.update(cx, |team, _| team.opened = None);
            if *open {
                if let Some(bench) = bench.upgrade() {
                    let read = bench.read(cx);
                    let target = Target::here(&read.asks);
                    let project = read.project().map(|project| project.id.clone());
                    refresh(team.clone(), target, project, cx);
                }
            }
        })
        .content(move |_, _, cx| {
            let (team, bench) = content;
            let dismiss = ui::list_picker::dismiss(cx.entity());
            list(&team, &bench, dismiss, cx)
        })
}

fn list(
    team: &Entity<Team>,
    bench: &WeakEntity<Workbench>,
    dismiss: ui::list_picker::Dismiss,
    cx: &mut App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let Some(bench_entity) = bench.upgrade() else {
        return div().into_any_element();
    };
    let read = team.read(cx);
    let Some(shown) = read.shown.clone() else {
        return div().into_any_element();
    };
    let opened = read.opened().cloned();
    let frame = div()
        .id("team-presence")
        .w(px(POPOVER_WIDTH))
        .p(SPACE_1H)
        .flex()
        .flex_col()
        .bg(t.surface_overlay)
        .backdrop_blur(px(20.))
        .border(theme::border())
        .border_color(t.line)
        .rounded(radius_4())
        .shadow(t.shadow_float());
    let body = match opened {
        Some(teammate) => work_of(&teammate, team, &t, bench_entity.read(cx), cx),
        None => {
            let rows: Vec<AnyElement> = (shown.people.iter())
                .map(|teammate| row(teammate, team, bench, &dismiss, bench_entity.read(cx), cx))
                .collect();
            div()
                .flex()
                .flex_col()
                .child(head(&shown, cx))
                .children(rows)
                .into_any_element()
        }
    };
    frame.child(body).into_any_element()
}

fn head(shown: &TeamPresence, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .h(px(34.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(ui::org_mark(&shown.org_name, &shown.org, 16., cx))
        .child(
            ui::text(shown.org_name.clone(), theme::TEXT_SM, FontWeight::SEMIBOLD)
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(t.text_primary),
        )
        .child(
            ui::text(
                t!("{count} online", count = shown.online()),
                theme::TEXT_XS,
                FontWeight::NORMAL,
            )
            .font_features(theme::tabular())
            .text_color(t.text_tertiary),
        )
        .into_any_element()
}

fn row(
    teammate: &TeammatePresence,
    team: &Entity<Team>,
    bench: &WeakEntity<Workbench>,
    dismiss: &ui::list_picker::Dismiss,
    read: &Workbench,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let hover = t.surface_hover;
    let ring = t.surface_overlay;
    let member = teammate.person.member.clone();
    let group: SharedString = format!("team-row-{member}").into();
    let (line, line_color) = line_of(teammate, &t);
    let away = teammate.state == PresenceState::Away;
    let opening = team.clone();
    let opened_member = member.clone();
    let send = front_chat(read).map(|(agent_id, project)| {
        let bench = bench.clone();
        let dismiss = dismiss.clone();
        let member = member.clone();
        let hover_strong = t.surface_active;
        BaseButton::new(SharedString::from(format!("team-send-{member}")))
            .accessibility_label(t!("Send this chat to {name}", name = teammate.person.name))
            .size(px(24.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(radius_2())
            .invisible()
            .group_hover(group.clone(), |style| style.visible())
            .hover(move |style| style.bg(hover_strong))
            .tooltip(ui::tooltip(t!(
                "Send this chat to {name}",
                name = teammate.person.name
            )))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                dismiss(window, cx);
                let subject = crate::send_to::SendSubject::Chat {
                    agent_id: agent_id.clone(),
                    project: project.clone(),
                };
                let member = member.clone();
                bench
                    .update(cx, |bench, cx| {
                        bench.open_send_to_member(subject, member, window, cx)
                    })
                    .ok();
            })
            .child(ui::icon(Icon::Share, 12.5).text_color(t.text_secondary))
    });
    div()
        .id(SharedString::from(format!("team-row-{member}")))
        .group(group)
        .h(px(38.))
        .pl(px(8.))
        .pr(px(5.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(radius_2())
        .hover(move |style| style.bg(hover))
        .clicks(move |_, _, cx| {
            let member = opened_member.clone();
            opening.update(cx, |team, cx| {
                team.opened = Some(member);
                cx.notify();
            });
        })
        .child(face(teammate, ROW_FACE, read, ring, ring, cx))
        .child(
            ui::text(
                teammate.person.name.clone(),
                theme::TEXT_SM,
                FontWeight::MEDIUM,
            )
            .flex_none()
            .text_color(if away {
                t.text_secondary
            } else {
                t.text_primary
            }),
        )
        .child(
            ui::text(line, theme::TEXT_XS, FontWeight::NORMAL)
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(line_color),
        )
        .children(send)
        .child(
            ui::icon(Icon::Chevron, 10.)
                .text_color(t.icon_quiet)
                .mr(px(4.)),
        )
        .into_any_element()
}

/// What a teammate's row says after their name, and in what colour.
fn line_of(teammate: &TeammatePresence, t: &Tokens) -> (SharedString, Hsla) {
    let about = teammate.about.clone();
    match teammate.state {
        PresenceState::Asking => (
            about.unwrap_or_else(|| t!("asking you").to_owned()).into(),
            t.accent,
        ),
        PresenceState::Waiting => (
            about
                .unwrap_or_else(|| t!("waiting on you").to_owned())
                .into(),
            t.warn,
        ),
        PresenceState::Active => {
            let line = match teammate.work.as_slice() {
                [] => t!("online").to_owned(),
                [only] => only.intent.clone().unwrap_or_else(|| only.agent.clone()),
                more => t!("{count} agents at work", count = more.len()),
            };
            (line.into(), t.text_tertiary)
        }
        PresenceState::Away => (t!("away").into(), t.text_tertiary),
    }
}

fn work_of(
    teammate: &TeammatePresence,
    team: &Entity<Team>,
    t: &Tokens,
    read: &Workbench,
    cx: &App,
) -> AnyElement {
    let hover = t.surface_hover;
    let closing = team.clone();
    let (line, line_color) = line_of(teammate, t);
    let back = div()
        .id("team-back")
        .h(px(40.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(radius_2())
        .hover(move |style| style.bg(hover))
        .clicks(move |_, _, cx| {
            closing.update(cx, |team, cx| {
                team.opened = None;
                cx.notify();
            });
        })
        .child(ui::icon(Icon::ArrowLeft, 12.).text_color(t.text_tertiary))
        .child(face(
            teammate,
            ROW_FACE,
            read,
            t.surface_overlay,
            t.surface_overlay,
            cx,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    ui::text(
                        teammate.person.name.clone(),
                        theme::TEXT_SM,
                        FontWeight::MEDIUM,
                    )
                    .text_color(t.text_primary),
                )
                .child(
                    ui::text(line, theme::TEXT_XS, FontWeight::NORMAL)
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(line_color),
                ),
        );
    let rows: Vec<AnyElement> = (teammate.work.iter())
        .map(|work| {
            div()
                .min_h(px(30.))
                .px(px(8.))
                .py(px(5.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().size(px(6.)).flex_none().rounded_full().bg(t.live))
                .child(
                    ui::text(work.agent.clone(), theme::TEXT_SM, FontWeight::MEDIUM)
                        .flex_none()
                        .text_color(t.text_primary),
                )
                .child(
                    ui::text(
                        work.intent
                            .clone()
                            .or(work.repo.clone())
                            .unwrap_or_default(),
                        theme::TEXT_XS,
                        FontWeight::NORMAL,
                    )
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(t.text_tertiary),
                )
                .into_any_element()
        })
        .collect();
    let quiet = match teammate.state {
        PresenceState::Away => Some(t!("Away, nothing shared right now")),
        _ if rows.is_empty() => Some(t!("No agent at work on a shared project")),
        _ => None,
    };
    div()
        .flex()
        .flex_col()
        .child(back)
        .child(div().mx(px(8.)).my(px(4.)).h(px(1.)).bg(t.line))
        .children(rows)
        .children(quiet.map(|words| {
            ui::text(words, theme::TEXT_XS, FontWeight::NORMAL)
                .px(px(8.))
                .py(px(8.))
                .text_color(t.text_tertiary)
        }))
        .into_any_element()
}

/// A teammate's picture, or their initials on a muted disc, with a dot for where they stand.
fn face(
    teammate: &TeammatePresence,
    size: f32,
    read: &Workbench,
    ring: Hsla,
    hover_ring: Hsla,
    cx: &App,
) -> AnyElement {
    let (_, inset) = dot_measure(size);
    div()
        .relative()
        .size(px(size))
        .flex_none()
        .child(round_disc(teammate, size, read))
        .children(
            dot(teammate, size, ring, hover_ring, cx).map(|dot| dot.left(px(inset)).top(px(inset))),
        )
        .into_any_element()
}

/// How far a face's status dot spills past its disc, right and down.
const DOT_SPILL: f32 = 1.5;
const DOT_RING: f32 = 1.5;

/// The outer size of a face's status dot, ring included, and how far in from the face's left
/// and top edges it starts.
fn dot_measure(size: f32) -> (f32, f32) {
    let outer = (size * 0.32).round() + DOT_RING * 2.;
    (outer, size + DOT_SPILL - outer)
}

fn round_disc(teammate: &TeammatePresence, size: f32, read: &Workbench) -> AnyElement {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .overflow_hidden()
        .when(teammate.state == PresenceState::Away, |disc| {
            disc.opacity(0.55)
        })
        .child(disc(&teammate.person, size, read))
        .into_any_element()
}

/// The dot for where a teammate stands, placed absolutely by the caller; away has none.
fn dot(
    teammate: &TeammatePresence,
    size: f32,
    ring: Hsla,
    hover_ring: Hsla,
    cx: &App,
) -> Option<gpui_kit::Div> {
    let t = Tokens::get(cx);
    let color = match teammate.state {
        PresenceState::Asking => t.accent,
        PresenceState::Waiting => t.warn,
        PresenceState::Active => t.live,
        PresenceState::Away => return None,
    };
    let (outer, _) = dot_measure(size);
    Some(
        div()
            .absolute()
            .size(px(outer))
            .rounded_full()
            .border(px(DOT_RING))
            .border_color(ring)
            .group_hover("team-pile", move |style| style.border_color(hover_ring))
            .bg(color),
    )
}

struct Stack {
    size: f32,
    ring: f32,
    overlap: f32,
    ring_color: Hsla,
    hover_ring: Hsla,
}

/// Up to three overlapping faces, the leftmost on top, with every status dot drawn above all
/// the faces so no neighbour or ring cuts into one.
fn stack(people: &[TeammatePresence], look: Stack, read: &Workbench, cx: &App) -> AnyElement {
    let shown = people.get(..PILE_SHOWN).unwrap_or(people);
    let ringed = look.size + look.ring * 2.;
    let step = ringed - look.overlap - look.ring * 2.;
    let width = ringed + step * shown.len().saturating_sub(1) as f32;
    let hover_ring = look.hover_ring;
    let rings = (shown.iter().enumerate().rev()).map(|(at, teammate)| {
        div()
            .absolute()
            .left(px(step * at as f32))
            .top_0()
            .size(px(ringed))
            .p(px(look.ring))
            .rounded_full()
            .bg(look.ring_color)
            .group_hover("team-pile", move |style| style.bg(hover_ring))
            .child(round_disc(teammate, look.size, read))
            .into_any_element()
    });
    let (_, inset) = dot_measure(look.size);
    let dots = (shown.iter().enumerate().rev()).filter_map(|(at, teammate)| {
        dot(teammate, look.size, look.ring_color, hover_ring, cx).map(|dot| {
            dot.left(px(step * at as f32 + look.ring + inset))
                .top(px(look.ring + inset))
                .into_any_element()
        })
    });
    div()
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(ringed))
        .children(rings.collect::<Vec<_>>())
        .children(dots.collect::<Vec<_>>())
        .into_any_element()
}

fn disc(person: &Teammate, size: f32, read: &Workbench) -> AnyElement {
    if let Some(url) = &person.picture {
        return img(
            Picture::Remote(Remote::new(url.clone(), read.asks.clone())).source_at(px(size))
        )
        .size(px(size))
        .rounded_full()
        .into_any_element();
    }
    let hue = ui::hue_of(&person.member);
    let parts: Vec<&str> = person.name.split_whitespace().collect();
    let letters: String = match parts.as_slice() {
        [] => "?".into(),
        [only] => only.chars().take(1).collect(),
        [first, .., last] => first.chars().take(1).chain(last.chars().take(1)).collect(),
    };
    div()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(gpui_kit::hsla(hue, 0.12, 0.18, 1.))
        .text_color(gpui_kit::hsla(hue, 0.26, 0.76, 1.))
        .text_size(px((size * 0.44).round()))
        .font_weight(FontWeight::SEMIBOLD)
        .child(letters.to_uppercase())
        .into_any_element()
}

/// The chat in front, which a row's Send hands to that teammate.
fn front_chat(read: &Workbench) -> Option<(String, Option<String>)> {
    let project = read.project()?;
    let strip = Strip::Project(project.id.clone());
    let agent = read
        .front_tab(&strip)
        .and_then(|tab| crate::tabs::shows(tab, PaneKind::Agent))?;
    Some((
        agent.clone(),
        Some(project.path.to_string_lossy().into_owned()),
    ))
}
