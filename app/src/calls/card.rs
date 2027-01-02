//! Call card rendering: asker header, tabs, links, options, notes, pictures, and settled notices.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::base::{Button as BaseButton, GlobalState};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, img, px, relative, AnyElement, App, Context, Entity, Focusable, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, ObjectFit, ParentElement, SharedString, Styled,
    StyledImage, WeakEntity, Window,
};
use sikemux_view::calls::{
    CallAnswer, CallAsker, CallClient, CallFront, CallPage, CallResult, CallTab, CallWhy,
    PersonCall,
};

use super::answered::{self, Answered};
use super::popover::{snooze_control, snoozed_pill, teammate_chip};
use super::prose;
use super::{
    settled_at, updating, Cards, EVIDENCE_HEIGHT, EVIDENCE_WIDTH, FACE, PICTURE_SIZE, ROW_HEIGHT,
    STRIP_HEIGHT, STRIP_LEAD,
};
use crate::core::Target;
use crate::desk::open_from;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::picture::Picture;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2};
use crate::ui::{self, selectable, Button, Clicks, Variant};
use crate::workbench::Workbench;

/// The asker's own face, or its agent's mark; the chief wears Sikemux's.
pub(super) fn asker_mark(bench: &Workbench, asker: &CallAsker, size: f32, cx: &App) -> AnyElement {
    if asker.chief {
        return ui::chief_mark(size);
    }
    bench.agent_mark(&asker.agent_id, &asker.cli, size, cx)
}

/// What a card answers through: the core of its call, the cards' store and the window's store.
#[derive(Clone, Copy)]
pub(super) struct Through<'a> {
    pub(super) target: &'a Target,
    pub(super) cards: &'a Entity<Cards>,
    pub(super) bench: &'a WeakEntity<Workbench>,
    /// Whether the card is on a Work or the Asks page, which Back returns to from what it opens.
    pub(super) on_desk: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TabTakeoverState {
    Waiting,
    Projected,
    Remote(String, sikemux_view::device::HostKind),
}

pub(super) fn tab_takeover_state(
    bench: &Workbench,
    place: &Place,
    tab: &CallTab,
    cx: &App,
) -> TabTakeoverState {
    match place {
        Place::Account(host) => TabTakeoverState::Remote(
            bench.host_name(host).to_string(),
            bench.host_kind_by_key(host),
        ),
        Place::This => match bench.desks.read(cx).projected_to(&tab.tab_id) {
            Some(_) => TabTakeoverState::Projected,
            None => TabTakeoverState::Waiting,
        },
    }
}

pub(super) fn normalized_web_site(raw: &str) -> Option<(String, Option<u16>)> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let host = host
        .strip_prefix("www.")
        .filter(|rest| rest.contains('.'))
        .unwrap_or(&host)
        .to_owned();
    (!host.is_empty()).then_some((host, parsed.port()))
}

pub(super) fn same_site_url(a: &str, b: &str) -> bool {
    match (normalized_web_site(a), normalized_web_site(b)) {
        (Some(site_a), Some(site_b)) => site_a == site_b,
        _ => a.trim() == b.trim(),
    }
}

pub(super) fn same_site_as_tab(tab: &CallTab, live_url: Option<&str>, link_url: &str) -> bool {
    same_site_url(&tab.url, link_url)
        || live_url
            .filter(|url| !url.trim().is_empty())
            .is_some_and(|url| same_site_url(url, link_url))
}

pub(super) fn live_tab_url(tab: &CallTab, through: Through, cx: &App) -> Option<String> {
    if !matches!(through.target.place(), Place::This) {
        return None;
    }
    let workbench = through.bench.upgrade()?;
    let live = workbench
        .read(cx)
        .desks
        .read(cx)
        .live_tab(&tab.agent_id, &tab.tab_id)?;
    (!live.url.is_empty()).then(|| live.url.clone())
}

pub(super) fn tab_host_label(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| {
            let host = parsed.host_str()?;
            let path = parsed.path();
            if path.is_empty() || path == "/" {
                Some(host.to_owned())
            } else {
                Some(format!("{host}{path}"))
            }
        })
        .unwrap_or_else(|| url.to_owned())
}

pub(super) fn profile_badge(name: String) -> ui::Tag {
    ui::Tag::new(name).icon(Icon::User)
}

/// The name of `agent_id` as a call about its work shows it.
fn owner_name(call: &PersonCall, agent_id: &str, bench: Option<&Workbench>) -> String {
    (call.about.iter().chain([&call.asker]).chain(&call.joined))
        .find(|asker| asker.agent_id == agent_id)
        .map(|asker| asker.name.clone())
        .or_else(|| {
            let handle = bench?.agent_handle(agent_id)?;
            Some(handle.trim_start_matches('@').to_owned())
        })
        .unwrap_or_else(|| agent_id.to_owned())
}

fn status_line(state: &TabTakeoverState, t: &Tokens) -> AnyElement {
    let line = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(theme::ui_text(12.))
        .text_color(t.text_secondary);
    let dot = |color| div().size(px(6.)).rounded_full().bg(color);
    match state {
        TabTakeoverState::Waiting => line.child(dot(t.warn)).child(t!("Waiting")),
        TabTakeoverState::Projected => line.child(dot(t.live)).child(t!("On your desk now")),
        TabTakeoverState::Remote(host_name, kind) => line
            .text_color(t.text_tertiary)
            .child(ui::icon(crate::hosts::host_icon(*kind), 11.).text_color(t.text_tertiary))
            .child(t!("On {host}", host = host_name)),
    }
    .into_any_element()
}

fn thumb_icon(icon: Icon, t: &Tokens) -> AnyElement {
    ui::icon(icon, 18.)
        .text_color(t.text_tertiary)
        .into_any_element()
}

/// What a click on a call's row does: closes the popover that held it, if `dismiss` is how,
/// then `act` on the window.
fn row_opens(
    through: Through,
    dismiss: Option<&crate::ui::list_picker::Dismiss>,
    act: impl Fn(&mut Workbench, &mut Context<Workbench>) + 'static,
) -> crate::chat::page::Opens {
    let (bench, dismiss, on_desk) = (through.bench.clone(), dismiss.cloned(), through.on_desk);
    std::rc::Rc::new(move |window, cx| {
        if let Some(dismiss) = &dismiss {
            dismiss(window, cx);
        }
        open_from(on_desk, &bench, cx, |cx| {
            let _ = bench.update(cx, |bench, cx| act(bench, cx));
        });
    })
}

