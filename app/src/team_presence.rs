//! The faces of the person's teammates, where each stands now: a pile on the top bar and the
//! list it opens, and how many of each org's people are online.

use gpui_kit::base::{Button as BaseButton, Popover};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, img, px, Anchor, AnyElement, App, Context, Entity, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
};
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_view::layout::PaneKind;
use sikemux_view::teammates::{
    OrgOnline, PresenceState, TeamPresence, TeamPresenceParams, Teammate, TeammatePresence,
};

use crate::core::Target;
use crate::icons::Icon;
use crate::picture::{Picture, Remote};
use crate::theme::{self, radius_2, radius_4, Tokens, SPACE_1H};
use crate::ui::{self, Clicks};
use crate::workbench::{Strip, Workbench};

const POPOVER_WIDTH: f32 = 292.;
const PILE_FACE: f32 = 22.;
const PILE_OVERLAP: f32 = 5.;
const PILE_RING: f32 = 2.;
const PILE_SHOWN: usize = 3;
const ROW_FACE: f32 = 24.;

/// The team as the core last said it, and whose work the list has open.
#[derive(Default)]
pub struct Team {
    shown: Option<TeamPresence>,
    online: Vec<OrgOnline>,
    opened: Option<String>,
    front: TeamPresenceParams,
    asking: bool,
    again: bool,
}

impl Team {
    /// How many of org `org`'s people are online now.
    pub(crate) fn online_in(&self, org: &str) -> usize {
        (self.online.iter())
            .find(|online| online.org == org)
            .map_or(0, |online| online.online)
    }

    /// Org `org`'s people where each stands now, known while the window has that org in front.
    pub(crate) fn people_in(&self, org: &str) -> &[TeammatePresence] {
        match &self.shown {
            Some(shown) if shown.org == org => &shown.people,
            _ => &[],
        }
    }

    fn opened(&self) -> Option<&TeammatePresence> {
        let member = self.opened.as_deref()?;
        (self.shown.as_ref()?.people.iter()).find(|teammate| teammate.person.member == member)
    }
}

/// Asks the core where the team stands, once at a time: a change heard while asking asks again.
pub(crate) fn moved(bench: &Workbench, cx: &mut App) {
    refresh(
        bench.team.clone(),
        Target::here(&bench.asks),
        front(bench),
        cx,
    );
}

/// Asks again when the project or workspace in front is no longer the one last asked about.
pub(crate) fn front_moved(bench: &Workbench, cx: &mut App) {
    if bench.team.read(cx).front != front(bench) {
        moved(bench, cx);
    }
}

/// What the window has in front, whose org's people the bar shows.
fn front(bench: &Workbench) -> TeamPresenceParams {
    TeamPresenceParams {
        project: bench.project().map(|project| project.id.clone()),
        space: bench.shown_space(),
    }
}

fn refresh(team: Entity<Team>, target: Target, front: TeamPresenceParams, cx: &mut App) {
    let busy = team.update(cx, |team, _| {
        team.front = front.clone();
        team.again = team.asking;
        std::mem::replace(&mut team.asking, true)
    });
    if busy {
        return;
    }
    ask(team, target, front, cx);
}

