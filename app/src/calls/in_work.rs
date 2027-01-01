//! An open ask as its Work shows it: on the Work's own page with no card around it, settled from
//! the one composer under that page.

use gpui_kit::{AnyElement, ClickEvent, Div, Role, StatefulInteractiveElement, TestSupportExt};
use sikemux_view::calls::{
    ApprovalPreview, ApprovalRecipient, ApprovalRecipientRole, ApprovalRecipientScope, CallOption,
};

use super::page::{
    link_tile, turns_down, what_runs_block, work_files, work_stands, work_tag, ACCEPT,
};
use super::reply::Settles;
use super::*;
use crate::picture::Picture;
use crate::ui::{selectable, Clicks as _};

/// Under this width the pictures of a choice stand one over another.
const PICTURES_ROOMY: f32 = 520.;
/// The tallest a picture on the ask stands.
const PICTURE_TALLEST: f32 = 212.;
const SETTLE_HEIGHT: f32 = 30.;
/// The most lines of evidence shown whole, and how many of a longer list stand until the rest is
/// asked for, so the choices stay in sight.
const EVIDENCE_WHOLE: usize = 3;
const EVIDENCE_FIRST: usize = 2;

/// Whether `call` is answered by one of a few named ways, which stand in the composer, in place
/// of a choice over it.
pub(super) fn in_ways(call: &PersonCall) -> bool {
    let named = |option: &CallOption| option.id == ACCEPT || turns_down(&option.id);
    is_notice(call)
        || call.org_project_request.is_some()
        || (call.is_work_request() && !call.options.is_empty() && call.options.iter().all(named))
}

/// The option ⌘⏎ takes for a `call` answered in ways.
pub(super) fn first_way(call: &PersonCall) -> Option<String> {
    if !in_ways(call) {
        return None;
    }
    if call.org_project_request.is_some() {
        return Some("approve".to_owned());
    }
    (call.options.iter().find(|option| option.id == ACCEPT))
        .or_else(|| call.options.first())
        .map(|option| option.id.clone())
}

/// The buttons that settle `call` from the composer named `owner`, the last of them what ⌘⏎ does.
/// None while there is nothing to settle it with.
pub(super) fn settle_buttons(
    call: &PersonCall,
    settles: &Settles,
    (written, roomy): (bool, bool),
    owner: &str,
    keys: Div,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
) -> Vec<AnyElement> {
    // Nothing to settle until the new version is here, but by words or after "Answer anyway".
    if settles.waiting && !written {
        return Vec::new();
    }
    let button = |option: Option<&str>, words: SharedString, variant: Variant| {
        let (bench, id, owner) = (bench.clone(), call.id.clone(), owner.to_owned());
        let option = option.map(str::to_owned);
        Button::new(
            SharedString::from(format!(
                "work-settle-{}-{}",
                option.as_deref().unwrap_or("go"),
                call.id
            )),
            words,
            variant,
        )
        .sized(SETTLE_HEIGHT, 12., 12.5)
        .disabled(settles.sending)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            let _ = bench.update(cx, |bench, cx| {
                bench.settle_with(&id, &owner, option.as_deref(), window, cx)
            });
        })
    };
    let keys = keys.text_color(match settles.sending {
        true => t.text_tertiary,
        false => t.on_accent,
    });
    if in_ways(call) {
        let Some(first) = first_way(call) else {
            return Vec::new();
        };
        if is_notice(call) {
            let seen = button(Some(&first), t!("Got it").into(), Variant::Primary);
            return vec![seen.trail(keys).into_any_element()];
        }
        if let Some(request) = &call.org_project_request {
            let change = crate::org_requests::can_change(request).then(|| {
                let (bench, id) = (bench.clone(), call.id.clone());
                Button::new(
                    SharedString::from(format!("work-change-{}", call.id)),
                    t!("Change & Approve…"),
                    Variant::Outline,
                )
                .sized(SETTLE_HEIGHT, 12., 12.5)
                .disabled(settles.sending)
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let _ =
                        bench.update(cx, |bench, cx| bench.review_asked_request(&id, window, cx));
                })
                .into_any_element()
            });
            let reject = button(Some("reject"), t!("Reject").into(), Variant::Ghost);
            let approve = button(Some(&first), t!("Approve").into(), Variant::Primary);
            return std::iter::once(reject.into_any_element())
                .chain(change)
                .chain([approve.trail(keys).into_any_element()])
                .collect();
        }
        let way = |option: &CallOption, variant| {
            let button = button(Some(&option.id), option.label.clone().into(), variant);
            match option.detail.clone() {
                Some(detail) => button.tooltip(detail),
                None => button,
            }
        };
        let last = (call.options.iter())
            .find(|option| option.id == first)
            .map(|option| way(option, Variant::Primary).trail(keys).into_any_element());
        return (call.options.iter())
            .filter(|option| option.id != first)
            .map(|option| way(option, Variant::Ghost).into_any_element())
            .chain(last)
            .collect();
    }
    let chosen = (settles.chosen.as_ref())
        .and_then(|id| call.options.iter().find(|option| &option.id == id));
    let words: SharedString = match chosen {
        // What an approval sets off is named by its own words, so the button says it again.
        Some(option) if call.approval_preview.is_some() => option.label.clone().into(),
        Some(_) if written && roomy => t!("Go with this and my note").into(),
        Some(_) => t!("Go with this").into(),
        None if written && !call.settles_on_a_pick() => t!("Answer").into(),
        None => return Vec::new(),
    };
    vec![button(None, words, Variant::Primary)
        .trail(keys)
        .into_any_element()]
}