/// The live tab handed over with a call, as the row a page shows in: Take over projects it onto
/// the person's desk.
pub(super) fn tab_tile(
    id: SharedString,
    call: &PersonCall,
    tab: &CallTab,
    dismiss: Option<&crate::ui::list_picker::Dismiss>,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let workbench = through.bench.upgrade();
    let bench = workbench.as_ref().map(|workbench| workbench.read(cx));
    let here = matches!(through.target.place(), Place::This);
    let state = bench.map_or(TabTakeoverState::Waiting, |bench| {
        tab_takeover_state(bench, through.target.place(), tab, cx)
    });
    let live = (bench.filter(|_| here))
        .and_then(|bench| bench.desks.read(cx).live_tab(&tab.agent_id, &tab.tab_id));
    let url = (live.map(|live| live.url.clone()))
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| tab.url.clone());
    let title = (live.map(|live| live.title.clone()))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| tab_host_label(&url));
    let profile_id =
        (live.and_then(|live| live.profile_id.as_deref())).or(tab.profile_id.as_deref());
    let profile = bench.and_then(|bench| bench.non_default_profile_name(profile_id));
    let name = owner_name(call, &tab.agent_id, bench);
    let meta = match profile {
        Some(profile) => t!(
            "@{name}'s browser tab · {host} · {profile}",
            name = name,
            host = tab_host_label(&url),
            profile = profile
        ),
        None => t!(
            "@{name}'s browser tab · {host}",
            name = name,
            host = tab_host_label(&url)
        ),
    };
    let mark = crate::chat::link::service_mark(&url).unwrap_or(Icon::Globe);
    let waiting = matches!(state, TabTakeoverState::Waiting);
    let call_id = call.id.clone();
    let open = (!matches!(state, TabTakeoverState::Remote(..))).then(|| {
        row_opens(through, dismiss, move |bench, cx| {
            bench.take_over_call_tab(&call_id, cx)
        })
    });
    let row = crate::chat::page::Row {
        id: format!("{id}-row").into(),
        thumb: thumb_icon(mark, t),
        title: title.into(),
        wraps: true,
        mark: None,
        meta: meta.into(),
        status: Some(status_line(&state, t)),
        actions: None,
        button: waiting.then(|| (t!("Take over").into(), Icon::Hand)),
        below_another: false,
        at_top: true,
        at_foot: true,
        open,
        open_pinned: None,
    };
    crate::chat::page::tab_frame(id, vec![row.render(cx)], cx)
}

/// What the agent a call is about had in front on its desk, its browser tab or its simulator,
/// as the row a page shows in: a click brings it to the person on that agent's desk.
pub(super) fn front_row(
    id: SharedString,
    call: &PersonCall,
    dismiss: Option<&crate::ui::list_picker::Dismiss>,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> Option<AnyElement> {
    let front = call.front.as_ref()?;
    let workbench = through.bench.upgrade();
    let bench = workbench.as_ref().map(|workbench| workbench.read(cx));
    let name = owner_name(call, front.agent_id(), bench);
    let remote = match through.target.place() {
        Place::This => None,
        Place::Account(host) => bench.map(|bench| {
            TabTakeoverState::Remote(
                bench.host_name(host).to_string(),
                bench.host_kind_by_key(host),
            )
        }),
    };
    let (thumb, title, meta, status, button) = match front {
        CallFront::Tab {
            agent_id,
            tab_id,
            title,
            url,
        } => {
            let live = (bench.filter(|_| remote.is_none()))
                .and_then(|bench| bench.desks.read(cx).live_tab(agent_id, tab_id));
            let url = (live.map(|live| live.url.clone()))
                .filter(|url| !url.is_empty())
                .unwrap_or_else(|| url.clone());
            if live.is_some_and(sikemux_browser::BrowserTab::is_artifact)
                || sikemux_pages::is_internal_page_url(&url)
            {
                return None;
            }
            let title = (live.map(|live| live.title.clone()))
                .or_else(|| Some(title.clone()))
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| tab_host_label(&url));
            let mark = crate::chat::link::service_mark(&url).unwrap_or(Icon::Globe);
            let meta = t!(
                "@{name}'s browser tab · {host}",
                name = name,
                host = tab_host_label(&url)
            );
            (mark, title, meta, None, (t!("Open"), Icon::Globe))
        }
        CallFront::Simulator { device, named, .. } => (
            Icon::Phone,
            device.clone(),
            t!("@{name}'s simulator", name = name).to_owned(),
            named.then_some(TabTakeoverState::Waiting),
            (t!("Open"), Icon::Phone),
        ),
    };
    let status = remote.clone().or(status);
    let call_id = call.id.clone();
    let open = remote.is_none().then(|| {
        row_opens(through, dismiss, move |bench, cx| {
            bench.open_call_front(&call_id, cx)
        })
    });
    let row = crate::chat::page::Row {
        id: format!("{id}-row").into(),
        thumb: thumb_icon(thumb, t),
        title: title.into(),
        wraps: true,
        mark: None,
        meta: meta.into(),
        status: status.map(|state| status_line(&state, t)),
        actions: None,
        button: open.is_some().then(|| (button.0.into(), button.1)),
        below_another: false,
        at_top: true,
        at_foot: true,
        open,
        open_pinned: None,
    };
    Some(crate::chat::page::tab_frame(id, vec![row.render(cx)], cx))
}

/// Whose artifact it is, as the line under its title says.
pub(crate) fn artifact_by(name: &str) -> SharedString {
    t!("@{name}'s artifact", name = name).into()
}

/// An artifact as an ask and a Work both show it: its picture, read once from `target`, its title
/// over `place`, and Open.
pub(crate) fn page_row(
    page: &CallPage,
    place: SharedString,
    below_another: bool,
    open: crate::chat::page::Opens,
    cards: &Entity<Cards>,
    target: &Target,
    cx: &mut App,
) -> crate::chat::page::Row {
    let (picture, load) = {
        let cards = cards.read(cx);
        (
            cards.page_picture_cached(page),
            cards.needs_page_picture(page),
        )
    };
    if load {
        let (cards, page, target) = (cards.clone(), page.clone(), target.clone());
        cx.defer(move |cx| {
            cards.update(cx, |cards, cx| cards.load_page_picture(&page, &target, cx));
        });
    }
    let page = sikemux_view::chat::PageRef {
        id: page.id.clone(),
        title: page.title.clone(),
    };
    crate::chat::page::tab_row(&page, picture, place, below_another, open, cx)
}