fn ask(team: Entity<Team>, target: Target, front: TeamPresenceParams, cx: &mut App) {
    let asked = target.request_typed::<call::TeamPresence>(front.clone());
    let counted = target.request_typed::<call::TeamOnline>(NoParams {});
    cx.spawn(async move |cx| {
        let heard = asked.await;
        let counted = counted.await;
        let again = team.update(cx, |team, cx| {
            if let Ok(shown) = heard {
                if team.shown != shown {
                    team.shown = shown;
                    cx.notify();
                }
            }
            if let Ok(online) = counted {
                if team.online != online {
                    team.online = online;
                    cx.notify();
                }
            }
            team.asking = std::mem::take(&mut team.again);
            team.asking.then(|| team.front.clone())
        });
        if let Some(front) = again {
            cx.update(|cx| ask(team, target, front, cx));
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
    let opened = popover_of(&team, &weak).trigger_with(move |open, _, _| {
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
    });
    Some(opened.into_any_element())
}

fn tip(shown: &TeamPresence) -> SharedString {
    t!(
        "{org}, {count} online",
        org = shown.org_name,
        count = shown.online()
    )
    .into()
}

fn popover_of(team: &Entity<Team>, bench: &WeakEntity<Workbench>) -> Popover {
    let on_open = (team.clone(), bench.clone());
    let content = (team.clone(), bench.clone());
    Popover::new("team-pile-popover")
        .anchor(Anchor::TopRight)
        .offset(SPACE_1H)
        .on_open_change(move |open, _, cx| {
            let (team, bench) = &on_open;
            team.update(cx, |team, _| team.opened = None);
            if *open {
                if let Some(bench) = bench.upgrade() {
                    let read = bench.read(cx);
                    refresh(team.clone(), Target::here(&read.asks), front(read), cx);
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
    let body = match &opened {
        Some(teammate) => work_of(teammate, team, &t, bench_entity.read(cx), cx),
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
    let to = opened.as_ref().map(|teammate| &teammate.person);
    frame
        .child(body)
        .child(div().mx(px(8.)).my(px(4.)).h(px(1.)).bg(t.line))
        .child(ask_for_work(to, bench, &dismiss, &t))
        .into_any_element()
}

/// A teammate as a chip: their face with where they stand and their first name, muted when they
/// are away. A click starts a work request to them.
pub(crate) fn chip(
    teammate: &TeammatePresence,
    bench: &WeakEntity<Workbench>,
    read: &Workbench,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let (hover, edge) = (t.surface_hover, t.border_strong);
    let away = teammate.state == PresenceState::Away;
    let name = teammate.person.name.clone();
    let first = name.split_whitespace().next().unwrap_or(&name).to_owned();
    let (bench, member) = (bench.clone(), teammate.person.member.clone());
    BaseButton::new(SharedString::from(format!("team-chip-{member}")))
        .accessibility_label(t!("Send {name} a work request", name = name))
        .h(px(26.))
        .pl(px(3.))
        .pr(px(10.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(7.))
        .rounded_full()
        .border(theme::border())
        .border_color(t.border)
        .bg(t.surface_raised)
        .text_size(theme::ui_text(12.))
        .text_color(if away {
            t.text_tertiary
        } else {
            t.text_primary
        })
        .hover(move |style| style.bg(hover).border_color(edge))
        .tooltip(ui::tooltip(match away {
            true => t!("{name} is away. Send them a work request", name = first),
            false => t!("{name} is online. Send them a work request", name = first),
        }))
        .on_click(move |_, window, cx| {
            open_work_request(Some(member.clone()), &bench, window, cx);
        })
        .child(face(
            teammate,
            18.,
            read,
            t.surface_raised,
            t.surface_raised,
            cx,
        ))
        .child(first)
        .into_any_element()
}

/// Opens a work request to `member`, or to whoever is picked next with none.
pub(crate) fn open_work_request(
    member: Option<String>,
    bench: &WeakEntity<Workbench>,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) {
    let _ = bench.update(cx, |bench, cx| {
        let subject = crate::send_to::SendSubject::work_request(bench);
        match member {
            Some(member) => bench.open_send_to_member(subject, member, window, cx),
            None => bench.open_send_to_teammate(subject, window, cx),
        }
    });
}

/// The list's foot: one click to a work request, for the teammate opened or one picked next.
fn ask_for_work(
    to: Option<&Teammate>,
    bench: &WeakEntity<Workbench>,
    dismiss: &ui::list_picker::Dismiss,
    t: &Tokens,
) -> AnyElement {
    let (hover, ink) = (t.surface_hover, t.text_primary);
    let words = match to {
        Some(person) => t!(
            "Send {name} a work request",
            name = person.name.split_whitespace().next().unwrap_or_default()
        ),
        None => t!("Send work request").to_owned(),
    };
    let (bench, dismiss) = (bench.clone(), dismiss.clone());
    let member = to.map(|person| person.member.clone());
    BaseButton::new("team-work-request")
        .accessibility_label(words.clone())
        .h(px(32.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(radius_2())
        .text_size(theme::ui_text(theme::TEXT_SM))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text_secondary)
        .hover(move |style| style.bg(hover).text_color(ink))
        .on_click(move |_, window, cx| {
            dismiss(window, cx);
            open_work_request(member.clone(), &bench, window, cx);
        })
        .child(
            div()
                .w(px(ROW_FACE))
                .flex()
                .flex_none()
                .justify_center()
                .child(ui::icon(Icon::Briefcase, 13.).text_color(t.text_tertiary)),
        )
        .child(words)
        .into_any_element()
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
    let hover_strong = t.surface_active;
    let on_hover = |id: String, mark: Icon, words: String| {
        BaseButton::new(SharedString::from(id))
            .accessibility_label(words.clone())
            .size(px(24.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(radius_2())
            .invisible()
            .group_hover(group.clone(), |style| style.visible())
            .hover(move |style| style.bg(hover_strong))
            .tooltip(ui::tooltip(words))
            .child(ui::icon(mark, 12.5).text_color(t.text_secondary))
    };
    let ask = {
        let (bench, dismiss, member) = (bench.clone(), dismiss.clone(), member.clone());
        on_hover(
            format!("team-work-{member}"),
            Icon::Briefcase,
            t!("Send {name} a work request", name = teammate.person.name),
        )
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            dismiss(window, cx);
            open_work_request(Some(member.clone()), &bench, window, cx);
        })
    };
    let send = front_chat(read).map(|(agent_id, project)| {
        let (bench, dismiss, member) = (bench.clone(), dismiss.clone(), member.clone());
        on_hover(
            format!("team-send-{member}"),
            Icon::Send,
            t!("Send this chat to {name}", name = teammate.person.name),
        )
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
        .child(ask)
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
        .child(hairline(size, cx).left(px(-HAIRLINE)).top(px(-HAIRLINE)))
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

const HAIRLINE: f32 = 1.;

/// The thin circle just outside a face's disc, kept undimmed so dark or away pictures keep an
/// edge against the bar and popover.
fn hairline(size: f32, cx: &App) -> gpui_kit::Div {
    div()
        .absolute()
        .size(px(size + HAIRLINE * 2.))
        .rounded_full()
        .border(px(HAIRLINE))
        .border_color(Tokens::get(cx).border_strong)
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
            .child(
                hairline(look.size, cx)
                    .left(px(look.ring - HAIRLINE))
                    .top(px(look.ring - HAIRLINE)),
            )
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