/// The option chosen, held in the composer that settles it until `clear` lets it go.
pub(super) fn choice_chip(
    option: &CallOption,
    clear: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    t: &Tokens,
) -> AnyElement {
    let hover = t.text_primary;
    div()
        .h(px(24.))
        .max_w_full()
        .min_w_0()
        .pl(px(8.))
        .pr(px(4.))
        .flex()
        .items_center()
        .gap(px(7.))
        .rounded(radius_2())
        .bg(t.surface_hover.opacity(0.65))
        .border(theme::border())
        .border_color(t.line_soft)
        .text_size(theme::ui_text(12.))
        .text_color(t.text_primary)
        .child(div().size(px(12.)).child(radio(true, t)))
        .child(div().min_w_0().truncate().child(option.label.clone()))
        .child(
            BaseButton::new("work-choice-clear")
                .size(px(18.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .text_color(t.text_tertiary)
                .hover(move |style| style.text_color(hover))
                .tooltip(ui::tooltip(t!("Clear this choice")))
                .on_click(clear)
                .child(ui::icon(Icon::Close, 9.)),
        )
        .into_any_element()
}

impl Workbench {
    /// Moves between the choices of call `id` when `event` is a key that does: a digit or an
    /// arrow. No key settles it here but the one its composer shows.
    pub(crate) fn choice_key(
        &mut self,
        id: &str,
        event: &gpui_kit::KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let press = match event.keystroke.key.as_str() {
            "up" => Press::Up,
            "down" => Press::Down,
            digit => match digit.parse::<usize>() {
                Ok(digit @ 1..=9) => Press::Choose(digit - 1),
                _ => return false,
            },
        };
        self.press_call(id, press, window, cx)
    }
}

/// One more ask open on a Work, on a line: who asks, the question, and its age or when it comes
/// back. A click has the Work show it, through `show`. It lights up to the round corners of the
/// frame it is the first or the last of.
pub(crate) fn also_row(
    call: &PersonCall,
    (first, last): (bool, bool),
    bench: &WeakEntity<Workbench>,
    show: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let hover = t.surface_hover;
    let snoozed = snoozed_pill(call);
    let (waking, id) = (bench.clone(), call.id.clone());
    let wake = snoozed.is_some().then(|| {
        Button::new(
            SharedString::from(format!("work-also-wake-{}", call.id)),
            t!("Unsnooze"),
            Variant::Ghost,
        )
        .sized(24., 8., 12.)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let _ = waking.update(cx, |bench, cx| bench.snooze_call(&id, None, cx));
        })
    });
    let face = match (&call.from_person, bench.upgrade()) {
        (Some(person), Some(bench)) => {
            crate::task_list::face(person, 16., &bench.read(cx).asks, cx).into_any_element()
        }
        (None, Some(bench)) => asker_mark(bench.read(cx), &call.asker, 14., cx).into_any_element(),
        _ => ui::mark(&call.asker.cli, 14., cx).into_any_element(),
    };
    let quiet = snoozed.is_some();
    let corner = theme::radius_3() - px(1.);
    div()
        .id(SharedString::from(format!("work-also-{}", call.id)))
        .role(gpui::Role::Button)
        .aria_label(plain_line(&call.question))
        .min_h(px(38.))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(theme::ui_text(theme::TEXT_SM))
        .when(first, |row| row.rounded_t(corner))
        .when(last, |row| row.rounded_b(corner))
        .hover(move |row| row.bg(hover))
        .clicks(move |_, window, cx| show(window, cx))
        .child(
            div()
                .size(px(16.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .child(face),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(match quiet {
                    true => t.text_secondary,
                    false => t.text_primary,
                })
                .child(plain_line(&call.question)),
        )
        .children(snoozed)
        .children(wake)
        .when(!quiet, |row| {
            row.child(
                div()
                    .flex_none()
                    .text_size(theme::ui_text(theme::TEXT_XS))
                    .child(updating::age(call, t)),
            )
        })
        .child(ui::icon(Icon::Chevron, 11.).text_color(t.text_tertiary))
        .into_any_element()
}

/// An open ask down the Work's own column, `room` wide: who asks, the question, what it rests on
/// with its artifacts, links and tabs as rows that open on the desk, then its choices.
pub(super) fn ask(
    call: &PersonCall,
    through: Through,
    prose: &prose::Prose<'_>,
    room: f32,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let Through { cards, .. } = through;
    let t = Tokens::get(cx).clone();
    let (chosen, sending, waiting, evidence_open) = {
        let cards = cards.read(cx);
        (
            cards.chosen(call),
            cards.sending(&call.id),
            cards.waits_for_update(call),
            cards.evidence_open(&call.id),
        )
    };
    let tail = aside(call, through, &t, cx);
    // No card here to take the pill's padding, so the pill itself stands on the column's edge.
    let who = who(call, through, None, Some(tail), cx).ml(px(0.));
    let sends = call.approval_preview.as_ref();
    // The core's words for an email or a post only repeat the letter below, once it has a body.
    let repeated = sends.is_some_and(|sends| {
        sends.body.is_some() && matches!(sends.kind.as_str(), "mail" | "external_publish")
    });
    let question = match sends.is_some_and(|sends| sends.kind == "mail") {
        true => div()
            .text_size(theme::ui_text(theme::TEXT_LG))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.text_primary)
            .child(t!("Send this email?")),
        false => prose.question("work-ask", &call.id, SPACE_2, window, cx),
    };
    let question = question.mt(SPACE_3);
    let stands = work_stands(call, &t).map(|line| line.mt(SPACE_1));
    let context = (prose.rendered.context.as_ref())
        .filter(|_| !repeated)
        .map(|context| {
            let id = SharedString::from(format!("work-ask-context-{}", call.id));
            let drawn = prose.pen.markdown(id, context, window, cx);
            prose.selectable(prose::block(drawn)).mt(SPACE_2)
        });
    let lines = prose.rendered.evidence.len();
    let folded = match lines > EVIDENCE_WHOLE {
        true => lines - EVIDENCE_FIRST,
        false => 0,
    };
    let evidence_shown = match evidence_open {
        true => lines,
        false => lines - folded,
    };
    let evidence: Vec<Div> = (prose.rendered.evidence.iter().enumerate())
        .take(evidence_shown)
        .map(|(ix, evidence)| {
            let id = SharedString::from(format!("work-ask-evidence-{ix}-{}", call.id));
            let style = &prose.styles.evidence;
            let drawn = (prose.pen).markdown_with(style, id, evidence, window, cx);
            let line = theme::ui_text(theme::TEXT_SM * 1.5);
            div()
                .mt(px(6.))
                .flex()
                .gap(SPACE_2)
                .child(
                    div()
                        .h(line)
                        .flex()
                        .flex_none()
                        .items_center()
                        .child(ui::icon(Icon::Check, 12.).text_color(t.text_tertiary)),
                )
                .child(prose.selectable(prose::block(drawn)).flex_1())
        })
        .collect();
    let more_evidence =
        (folded > 0).then(|| evidence_toggle(call, folded, evidence_open, cards, &t));
    let against = prose.against_row(
        SharedString::from(format!("work-ask-against-{}", call.id)),
        window,
        cx,
    );
    let mut in_pick = prose.against_in_pick(
        SharedString::from(format!("work-ask-in-pick-{}", call.id)),
        window,
        cx,
    );
    let letter = sends.map(|sends| letter(call, sends, &t));
    let runs = (call.action.as_deref()).map(|action| what_runs_block(call, action, &t));
    let held = attached(call, through, &t, cx);
    let pictures = evidence_pictures(call, room, through, &t);
    let across = match (call.options.iter()).any(|option| option.picture.is_some()) {
        true if room >= PICTURES_ROOMY => drawn_options(call).len().clamp(1, 3),
        _ => 1,
    };
    let tall = picture_height(room, across, 16.);
    let choices: Vec<AnyElement> = match in_ways(call) {
        true => Vec::new(),
        false => (drawn_options(call).iter())
            .map(|option| {
                let against = match call.pick.as_ref() == Some(&option.id) {
                    true => in_pick.take(),
                    false => None,
                };
                let state = (sending, waiting);
                let row = option_row(call, option, &chosen, state, against, cards, &t);
                let on = chosen.contains(&option.id);
                choice(call, option, on, row, tall, through, &t)
            })
            .collect(),
    };
    let choices = (!choices.is_empty()).then(|| {
        div()
            .mt(px(14.))
            .grid()
            .grid_cols(u16::try_from(across).unwrap_or(1))
            .gap(SPACE_2)
            .children(choices)
    });
    let updating = being_updated(call, waiting, through, cx);
    div()
        .flex()
        .flex_col()
        .child(who)
        .child(question)
        .children(stands)
        .children(context)
        .children(evidence)
        .children(more_evidence)
        .children(against.map(|against| div().mt(SPACE_2).child(against)))
        .children(letter)
        .children(held)
        .children(pictures)
        .children(runs.map(|runs| runs.mt(SPACE_3)))
        .children(updating)
        .children(choices)
        .children(
            (!waiting)
                .then(|| takeover(call, sending, through, cx))
                .flatten(),
        )
}

/// Shows the `folded` lines of evidence past the first ones, or puts them away again.
fn evidence_toggle(
    call: &PersonCall,
    folded: usize,
    open: bool,
    cards: &Entity<Cards>,
    t: &Tokens,
) -> Div {
    let words: SharedString = match open {
        true => t!("Show less").into(),
        false => t!("Show {count} more", count = folded).into(),
    };
    let (cards, id, ink) = (cards.clone(), call.id.clone(), t.text_primary);
    div().mt(px(6.)).pl(px(20.)).flex().child(
        div()
            .id(SharedString::from(format!("work-ask-evidence-more-{id}")))
            .role(Role::Button)
            .aria_label(words.clone())
            .test_support()
            .cursor_pointer()
            .text_size(theme::ui_text(theme::TEXT_SM))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.accent)
            .hover(move |it| it.text_color(ink))
            .child(words)
            .clicks(move |_, _, cx| {
                cx.stop_propagation();
                cards.update(cx, |cards, cx| cards.toggle_evidence(&id, cx));
            }),
    )
}