/// The pages a call names, as the rows a chat shows for pages, framed under `id`: a click opens
/// one on the desk in front and closes the popover that held the row, if `dismiss` is how.
pub(super) fn linked_page(
    id: SharedString,
    call: &PersonCall,
    dismiss: Option<&crate::ui::list_picker::Dismiss>,
    through: Through,
    cx: &mut App,
) -> Option<AnyElement> {
    let Through {
        target,
        cards,
        bench,
        on_desk,
    } = through;
    let owner = call.about.as_ref().unwrap_or(&call.asker);
    let stale = cards.read(cx).waits_for_update(call);
    let count = call.pages().count();
    let rows: Vec<AnyElement> = (call.pages().enumerate())
        .map(|(at, page)| {
            let place = if owner.agent_id.is_empty() {
                if let Some(person) = &call.from_person {
                    t!("Shared by {who}", who = person.name).into()
                } else {
                    owner.name.clone().into()
                }
            } else {
                artifact_by(&owner.name)
            };
            let open: crate::chat::page::Opens = {
                let (bench, call, page) = (bench.clone(), call.id.clone(), page.id.clone());
                let dismiss = dismiss.cloned();
                std::rc::Rc::new(move |window, cx| {
                    if let Some(dismiss) = &dismiss {
                        dismiss(window, cx);
                    }
                    open_from(on_desk, &bench, cx, |cx| {
                        let _ =
                            bench.update(cx, |bench, cx| bench.open_call_page(&call, &page, cx));
                    });
                })
            };
            let mark = updating::page_mark(call, page, Tokens::get(cx));
            let mut row = page_row(page, place, at > 0, open, cards, target, cx);
            row.mark = mark;
            row.at_foot = at + 1 == count;
            if stale {
                row.thumb = div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(updating::STALE)
                    .child(row.thumb)
                    .into_any_element();
            }
            row.render(cx)
        })
        .collect();
    (!rows.is_empty()).then(|| crate::chat::page::tab_frame(id, rows, cx))
}

/// Whether `call` only tells what a teammate did with a request, which takes no option and no words.
pub(super) fn is_notice(call: &PersonCall) -> bool {
    call.work.is_some() && !call.is_work_request()
}

/// The options the card of `call` draws. An org request is answered from the buttons, so its card
/// holds only the note.
pub(super) fn drawn_options(call: &PersonCall) -> &[sikemux_view::calls::CallOption] {
    match call.org_project_request.is_some() || is_notice(call) {
        true => &[],
        false => &call.options,
    }
}

/// The card of `call`: who asks, the question, its context and pictures, the options with the
/// field under them, the point against in the pick or on its own, and the footer that answers it.
/// `room` is how wide its insides may be; past the popover's width its pictures grow with it.
pub(super) fn card(
    call: &PersonCall,
    dismiss: crate::ui::list_picker::Dismiss,
    through: Through,
    prose: &prose::Prose<'_>,
    room: f32,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Through { cards, bench, .. } = through;
    let t = Tokens::get(cx).clone();
    let grown = (room / EVIDENCE_WIDTH).max(1.);
    let chosen = cards.read(cx).chosen(call);
    let tail = snoozed_pill(call).or_else(|| super::page::work_tag(call, false, &t));
    let who = who(
        call,
        through,
        None,
        tail.map(|pill| div().ml_auto().child(pill).into_any_element()),
        cx,
    );
    let question = prose
        .question("call", &call.id, SPACE_2, window, cx)
        .mt(SPACE_2)
        .mb(px(3.));
    let stands = super::page::work_stands(call, &t).map(|line| line.mt(SPACE_1));
    let files = super::page::work_files(call, &t, cx).map(|chips| chips.mt(SPACE_2));
    let pages = SharedString::from(format!("call-pages-{}", call.id));
    let page = linked_page(pages, call, Some(&dismiss), through, cx)
        .map(|page| div().mt(SPACE_3_PX).child(page));
    let tab_row = call.tab.as_ref().map(|tab| {
        div().mt(SPACE_2).child(tab_tile(
            SharedString::from(format!("call-tab-{}", call.id)),
            call,
            tab,
            Some(&dismiss),
            through,
            &t,
            cx,
        ))
    });
    let front_row = front_row(
        SharedString::from(format!("call-front-{}", call.id)),
        call,
        Some(&dismiss),
        through,
        &t,
        cx,
    )
    .map(|row| div().mt(SPACE_2).child(row));
    let context = prose.rendered.context.as_ref().map(|context| {
        prose
            .selectable(prose::block(prose.pen.markdown(
                SharedString::from(format!("call-context-{}", call.id)),
                context,
                window,
                cx,
            )))
            .when(prose.rendered.body.is_some(), |box_| box_.mt(SPACE_1))
            .when(page.is_some() || files.is_some(), |box_| box_.mt(SPACE_2))
    });
    let evidence_lines: Vec<gpui_kit::Div> = prose
        .rendered
        .evidence
        .iter()
        .enumerate()
        .map(|(ix, evidence)| {
            prose
                .selectable(prose::block(prose.pen.markdown_with(
                    &prose.styles.evidence,
                    SharedString::from(format!("call-evidence-{ix}-{}", call.id)),
                    evidence,
                    window,
                    cx,
                )))
                .mt(SPACE_1)
        })
        .collect();
    let options_pictured = call.options.iter().any(|option| option.picture.is_some());
    let pictures = match options_pictured {
        true => Some(strip(call, &chosen, grown, cards, bench, &t)),
        false => {
            let shown: Vec<(&str, String)> = (call.evidence.iter())
                .filter_map(|evidence| Some((evidence.picture.as_deref()?, evidence.what.clone())))
                .take(2)
                .collect();
            let width = match shown.len() > 1 {
                true => (room - 6.) / 2.,
                false => room,
            };
            (!shown.is_empty()).then(|| {
                div()
                    .w_full()
                    .h(px(EVIDENCE_HEIGHT * grown))
                    .flex()
                    .gap(px(6.))
                    .children(shown.into_iter().enumerate().map(|(ix, (path, what))| {
                        let (ratio, load) = {
                            let cards = cards.read(cx);
                            (cards.ratio_cached(path), cards.needs_ratio(path))
                        };
                        if load {
                            let (cards, path) = (cards.clone(), path.to_owned());
                            cx.defer(move |cx| {
                                cards.update(cx, |cards, cx| cards.load_ratio(&path, cx));
                            });
                        }
                        let fill = match ratio {
                            Some(ratio) => Fill::Top(ratio, width),
                            None => Fill::Cover,
                        };
                        let label = label_words(&what).map(picture_label);
                        picture(
                            SharedString::from(format!("call-evidence-{}-{ix}", call.id)),
                            path,
                            what,
                            fill,
                            bench,
                            &t,
                        )
                        .w(px(width))
                        .h_full()
                        .children(label)
                    }))
                    .into_any_element()
            })
        }
    };
    let in_pick = prose.against_in_pick(
        SharedString::from(format!("call-against-{}", call.id)),
        window,
        cx,
    );
    let block = answer_block(call, in_pick, through, window, cx);
    let against = prose.against_row(
        SharedString::from(format!("call-against-{}", call.id)),
        window,
        cx,
    );
    let action_open = cards.read(cx).action_open(&call.id);
    let runs = call
        .action
        .as_ref()
        .map(|action| what_runs(call, action, action_open, cards, &t));
    let foot = foot(call, Some(&dismiss), through, cx);
    div()
        .p(px(10.))
        .flex()
        .flex_col()
        .child(who)
        .child(question)
        .children(stands)
        .children(tab_row)
        .children(front_row)
        .children(page)
        .children(files)
        .children(context)
        .children(evidence_lines)
        .children(against.map(|against| div().mt(SPACE_2).child(against)))
        .map(|card| match pictures {
            Some(pictures) => card
                .child(div().mt(SPACE_3_PX).child(pictures))
                .child(div().h(px(14.))),
            None => card.child(div().h(SPACE_3_PX)),
        })
        .children(block)
        .children(runs)
        .child(foot)
        .into_any_element()
}

/// The choices of `call` with the field for the person's own words under them, however an ask is
/// opened. `in_pick` is the point against the chief's pick. A notice has nothing to choose.
pub(super) fn answer_block(
    call: &PersonCall,
    in_pick: Option<gpui_kit::Div>,
    through: Through,
    window: &mut Window,
    cx: &mut App,
) -> Option<gpui_kit::Div> {
    let cards = through.cards;
    let t = Tokens::get(cx).clone();
    let (field, chosen) = {
        let cards = cards.read(cx);
        (cards.held_field(&call.id), cards.chosen(call))
    };
    if field.is_none() {
        let (cards, call) = (cards.clone(), call.clone());
        window.defer(cx, move |window, cx| {
            cards.update(cx, |cards, cx| {
                if cards.held_field(&call.id).is_none() {
                    cards.field(&call, window, cx);
                    cx.notify();
                }
            });
        });
    }
    if is_notice(call) {
        return None;
    }
    let typed = typed(call, cards, cx);
    let rows = choice_rows(call, in_pick, through, &t, cx);
    let hint = match call.is_work_request() || call.is_org_project_request() {
        true => t!("Add a note (optional)…"),
        false => note_hint(call, &chosen),
    };
    let note = match &field {
        Some(field) => {
            let focused = field.read(cx).focus_handle(cx).is_focused(window);
            note_row(field, (hint, typed), focused, !rows.is_empty(), &t).into_any_element()
        }
        None => div()
            .h(px(crate::theme::dense(ROW_HEIGHT)))
            .into_any_element(),
    };
    Some(answers(rows, Some(note), &t))
}

/// The choices of `call` alone, where a composer under them takes the person's own words.
pub(super) fn choices(
    call: &PersonCall,
    in_pick: Option<gpui_kit::Div>,
    through: Through,
    cx: &App,
) -> Option<gpui_kit::Div> {
    let t = Tokens::get(cx);
    let rows = choice_rows(call, in_pick, through, t, cx);
    (!rows.is_empty()).then(|| answers(rows, None, t))
}