/// The quiet end of the line that says who asks: what the ask is, Snooze, and the rest of what
/// can be done with it.
fn aside(call: &PersonCall, through: Through, t: &Tokens, cx: &App) -> AnyElement {
    let bench = through.bench;
    let tag = snoozed_pill(call).or_else(|| work_tag(call, false, t));
    let (menu_bench, held) = (bench.clone(), call.clone());
    let more = ui::menu_button(
        SharedString::from(format!("work-ask-more-{}", call.id)),
        gpui_kit::Anchor::TopRight,
        ui::IconButton::new(
            SharedString::from(format!("work-ask-more-btn-{}", call.id)),
            Icon::More,
            t!("More"),
        ),
        move |mut popup, _, cx| {
            if held.can_forward() {
                let (bench, call) = (menu_bench.clone(), held.clone());
                popup = popup.item(
                    ui::MenuRow::new(t!("Send to teammate"))
                        .icon(Icon::Send)
                        .item(cx)
                        .on_click(move |_, window, cx| {
                            let subject = crate::send_to::SendSubject::Ask {
                                id: call.id.clone(),
                                project: (!call.project.is_empty()).then(|| call.project.clone()),
                                asker_name: call.asker.name.clone(),
                            };
                            let _ = bench.update(cx, |bench, cx| {
                                bench.open_send_to_teammate(subject, window, cx)
                            });
                        }),
                );
            }
            let (bench, id) = (menu_bench.clone(), held.id.clone());
            popup.item(
                ui::MenuRow::new(t!("Open ask"))
                    .icon(Icon::Bell)
                    .item(cx)
                    .on_click(move |_, _, cx| {
                        let _ = bench.update(cx, |bench, cx| bench.open_ask(&id, cx));
                    }),
            )
        },
    );
    div()
        .ml_auto()
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_1)
        // The dots stand on the column's edge, not the button's padding.
        .mr(px(-6.))
        .children(tag)
        .child(snooze_control(call, bench, "work-ask", 26., cx))
        .when(
            !call.asker.agent_id.is_empty() || call.can_forward(),
            |row| row.child(more),
        )
        .into_any_element()
}