fn choice_rows(
    call: &PersonCall,
    mut in_pick: Option<gpui_kit::Div>,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> Vec<BaseButton> {
    let held = through.cards.read(cx);
    let chosen = held.chosen(call);
    let state = (held.sending(&call.id), held.waits_for_update(call));
    (drawn_options(call).iter())
        .map(|option| {
            let against = match call.pick.as_ref() == Some(&option.id) {
                true => in_pick.take(),
                false => None,
            };
            option_row(call, option, &chosen, state, against, through.cards, t)
        })
        .collect()
}

/// Whether the card of `call` holds words of the person's own.
fn typed(call: &PersonCall, cards: &Entity<Cards>, cx: &App) -> bool {
    (cards.read(cx).held_field(&call.id))
        .is_some_and(|field| !field.read(cx).value().trim().is_empty())
}

/// What answers `call` with what its card holds, under the line that says its asker is updating
/// it. An ask's own page has nothing to `dismiss`: its header snoozes it, the composer under it
/// settles it, and its tab is taken over from the tab's own row.
pub(super) fn foot(
    call: &PersonCall,
    dismiss: Option<&crate::ui::list_picker::Dismiss>,
    through: Through,
    cx: &mut App,
) -> gpui_kit::Div {
    let Through {
        target,
        cards,
        bench,
        on_desk,
    } = through;
    let t = Tokens::get(cx).clone();
    let on_page = dismiss.is_none();
    let status = updating::pill(call, target, 11.5_f32.into(), bench, cx)
        .and_then(|agent| {
            updating::status(call, agent, dismiss, 11.5_f32.into(), (bench, on_desk), cx)
        })
        .map(|line| div().mt(px(14.)).flex().child(line));
    let dismiss = dismiss.cloned().unwrap_or_else(|| Rc::new(|_, _| {}));
    let (chosen, sending, waiting) = {
        let cards = cards.read(cx);
        (
            cards.chosen(call),
            cards.sending(&call.id),
            cards.waits_for_update(call),
        )
    };
    let typed = typed(call, cards, cx);
    let notice = is_notice(call);
    let org_request = call.org_project_request.as_ref();
    let ready = match call.settles_on_a_pick() {
        true => notice || !chosen.is_empty(),
        false => !chosen.is_empty() || typed,
    };
    let takeover_state = call.tab.as_ref().and_then(|tab| {
        bench
            .upgrade()
            .map(|strong| tab_takeover_state(strong.read(cx), target.place(), tab, cx))
    });
    let go = go_button(
        call,
        match notice {
            true => t!("Got it").into(),
            false => t!("Go with this").into(),
        },
        ready,
        sending,
        bench,
        Workbench::go_with,
    )
    .trail(ui::kbd("⌘↩", cx).text_color(match ready && !sending {
        true => t.on_accent,
        false => t.text_tertiary,
    }));
    let open_ask = (!on_page && !call.asker.agent_id.is_empty()).then(|| {
        let (bench_ask, id) = (bench.clone(), call.id.clone());
        let dismiss = dismiss.clone();
        Button::new(
            SharedString::from(format!("call-open-{}", call.id)),
            t!("Open ask"),
            Variant::Ghost,
        )
        .icon(Icon::Bell)
        .sized(26., 9., 12.)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            dismiss(window, cx);
            bench_ask
                .update(cx, |bench, cx| bench.open_ask(&id, cx))
                .ok();
        })
    });
    let settle = |option: &'static str, words: &'static str, variant: Variant| {
        let (bench, id) = (bench.clone(), call.id.clone());
        Button::new(
            SharedString::from(format!("call-{option}-{}", call.id)),
            words,
            variant,
        )
        .sized(26., 11., 12.)
        .disabled(sending)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            bench
                .update(cx, |bench, cx| {
                    bench.calls.update(cx, |cards, cx| {
                        cards.set_chosen(&id, option.to_owned(), cx);
                    });
                    bench.go_with(&id, cx);
                })
                .ok();
        })
    };
    let change = org_request
        .filter(|request| crate::org_requests::can_change(request))
        .map(|_| {
            let (bench, id, dismiss) = (bench.clone(), call.id.clone(), dismiss.clone());
            Button::new(
                SharedString::from(format!("call-change-{}", call.id)),
                t!("Change & Approve…"),
                Variant::Ghost,
            )
            .sized(26., 9., 12.)
            .disabled(sending)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                dismiss(window, cx);
                bench
                    .update(cx, |bench, cx| bench.review_asked_request(&id, window, cx))
                    .ok();
            })
        });
    let answer_anyway = (waiting && !typed).then(|| {
        let (cards, call) = (cards.clone(), call.clone());
        Button::new(
            SharedString::from(format!("call-anyway-{}", call.id)),
            t!("Answer anyway"),
            Variant::Outline,
        )
        .sized(26., 11., 12.)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cards.update(cx, |cards, cx| cards.answer_anyway(&call, cx));
        })
    });
    let buttons = match (call.tab.as_ref(), takeover_state) {
        _ if answer_anyway.is_some() => div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .children(open_ask)
            .children(answer_anyway),
        (Some(_), Some(TabTakeoverState::Waiting)) if !on_page => {
            let (bench_take, id_take, dismiss_take) =
                (bench.clone(), call.id.clone(), dismiss.clone());
            let take_over = Button::new(
                SharedString::from(format!("call-takeover-{}", call.id)),
                t!("Take over tab"),
                Variant::Primary,
            )
            .icon(Icon::Hand)
            .sized(26., 11., 12.)
            .disabled(sending)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                dismiss_take(window, cx);
                bench_take
                    .update(cx, |bench, cx| bench.take_over_call_tab(&id_take, cx))
                    .ok();
            });
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .children(open_ask)
                .child(take_over)
        }
        (Some(tab), Some(TabTakeoverState::Projected)) => {
            let (bench_ret, owner_ret, tab_ret) =
                (bench.clone(), tab.agent_id.clone(), tab.tab_id.clone());
            let (bench_done, id_done, owner_done, tab_done, dismiss_done) = (
                bench.clone(),
                call.id.clone(),
                tab.agent_id.clone(),
                tab.tab_id.clone(),
                dismiss.clone(),
            );
            let return_btn = Button::new(
                SharedString::from(format!("call-return-{}", call.id)),
                t!("Return unfinished"),
                Variant::Ghost,
            )
            .sized(26., 9., 12.)
            .disabled(sending)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                bench_ret
                    .update(cx, |bench, cx| {
                        bench.return_takeover_unfinished(&owner_ret, &tab_ret, cx)
                    })
                    .ok();
            });
            let done_btn = Button::new(
                SharedString::from(format!("call-done-{}", call.id)),
                t!("Done"),
                Variant::Primary,
            )
            .icon(Icon::Check)
            .sized(26., 11., 12.)
            .disabled(sending)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                dismiss_done(window, cx);
                bench_done
                    .update(cx, |bench, cx| {
                        bench.finish_takeover(Some(&id_done), &owner_done, &tab_done, cx)
                    })
                    .ok();
            });
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .children(open_ask)
                .child(return_btn)
                .child(done_btn)
        }
        _ if on_page => return div().flex().flex_col().children(status),
        _ => div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .children(open_ask)
            .map(|buttons| match org_request {
                Some(_) => buttons
                    .child(settle("reject", t!("Reject"), Variant::Ghost))
                    .children(change)
                    .child(settle("approve", t!("Approve"), Variant::Primary)),
                None => buttons.child(go),
            }),
    };
    let snooze = (!on_page).then(|| snooze_control(call, bench, "call-card", 26., cx));
    let row = div()
        .mt(match status {
            Some(_) => SPACE_2,
            None => px(14.),
        })
        .flex()
        .items_center()
        .gap(SPACE_2)
        .children(snooze.map(|snooze| div().ml(px(-8.)).child(snooze)))
        .child(buttons.ml_auto());
    div().flex().flex_col().children(status).child(row)
}

pub(super) const SPACE_3_PX: gpui_kit::Pixels = theme::SPACE_3;

/// Who asks `call`, from `place` when nothing near it says so, how long ago, and whom it is about,
/// with `tail` at the end of the line.
pub(super) fn who(
    call: &PersonCall,
    through: Through,
    place: Option<&super::popover::CallPlace>,
    tail: Option<AnyElement>,
    cx: &mut App,
) -> gpui_kit::Div {
    let Through { target, bench, .. } = through;
    let t = Tokens::get(cx).clone();
    let has_agent = !call.asker.agent_id.is_empty();
    let asker_pill = has_agent.then(|| {
        let asker = (bench.upgrade())
            .map(|strong| asker_mark(strong.read(cx), &call.asker, 13., cx))
            .unwrap_or_else(|| ui::mark(&call.asker.cli, 13., cx));
        crate::chat::agent_pill_of(
            &call.asker.agent_id,
            &call.asker.name,
            asker,
            12.,
            target.clone(),
            bench,
            cx,
        )
    });
    let fallback_name = (!has_agent && call.from_person.is_none() && !call.asker.name.is_empty())
        .then(|| {
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_secondary)
                .child(call.asker.name.clone())
        });
    div()
        // A pill the same colour as the card hides its padding, so its face takes the text edge.
        .when(has_agent && t.surface_card == t.surface_raised, |who| {
            who.ml(px(-5.))
        })
        .h(px(FACE))
        .flex()
        .items_center()
        .gap(px(7.))
        .text_size(theme::ui_text(12.))
        .text_color(t.text_tertiary)
        .children(asker_pill)
        .children(fallback_name)
        .when_some(call.from_person.as_ref(), |who, person| {
            who.when(has_agent, |who| {
                who.child(div().text_color(t.text_disabled).child("·"))
            })
            .child(teammate_chip(
                person,
                true,
                bench.upgrade().as_ref().map(|strong| strong.read(cx)),
                cx,
            ))
        })
        .when_some(place, |who, place| {
            who.child(div().text_color(t.text_disabled).child("·"))
                .child(place.tag(12., cx).text_color(t.text_secondary))
        })
        .child(div().text_color(t.text_disabled).child("·"))
        .child(div().flex_none().child(updating::age(call, &t)))
        .when_some(call.about.as_ref(), |who, about| {
            who.child(div().text_color(t.text_disabled).child("·"))
                .child(t!("about"))
                .child(crate::chat::agent_pill_of(
                    &about.agent_id,
                    &about.name,
                    ui::mark(&about.cli, 13., cx),
                    12.,
                    target.clone(),
                    bench,
                    cx,
                ))
        })
        .children(tail)
}

/// Why the call came up, in the asker's words.
pub(super) fn context_words(call: &PersonCall) -> Option<String> {
    match &call.brief {
        Some(brief) => Some(format!(
            "{} {} {}",
            brief.tried, brief.shows, brief.cannot_undo
        )),
        None => (call.context.clone()).filter(|context| *context != call.question),
    }
}

/// One option of `call` as a row that chooses it, with the chief's pick marked and holding the
/// point `against` it. Whoever frames it rounds its corners to the frame's.
pub(super) fn option_row(
    call: &PersonCall,
    option: &sikemux_view::calls::CallOption,
    chosen: &[String],
    (sending, waiting): (bool, bool),
    against: Option<gpui_kit::Div>,
    cards: &Entity<Cards>,
    t: &Tokens,
) -> BaseButton {
    let on = chosen.contains(&option.id);
    // The radio and the pick stand on the label's first line, however tall the row grows.
    let line = theme::ui_text(13. * 1.5);
    let key = div().h(line).flex().items_center().child(radio(on, t));
    let pick = (call.pick.as_ref() == Some(&option.id))
        .then(|| pick_mark(t).h(line).ml_auto().pl(SPACE_2));
    let label = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(div().line_height(line).child(option.label.clone()))
        .children(option.detail.clone().map(|detail| {
            div()
                .text_size(theme::ui_text(11.5))
                .line_height(relative(1.4))
                .text_color(t.text_tertiary)
                .child(detail)
        }))
        .children(against);
    let (cards, call) = (cards.clone(), call.clone());
    let name = SharedString::from(option.label.clone());
    let option = option.id.clone();
    let hover = t.surface_hover;
    BaseButton::new(SharedString::from(format!("call-{}-{option}", call.id)))
        .accessibility_label(name)
        .w_full()
        .min_h(px(crate::theme::dense(ROW_HEIGHT)))
        .py(px(8.))
        .px(SPACE_3_PX)
        .flex()
        .items_start()
        .gap(px(10.))
        .text_size(theme::ui_text(13.))
        .text_color(match waiting {
            true => t.text_tertiary,
            false => t.text_primary,
        })
        .disabled(sending || waiting)
        .hover(move |style| style.bg(hover))
        // A press here only ever chooses, so it must not start selecting text.
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            GlobalState::suppress_text_selection(cx);
        })
        .on_click(move |click, _, cx| {
            cx.stop_propagation();
            // The second half of a double click would take the choice back.
            if on && click.click_count() > 1 {
                return;
            }
            cards.update(cx, |cards, cx| cards.choose(&call, &option, cx));
        })
        .child(key)
        .child(label)
        .children(pick)
}

/// The options as one bordered block of rows, with the note field as its last when it has one.
pub(super) fn answers(
    rows: Vec<BaseButton>,
    note: Option<AnyElement>,
    t: &Tokens,
) -> gpui_kit::Div {
    let mut block = div()
        .flex()
        .flex_col()
        .border(crate::theme::border())
        .border_color(t.line)
        .rounded(px(8.))
        .overflow_hidden();
    let last = rows.len().checked_sub(1).filter(|_| note.is_none());
    for (ix, row) in rows.into_iter().enumerate() {
        block = block.child(
            div()
                .when(ix > 0, |row| {
                    row.border_t(crate::theme::border()).border_color(t.line)
                })
                .child(
                    row.when(ix == 0, |row| row.rounded_t(px(7.)))
                        .when(Some(ix) == last, |row| row.rounded_b(px(7.))),
                ),
        );
    }
    block.children(note)
}

/// The chief's pick on an option.
pub(super) fn pick_mark(t: &Tokens) -> gpui_kit::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .text_size(theme::ui_text(11.))
        .text_color(t.text_tertiary)
        .child(ui::chief_mark(12.))
        .child(t!("pick"))
}

pub(super) fn note_hint(_call: &PersonCall, chosen: &[String]) -> &'static str {
    match chosen.is_empty() {
        false => t!("Anything to add to your answer? (optional)"),
        true => t!("Or answer in your own words…"),
    }
}

/// The button that answers `call`, worded `words`: `go` sends what its card or its page holds.
pub(super) fn go_button(
    call: &PersonCall,
    words: SharedString,
    ready: bool,
    sending: bool,
    bench: &WeakEntity<Workbench>,
    go: fn(&mut Workbench, &str, &mut Context<Workbench>),
) -> Button {
    let (bench, id) = (bench.clone(), call.id.clone());
    Button::new(
        SharedString::from(format!("call-go-{}", call.id)),
        words,
        Variant::Primary,
    )
    .sized(26., 11., 12.)
    .disabled(!ready || sending)
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        bench.update(cx, |bench, cx| go(bench, &id, cx)).ok();
    })
}