/// What came with the ask, each a row that opens on the desk beside the Work.
fn attached(call: &PersonCall, through: Through, t: &Tokens, cx: &mut App) -> Option<Div> {
    let id = |kind: &str| SharedString::from(format!("work-ask-{kind}-{}", call.id));
    let pages = linked_page(id("pages"), call, None, through, cx);
    let link = (call.link.as_ref()).map(|link| link_tile(call, link, through, t));
    let tab = (call.tab.as_ref()).map(|tab| tab_tile(id("tab"), call, tab, None, through, t, cx));
    let front = front_row(id("front"), call, None, through, t, cx);
    let files = work_files(call, t, cx).map(IntoElement::into_any_element);
    let rows: Vec<AnyElement> = (pages.into_iter())
        .chain(link)
        .chain(tab)
        .chain(front)
        .chain(files)
        .collect();
    (!rows.is_empty()).then(|| {
        div()
            .mt(px(14.))
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .children(rows)
    })
}

/// How tall a picture stands with `across` of them in `room`, each `inset` in from its tile: the
/// shape of a laptop's screen, so a picture of one is shown whole.
fn picture_height(room: f32, across: usize, inset: f32) -> f32 {
    let across = across.max(1) as f32;
    let wide = (room - 8. * (across - 1.)) / across - inset;
    (wide / 1.6).clamp(0., PICTURE_TALLEST)
}