/// What a production call runs on a yes, folded under a row that opens it.
pub(super) fn what_runs(
    call: &PersonCall,
    action: &str,
    open: bool,
    cards: &Entity<Cards>,
    t: &Tokens,
) -> impl IntoElement {
    let (cards, id) = (cards.clone(), call.id.clone());
    let hover = t.text_secondary;
    let row = BaseButton::new(SharedString::from(format!("call-runs-{}", call.id)))
        .flex()
        .justify_start()
        .items_center()
        .gap(SPACE_1H)
        .text_size(theme::ui_text(12.))
        .text_color(t.text_tertiary)
        .hover(move |style| style.text_color(hover))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cards.update(cx, |cards, cx| cards.toggle_action(&id, cx));
        })
        .child(
            ui::icon(Icon::Chevron, 10.)
                .text_color(t.text_tertiary)
                .when(open, |chevron| {
                    chevron.with_transformation(gpui_kit::Transformation::rotate(
                        gpui_kit::Radians(std::f32::consts::FRAC_PI_2),
                    ))
                }),
        )
        .child(t!("What runs"));
    let command = open.then(|| {
        div()
            .mt(SPACE_1H)
            .font_family(theme::mono_font())
            .text_size(theme::ui_text(12.))
            .line_height(relative(1.5))
            .text_color(t.text_secondary)
            .child(selectable::plain(
                SharedString::from(format!("call-action-{}", call.id)),
                action.to_owned(),
            ))
    });
    div().mt(SPACE_2).child(row).children(command)
}

/// The last row of the options: a note that goes with the option chosen, or with none chosen,
/// the person's own answer. The hint stays until something is `typed`.
fn note_row(
    field: &Entity<InputState>,
    (hint, typed): (&'static str, bool),
    focused: bool,
    under_options: bool,
    t: &Tokens,
) -> impl IntoElement {
    let lit = focused || typed;
    let ring = Hsla {
        a: 0.55,
        ..t.accent
    };
    div()
        .h(px(crate::theme::dense(ROW_HEIGHT)))
        .px(SPACE_3_PX)
        .flex()
        .items_center()
        .gap(px(10.))
        .when(under_options && !lit, |row| {
            row.border_t(crate::theme::border()).border_color(t.line)
        })
        .when(lit, |row| {
            row.border(crate::theme::border())
                .border_color(ring)
                .when(under_options, |row| row.rounded_b(px(7.)))
                .when(!under_options, |row| row.rounded(px(7.)))
        })
        // As wide as a radio, so its words line up with the options'.
        .child(
            div()
                .w(px(14.))
                .flex()
                .flex_none()
                .justify_center()
                .child(ui::icon(Icon::Pencil, 11.).text_color(t.text_tertiary)),
        )
        .child(hinted_field(field, hint, typed, t))
}

/// A call's field, with `hint` over it until something is `typed`.
fn hinted_field(
    field: &Entity<InputState>,
    hint: &'static str,
    typed: bool,
    t: &Tokens,
) -> gpui_kit::Div {
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .text_size(theme::ui_text(13.))
        .text_color(t.text_primary)
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .text_color(t.text_tertiary)
                .when(typed, |hint| hint.invisible())
                .child(hint),
        )
        .child(
            // Its own key context keeps the chat's question keys off the field, so Return
            // answers this call, as Return in the composer sends.
            div().w_full().key_context("CallField").child(
                Input::new(field)
                    .appearance(false)
                    .bordered(false)
                    .p_0()
                    .text_size(theme::ui_text(13.)),
            ),
        )
}

/// The ring of an option on a call that takes one.
pub(super) fn radio(on: bool, t: &Tokens) -> AnyElement {
    let ring = div().size(px(14.)).flex_none().rounded_full();
    match on {
        true => ring.border(px(4.)).border_color(t.accent).bg(t.on_accent),
        false => ring.border(px(1.5)).border_color(t.text_disabled),
    }
    .into_any_element()
}

/// How a picture fills its place on the card.
#[derive(Clone, Copy)]
pub(super) enum Fill {
    /// All of it covered, cut evenly at the edges.
    Cover,
    /// All of the picture shown, with bars where its shape differs.
    Contain,
    /// From its top, as a page is read, given its width over its height and the width it
    /// fills: its full width, or wider when that would leave its place short.
    Top(f32, f32),
}

/// A picture on the card, which opens full size.
pub(super) fn picture(
    id: SharedString,
    path: &str,
    title: String,
    fill: Fill,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let opened = Picture::File(PathBuf::from(path));
    let (bench, title) = (bench.clone(), SharedString::from(title));
    picture_tile(id, path, fill, t).clicks(move |_, window, cx| {
        cx.stop_propagation();
        bench
            .update(cx, |bench, cx| {
                bench.show_picture_titled(opened.clone(), title.clone(), window, cx)
            })
            .ok();
    })
}

/// A picture on the card, whose click is the caller's.
pub(super) fn picture_tile(
    id: SharedString,
    path: &str,
    fill: Fill,
    t: &Tokens,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let shown = Picture::File(PathBuf::from(path));
    div()
        .id(id)
        .relative()
        .overflow_hidden()
        .rounded(px(8.))
        .bg(t.surface_sunken)
        .border(crate::theme::border())
        .border_color(t.line)
        .cursor_pointer()
        .child(
            match fill {
                Fill::Cover => img(shown.source_at(px(PICTURE_SIZE)))
                    .size_full()
                    .object_fit(ObjectFit::Cover),
                Fill::Contain => img(shown.source_at(px(PICTURE_SIZE)))
                    .size_full()
                    .object_fit(ObjectFit::Contain),
                Fill::Top(ratio, width) => {
                    let height = (width / ratio).max(EVIDENCE_HEIGHT);
                    img(shown.source_at(px(PICTURE_SIZE)))
                        .w(px(height * ratio))
                        .h(px(height))
                }
                .object_fit(ObjectFit::Cover),
            }
            .rounded(px(7.)),
        )
}

/// An evidence item's own words, when they are short enough to be a name on its picture (Now,
/// New), else none.
pub(super) fn label_words(words: &str) -> Option<String> {
    let trimmed = words.trim();
    let short = trimmed.chars().count() <= 20 && trimmed.split_whitespace().count() <= 3;
    (!trimmed.is_empty() && short).then(|| trimmed.to_owned())
}

/// A picture's name on its corner, such as Now and New on two evidence pages side by side.
pub(super) fn picture_label(text: String) -> gpui_kit::Div {
    div()
        .absolute()
        .left(px(6.))
        .bottom(px(6.))
        .max_w(relative(0.9))
        .px(px(6.))
        .py(px(2.))
        .rounded(px(5.))
        .bg(gpui_kit::black().opacity(0.62))
        .text_color(gpui_kit::white())
        .text_size(theme::ui_text(11.))
        .font_weight(FontWeight::MEDIUM)
        .child(div().min_w_0().truncate().child(text))
}

/// A taste call's pictures, one per option: the chosen option's leads, large, and the others
/// wait beside it, smaller and dimmed; a click on one chooses it. `grown` is how much larger than
/// in the popover they are drawn.
pub(super) fn strip(
    call: &PersonCall,
    chosen: &[String],
    grown: f32,
    cards: &Entity<Cards>,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
) -> AnyElement {
    let lead = (chosen.first())
        .or(call.pick.as_ref())
        .and_then(|id| call.options.iter().position(|option| &option.id == id))
        .unwrap_or(0);
    let shown = |ix: usize, option: &sikemux_view::calls::CallOption| {
        let id = SharedString::from(format!("call-picture-{}-{ix}", call.id));
        let fill = if ix == lead {
            Fill::Contain
        } else {
            Fill::Cover
        };
        match option.picture.as_deref() {
            Some(path) => picture(id, path, option.label.clone(), fill, bench, t),
            None => div().id(id).rounded(px(8.)).bg(t.surface_sunken),
        }
    };
    let rest = (call.options.iter().enumerate())
        .filter(|(ix, _)| *ix != lead)
        .map(|(ix, option)| {
            let (cards, call, id) = (cards.clone(), call.clone(), option.id.clone());
            shown(ix, option)
                .flex_1()
                .w_full()
                .opacity(0.72)
                .clicks(move |_, _, cx| {
                    cx.stop_propagation();
                    cards.update(cx, |cards, cx| cards.choose(&call, &id, cx));
                })
        });
    div()
        .h(px(STRIP_HEIGHT * grown))
        .flex()
        .gap(SPACE_1H)
        .children(call.options.get(lead).map(|option| {
            shown(lead, option)
                .w(px(STRIP_LEAD * grown))
                .flex_none()
                .h_full()
                .border_color(t.border_strong)
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(SPACE_1H)
                .children(rest),
        )
        .into_any_element()
}

/// How the person answered `call`, as the line left in its place words it; never the words of a
/// call that keeps them private.
pub(super) fn answer_words(call: &PersonCall, answer: &CallAnswer) -> String {
    let label = |id: &String| {
        (call.options.iter())
            .find(|option| &option.id == id)
            .map(|option| format!("“{}”", option.label))
    };
    let picked: Vec<String> = answer.option.iter().filter_map(label).collect();
    match (&answer.by, picked.is_empty()) {
        (CallClient::Teammate { name, .. }, false) => t!(
            "{who} chose {options}",
            who = name,
            options = picked.join(", ")
        ),
        (CallClient::Teammate { name, .. }, true) => t!("{who} answered", who = name),
        (CallClient::Chat, ..) => t!("You answered in the chat").to_owned(),
        (_, false) => t!("You chose {options}", options = picked.join(", ")),
        (_, true) => t!("You answered in your own words").to_owned(),
    }
}

/// What came of a call, where its card stood: what the person said and what it led to. `mark`
/// draws who asked.
pub(super) fn notice(
    call: &PersonCall,
    mark: impl FnOnce() -> AnyElement,
    t: &Tokens,
) -> Option<AnyElement> {
    let answered = (call.answer.as_ref()).map(|answer| answer_words(call, answer));
    let outcome = call.outcome.as_ref().and_then(|outcome| {
        Some(match (outcome.result, outcome.healthy) {
            (CallResult::Shipped, Some(true)) => t!("shipped · healthy").to_owned(),
            (CallResult::Shipped, Some(false)) => t!("shipped · unhealthy").to_owned(),
            (CallResult::Shipped, None) => t!("shipped").to_owned(),
            (CallResult::NotShipped, _) => t!("not shipped").to_owned(),
            (CallResult::Failed, _) => t!("it failed").to_owned(),
            (CallResult::MayHaveRun, _) => t!("may have run, Sikemux restarted").to_owned(),
            (CallResult::Withdrawn, _) if outcome.why == Some(CallWhy::TakenBack) => {
                t!("@{name} took it back", name = call.asker.name)
            }
            (CallResult::Withdrawn, _) => {
                t!("@{name} went on without an answer", name = call.asker.name)
            }
            (CallResult::Heard | CallResult::HandedBack | CallResult::Unknown, _) => return None,
        })
    });
    if answered.is_none() && outcome.is_none() {
        return None;
    }
    let result = call.outcome.as_ref().map(|outcome| outcome.result);
    let lost = matches!(result, Some(CallResult::Failed));
    let withdrawn = matches!(result, Some(CallResult::Withdrawn));
    let headline = crate::calls::plain_line(&call.question);
    let when = crate::chat::clock(settled_at(call)).map(|when| answered::clock(when, t));
    if lost || withdrawn {
        let accent = if lost { t.danger } else { t.text_tertiary };
        let icon = if lost { Icon::Close } else { Icon::InfoCircle };
        let said = match (answered, outcome) {
            (Some(answered), Some(outcome)) => format!("{answered} · {outcome}"),
            (Some(said), None) | (None, Some(said)) => said,
            (None, None) => String::new(),
        };
        return Some(
            div()
                .w_full()
                .px(px(11.))
                .py(px(8.))
                .rounded(theme::radius_3())
                .bg(t.surface_card)
                .border(crate::theme::border())
                .border_color(if lost {
                    t.danger.opacity(0.32)
                } else {
                    t.border
                })
                .flex()
                .items_center()
                .gap(SPACE_2)
                .text_size(theme::ui_text(12.))
                .text_color(t.text_secondary)
                .child(ui::icon(icon, 12.).flex_none().text_color(accent))
                .child(div().flex_1().min_w_0().truncate().child(said))
                .children(when)
                .into_any_element(),
        );
    }

    let picked: Vec<&str> = (call.answer.iter())
        .flat_map(|answer| answer.option.iter())
        .filter_map(|id| call.options.iter().find(|option| &option.id == id))
        .map(|option| option.label.as_str())
        .collect();
    let words = match picked.is_empty() {
        true => answered,
        false => Some(picked.join(", ")),
    };
    let came = outcome.map(|outcome| {
        div()
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_tertiary)
            .child(outcome)
    });
    let said = div()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap_x(SPACE_2)
        .children(words.map(|words| answered::said(words, t)))
        .children(came);
    let asked = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(answered::asked_line(headline, t).flex_1())
        .children(when);
    Some(
        answered::card(
            vec![Answered {
                mark: mark(),
                asked: asked.into_any_element(),
                said: Some(said.into_any_element()),
                files: Vec::new(),
            }],
            t,
        )
        .into_any_element(),
    )
}