/// The pictures the ask rests on, side by side. A click only looks at one.
fn evidence_pictures(call: &PersonCall, room: f32, through: Through, t: &Tokens) -> Option<Div> {
    let shown: Vec<(&str, &str)> = (call.evidence.iter())
        .filter_map(|evidence| Some((evidence.picture.as_deref()?, evidence.what.as_str())))
        .collect();
    if shown.is_empty() {
        return None;
    }
    let across = match room >= PICTURES_ROOMY {
        true => shown.len().clamp(2, 3),
        false => shown.len().min(2),
    };
    let tiles = shown.into_iter().enumerate().map(|(ix, (path, what))| {
        let id = SharedString::from(format!("work-ask-picture-{}-{ix}", call.id));
        picture_tile(id, path, Fill::Cover, t)
            .w_full()
            .h(px(picture_height(room, across, 0.)))
            .children(label_words(what).map(picture_label))
            .clicks(looks_at(call, path, what, through))
    });
    Some(
        div()
            .mt(px(14.))
            .grid()
            .grid_cols(u16::try_from(across).unwrap_or(1))
            .gap(SPACE_2)
            .children(tiles),
    )
}

/// One choice in its own outline: its picture, which a click only looks at, over the `row` that
/// chooses it.
fn choice(
    call: &PersonCall,
    option: &CallOption,
    on: bool,
    row: BaseButton,
    tall: f32,
    through: Through,
    t: &Tokens,
) -> AnyElement {
    let corner = theme::radius_3() - px(1.);
    let row = match option.picture {
        Some(_) => row.rounded_b(corner),
        None => row.rounded(corner),
    };
    let shown = option.picture.as_deref().map(|path| {
        let id = SharedString::from(format!("work-choice-picture-{}-{}", call.id, option.id));
        let title = option.label.clone();
        div().p(SPACE_2).pb(px(0.)).child(
            picture_tile(id, path, Fill::Cover, t)
                .w_full()
                .h(px(tall))
                .clicks(looks_at(call, path, &title, through)),
        )
    });
    div()
        .min_w_0()
        .rounded(theme::radius_3())
        .border(theme::border())
        .border_color(match on {
            true => t.text_tertiary,
            false => t.border,
        })
        .bg(t.surface_card)
        .overflow_hidden()
        .children(shown)
        .child(row)
        .into_any_element()
}

/// Opens the picture at `path` on the desk beside the Work, or over the window when the ask is
/// from another host, whose files no tab here can read.
fn looks_at(
    call: &PersonCall,
    path: &str,
    title: &str,
    through: Through,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let here = matches!(through.target.place(), Place::This);
    let (bench, call, path) = (through.bench.clone(), call.clone(), PathBuf::from(path));
    let (place, title) = (
        through.target.place().clone(),
        SharedString::from(title.to_owned()),
    );
    move |_, window, cx| {
        cx.stop_propagation();
        open_from(true, &bench, cx, |cx| {
            let _ = bench.update(cx, |bench, cx| match here {
                true => {
                    let desk = bench.desk_showing(&place, &call);
                    bench.open_picture_on_desk(&desk, path.clone(), &title, cx);
                }
                false => {
                    let shown = Picture::File(path.clone());
                    bench.show_picture_titled(shown, title.clone(), window, cx);
                }
            });
        });
    }
}

/// Who a message goes to: a teammate by name alone, anyone else with the address it reaches them
/// at.
fn reaches(call: &PersonCall, ix: usize, person: &ApprovalRecipient, t: &Tokens) -> Div {
    let teammate = person.scope == ApprovalRecipientScope::Internal;
    let named = (person.member_name.as_ref())
        .or(person.display.as_ref())
        .filter(|name| !name.trim().is_empty() && !(teammate && name.contains('@')));
    let hidden = !teammate && named.is_some_and(|name| *name != person.address);
    let named = match named {
        Some(name) => name.clone(),
        None if teammate => t!("Teammate").to_owned(),
        None => person.address.clone(),
    };
    let id = |part: &str| SharedString::from(format!("work-ask-mail-{part}-{ix}-{}", call.id));
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(6.))
        .child(selectable::plain(id("name"), named))
        .children(hidden.then(|| {
            div()
                .text_color(t.text_tertiary)
                .child(selectable::plain(id("address"), person.address.clone()))
        }))
        .children(
            (person.scope == ApprovalRecipientScope::External).then(crate::work::external_tag),
        )
}

/// What an approval would send, whole, so a yes is given to what goes out.
fn letter(call: &PersonCall, mail: &ApprovalPreview, t: &Tokens) -> Div {
    let id = |part: &str| SharedString::from(format!("work-ask-mail-{part}-{}", call.id));
    let said = |part: &str, words: Option<String>| {
        words
            .filter(|words| !words.trim().is_empty())
            .map(|words| selectable::plain(id(part), words).into_any_element())
    };
    let people = |role: ApprovalRecipientRole| {
        let people: Vec<Div> = (mail.recipients.iter().enumerate())
            .filter(|(_, person)| person.role == role)
            .map(|(ix, person)| reaches(call, ix, person, t))
            .collect();
        (!people.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap_x(px(14.))
                .gap_y(px(3.))
                .children(people)
                .into_any_element()
        })
    };
    let files: Vec<&str> = (mail.attachments.iter())
        .map(|file| file.filename.as_str())
        .collect();
    let lines = [
        (t!("From"), said("from", mail.account.clone())),
        (
            t!("To"),
            people(ApprovalRecipientRole::To).or_else(|| said("to", mail.target.clone())),
        ),
        (t!("Cc"), people(ApprovalRecipientRole::Cc)),
        (t!("Bcc"), people(ApprovalRecipientRole::Bcc)),
        (t!("Subject"), said("subject", mail.subject.clone())),
        (t!("Files"), said("files", Some(files.join(", ")))),
    ];
    let lines = lines.into_iter().filter_map(|(name, said)| {
        Some(
            div()
                .flex()
                .gap(SPACE_3)
                .child(
                    div()
                        .w(px(52.))
                        .flex_none()
                        .text_color(t.text_tertiary)
                        .child(name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(t.text_primary)
                        .child(said?),
                ),
        )
    });
    let body = (mail.body.as_ref())
        .filter(|body| !body.trim().is_empty())
        .map(|body| {
            div()
                .p(px(14.))
                .border_t(theme::border())
                .border_color(t.line)
                .line_height(gpui_kit::relative(1.55))
                .text_color(t.text_secondary)
                .child(selectable::plain(id("body"), body.clone()))
                .when(mail.body_truncated, |body| {
                    body.child(
                        div()
                            .mt(SPACE_2)
                            .text_color(t.text_tertiary)
                            .child(t!("The rest is cut short here.")),
                    )
                })
        });
    let warned = mail.tainted_egress.as_ref().map(|risk| {
        div()
            .px(px(14.))
            .py(px(10.))
            .border_t(theme::border())
            .border_color(t.line)
            .flex()
            .items_start()
            .gap(SPACE_2)
            .text_color(t.text_secondary)
            .child(
                div()
                    .pt(px(2.))
                    .flex_none()
                    .child(ui::icon(Icon::Warning, 13.).text_color(t.warn)),
            )
            .child(div().flex_1().min_w_0().child(risk.reason.clone()))
    });
    div()
        .mt(px(14.))
        .rounded(theme::radius_3())
        .border(theme::border())
        .border_color(t.border)
        .bg(t.surface_card)
        .overflow_hidden()
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(
            div()
                .px(px(14.))
                .py(px(12.))
                .flex()
                .flex_col()
                .gap(px(5.))
                .children(lines),
        )
        .children(body)
        .children(warned)
}

/// Says a new version of what is asked about is on its way, with the way to answer all the same.
fn being_updated(call: &PersonCall, waiting: bool, through: Through, cx: &mut App) -> Option<Div> {
    let Through {
        target,
        cards,
        bench,
        ..
    } = through;
    let agent = updating::pill(call, target, 12_f32.into(), bench, cx)?;
    let status = updating::status(call, agent, None, 12_f32.into(), (bench, true), cx)?;
    let anyway = waiting.then(|| {
        let (cards, held) = (cards.clone(), call.clone());
        Button::new(
            SharedString::from(format!("work-anyway-{}", call.id)),
            t!("Answer anyway"),
            Variant::Outline,
        )
        .sized(26., 11., 12.)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cards.update(cx, |cards, cx| cards.answer_anyway(&held, cx));
        })
    });
    Some(
        div()
            .mt(px(14.))
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(status)
            .children(anyway),
    )
}

/// What ends a takeover, while the tab it handed over is on the person's desk and the desk's own
/// bar, with the same two buttons, is out of sight.
fn takeover(call: &PersonCall, sending: bool, through: Through, cx: &App) -> Option<Div> {
    let bench = through.bench;
    let tab = call.tab.as_ref()?;
    let strong = bench.upgrade()?;
    let state = tab_takeover_state(strong.read(cx), through.target.place(), tab, cx);
    if state != TabTakeoverState::Projected || strong.read(cx).hands_back_on_desk(&tab.tab_id, cx) {
        return None;
    }
    let (ask, owner, held) = (call.id.clone(), tab.agent_id.clone(), tab.tab_id.clone());
    let back = {
        let (bench, owner, held) = (bench.clone(), owner.clone(), held.clone());
        Button::new(
            SharedString::from(format!("work-return-{}", call.id)),
            t!("Return unfinished"),
            Variant::Ghost,
        )
        .sized(26., 11., 12.)
        .disabled(sending)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let _ = bench.update(cx, |bench, cx| {
                bench.return_takeover_unfinished(&owner, &held, cx)
            });
        })
    };
    let bench = bench.clone();
    let done = Button::new(
        SharedString::from(format!("work-done-{}", call.id)),
        t!("Done"),
        Variant::Primary,
    )
    .icon(Icon::Check)
    .sized(26., 11., 12.)
    .disabled(sending)
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        let _ = bench.update(cx, |bench, cx| {
            bench.finish_takeover(Some(&ask), &owner, &held, cx)
        });
    });
    Some(
        div()
            .mt(SPACE_2)
            .flex()
            .justify_end()
            .items_center()
            .gap(SPACE_1)
            .child(back)
            .child(done),
    )
}
