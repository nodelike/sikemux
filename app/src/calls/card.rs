//! Call card rendering: asker header, tabs, links, options, notes, pictures, and settled notices.

use std::path::PathBuf;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, img, px, relative, AnyElement, App, Context, Entity, Focusable, FontWeight, Hsla,
    InteractiveElement, IntoElement, ObjectFit, ParentElement, SharedString, Styled, StyledImage,
    WeakEntity, Window,
};
use sikemux_view::calls::{
    CallAnswer, CallClient, CallFront, CallResult, CallTab, CallWhy, PersonCall,
};

use super::popover::{snooze_control, snoozed_pill, teammate_chip};
use super::prose;
use super::{
    settled_at, Cards, EVIDENCE_HEIGHT, EVIDENCE_WIDTH, FACE, PICTURE_SIZE, ROW_HEIGHT,
    STRIP_HEIGHT, STRIP_LEAD,
};
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::picture::Picture;
use crate::theme::{self, radius_2, Tokens, SPACE_1, SPACE_1H, SPACE_2};
use crate::ui::{self, selectable, Button, Clicks, Variant};
use crate::workbench::Workbench;

/// The asker's own face, or its agent's mark; the chief wears Sikemux's.
pub(super) fn asker_mark(bench: &Workbench, call: &PersonCall, size: f32, cx: &App) -> AnyElement {
    if call.asker.chief {
        return ui::chief_mark(size);
    }
    match bench.agent_by_id(&call.asker.agent_id) {
        Some(agent) => agent.mark(size, cx),
        None => ui::mark(&call.asker.cli, size, cx),
    }
}

/// What a card answers through: the core of its call, the cards' store and the window's store.
#[derive(Clone, Copy)]
pub(super) struct Through<'a> {
    pub(super) target: &'a Target,
    pub(super) cards: &'a Entity<Cards>,
    pub(super) bench: &'a WeakEntity<Workbench>,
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

pub(super) fn profile_badge(name: String, t: &Tokens) -> gpui_kit::Div {
    div()
        .h(px(19.))
        .px(px(6.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .rounded(radius_2())
        .bg(t.surface_hover)
        .border(crate::theme::border())
        .border_color(t.border)
        .text_size(theme::ui_text(11.))
        .text_color(t.text_secondary)
        .child(ui::icon(Icon::User, 10.).text_color(t.text_tertiary))
        .child(name)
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
    let (bench, dismiss) = (through.bench.clone(), dismiss.cloned());
    std::rc::Rc::new(move |window, cx| {
        if let Some(dismiss) = &dismiss {
            dismiss(window, cx);
        }
        let _ = bench.update(cx, |bench, cx| act(bench, cx));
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
        open,
        open_pinned: None,
    };
    Some(crate::chat::page::tab_frame(id, vec![row.render(cx)], cx))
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
    } = through;
    let owner = call.about.as_ref().unwrap_or(&call.asker);
    let rows: Vec<AnyElement> = (call.pages().enumerate())
        .map(|(at, page)| {
            let (picture, load) = {
                let cards = cards.read(cx);
                (
                    cards.page_picture_cached(&page.id),
                    cards.needs_page_picture(&page.id),
                )
            };
            if load {
                let (cards, id, target) = (cards.clone(), page.id.clone(), target.clone());
                cx.defer(move |cx| {
                    cards.update(cx, |cards, cx| cards.load_page_picture(&id, &target, cx));
                });
            }
            let place = if owner.agent_id.is_empty() {
                if let Some(person) = &call.from_person {
                    t!("Shared by {who}", who = person.name).into()
                } else {
                    owner.name.clone().into()
                }
            } else {
                t!("@{name}'s artifact", name = owner.name).into()
            };
            let open: crate::chat::page::Opens = {
                let (bench, call, page) = (bench.clone(), call.id.clone(), page.id.clone());
                let dismiss = dismiss.cloned();
                std::rc::Rc::new(move |window, cx| {
                    if let Some(dismiss) = &dismiss {
                        dismiss(window, cx);
                    }
                    let _ = bench.update(cx, |bench, cx| {
                        bench.open_call_page_with_window(&call, &page, window, cx)
                    });
                })
            };
            let page = sikemux_view::chat::PageRef {
                id: page.id.clone(),
                title: page.title.clone(),
            };
            crate::chat::page::tab_row(&page, picture, place, at > 0, open, cx)
        })
        .collect();
    (!rows.is_empty()).then(|| crate::chat::page::tab_frame(id, rows, cx))
}

/// The card of `call`: who asks, the question, its context and pictures, the options with the
/// field under them, the point against, and the footer that answers it.
pub(super) fn card(
    call: &PersonCall,
    dismiss: crate::ui::list_picker::Dismiss,
    through: Through,
    prose: &prose::Prose<'_>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Through {
        target,
        cards,
        bench,
    } = through;
    let t = Tokens::get(cx).clone();
    let (field, chosen, sending) = {
        let cards = cards.read(cx);
        (
            cards.held_field(&call.id),
            cards.chosen(call),
            cards.sending(&call.id),
        )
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
    let typed = field
        .as_ref()
        .is_some_and(|field| !field.read(cx).value().trim().is_empty());
    // What a teammate did with a request is read and put away: it takes no option and no words.
    let notice = call.work.is_some() && !call.is_work_request();
    let tail = snoozed_pill(call, &t).or_else(|| super::page::work_tag(call, false, &t));
    let who = who(
        call,
        through,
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
        true => Some(strip(call, &chosen, cards, bench, &t)),
        false => {
            let shown: Vec<(&str, String)> = (call.evidence.iter())
                .filter_map(|evidence| Some((evidence.picture.as_deref()?, evidence.what.clone())))
                .take(2)
                .collect();
            let width = match shown.len() > 1 {
                true => (EVIDENCE_WIDTH - 6.) / 2.,
                false => EVIDENCE_WIDTH,
            };
            (!shown.is_empty()).then(|| {
                div()
                    .w_full()
                    .h(px(EVIDENCE_HEIGHT))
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
    let rows =
        (call.options.iter()).map(|option| option_row(call, option, &chosen, sending, cards, &t));
    let hint = match call.is_work_request() {
        true => t!("Add a note (optional)…"),
        false => note_hint(call, &chosen),
    };
    let note = match &field {
        Some(field) => {
            let focused = field.read(cx).focus_handle(cx).is_focused(window);
            note_row(field, hint, focused || typed, !call.options.is_empty(), &t).into_any_element()
        }
        None => div()
            .h(px(crate::theme::dense(ROW_HEIGHT)))
            .bg(t.surface_sunken)
            .into_any_element(),
    };
    let block = (!notice).then(|| answers(rows, note, &t));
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
    let ready = match &call.work {
        Some(_) => notice || !chosen.is_empty(),
        None => !chosen.is_empty() || typed,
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
    );
    let open_chat = (!call.asker.agent_id.is_empty()).then(|| {
        let (owner, bench_chat, agent) = (target.clone(), bench.clone(), call.desk().to_owned());
        let dismiss = dismiss.clone();
        Button::new(
            SharedString::from(format!("call-chat-{}", call.id)),
            t!("Open chat"),
            Variant::Ghost,
        )
        .icon(Icon::Message)
        .sized(26., 9., 12.)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            dismiss(window, cx);
            bench_chat
                .update(cx, |bench, cx| {
                    bench.open_agent_from(&agent, owner.clone(), cx)
                })
                .ok();
        })
    });
    let buttons = match (call.tab.as_ref(), takeover_state) {
        (Some(_), Some(TabTakeoverState::Waiting)) => {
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
                .children(open_chat)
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
                .children(open_chat)
                .child(return_btn)
                .child(done_btn)
        }
        _ => div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .children(open_chat)
            .child(go),
    };
    let snooze = snooze_control(call, bench, "call-card", 26., cx);
    let foot = div()
        .mt(px(14.))
        .flex()
        .items_center()
        .justify_between()
        .gap(SPACE_2)
        .child(snooze)
        .child(buttons);
    div()
        .p(px(10.))
        .flex()
        .flex_col()
        .child(who)
        .child(question)
        .children(stands)
        .children(tab_row)
        .children(front_row)
        .children(context)
        .children(page)
        .children(files)
        .children(evidence_lines)
        .map(|card| match pictures {
            Some(pictures) => card
                .child(div().mt(SPACE_3_PX).child(pictures))
                .child(div().h(px(14.))),
            None => card.child(div().h(SPACE_3_PX)),
        })
        .children(block)
        .children(against.map(|against| div().mt(SPACE_3_PX).child(against)))
        .children(runs)
        .child(foot)
        .into_any_element()
}

pub(super) const SPACE_3_PX: gpui_kit::Pixels = theme::SPACE_3;

/// Who asks `call`, how long ago, and whom it is about, with `tail` at the end of the line.
pub(super) fn who(
    call: &PersonCall,
    through: Through,
    tail: Option<AnyElement>,
    cx: &mut App,
) -> gpui_kit::Div {
    let Through { target, bench, .. } = through;
    let t = Tokens::get(cx).clone();
    let has_agent = !call.asker.agent_id.is_empty();
    let asker_pill = has_agent.then(|| {
        let asker = (bench.upgrade())
            .map(|strong| asker_mark(strong.read(cx), call, 13., cx))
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
        .child(div().text_color(t.text_disabled).child("·"))
        .child(ui::time::age(call.raised_at))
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
        None => call.context.clone(),
    }
}

/// One option of `call` as a row that chooses it, with the chief's pick marked.
pub(super) fn option_row(
    call: &PersonCall,
    option: &sikemux_view::calls::CallOption,
    chosen: &[String],
    sending: bool,
    cards: &Entity<Cards>,
    t: &Tokens,
) -> AnyElement {
    let on = chosen.contains(&option.id);
    let key = radio(on, t);
    let pick = (call.pick.as_ref() == Some(&option.id)).then(|| pick_mark(t).ml_auto().pl(SPACE_2));
    let label = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().child(selectable::plain(
            SharedString::from(format!("call-label-{}-{}", call.id, option.id)),
            option.label.clone(),
        )))
        .children(option.detail.clone().map(|detail| {
            div()
                .text_size(theme::ui_text(11.5))
                .line_height(relative(1.4))
                .text_color(t.text_tertiary)
                .child(selectable::plain(
                    SharedString::from(format!("call-detail-{}-{}", call.id, option.id)),
                    detail,
                ))
        }));
    let (cards, call) = (cards.clone(), call.clone());
    let option = option.id.clone();
    let hover = t.surface_hover;
    BaseButton::new(SharedString::from(format!("call-{}-{option}", call.id)))
        .w_full()
        .min_h(px(crate::theme::dense(ROW_HEIGHT)))
        .py(px(7.))
        .px(SPACE_3_PX)
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(theme::ui_text(13.))
        .text_color(t.text_primary)
        .disabled(sending)
        .map(|row| match on {
            true => row.bg(t.surface_chosen),
            false => row.hover(move |style| style.bg(hover)),
        })
        .on_click(move |click, window, cx| {
            cx.stop_propagation();
            if selectable::selected_by(click, window, cx) {
                return;
            }
            cards.update(cx, |cards, cx| cards.choose(&call, &option, cx));
        })
        .child(key)
        .child(label)
        .children(pick)
        .into_any_element()
}

/// The options as one bordered block of rows, with the note field as its last.
pub(super) fn answers(
    rows: impl Iterator<Item = AnyElement>,
    note: impl IntoElement,
    t: &Tokens,
) -> gpui_kit::Div {
    let mut block = div()
        .flex()
        .flex_col()
        .border(crate::theme::border())
        .border_color(t.line)
        .rounded(px(8.))
        .overflow_hidden();
    for (ix, row) in rows.enumerate() {
        block = block.child(
            div()
                .when(ix > 0, |row| {
                    row.border_t(crate::theme::border()).border_color(t.line)
                })
                .child(row),
        );
    }
    block.child(note)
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
        false => t!("Add a note…"),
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
            cards.update(cx, |cards, cx| {
                if let Some(held) = cards.held.get_mut(&id) {
                    held.action_open = !held.action_open;
                }
                cx.notify();
            });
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
/// the person's own answer.
pub(super) fn note_row(
    field: &Entity<InputState>,
    hint: &'static str,
    lit: bool,
    under_options: bool,
    t: &Tokens,
) -> impl IntoElement {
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
        .bg(t.surface_sunken)
        .when(under_options && !lit, |row| {
            row.border_t(crate::theme::border()).border_color(t.line)
        })
        .when(lit, |row| {
            row.border(crate::theme::border())
                .border_color(ring)
                .when(under_options, |row| row.rounded_b(px(7.)))
                .when(!under_options, |row| row.rounded(px(7.)))
        })
        .child(ui::icon(Icon::Pencil, 11.).text_color(match lit {
            true => t.text_tertiary,
            false => t.text_disabled,
        }))
        .child(hinted_field(field, hint, lit, t))
}

/// A call's field, with `hint` over it until it is `lit`.
pub(super) fn hinted_field(
    field: &Entity<InputState>,
    hint: &'static str,
    lit: bool,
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
                .text_color(t.text_disabled)
                .when(lit, |hint| hint.invisible())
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
    let shown = Picture::File(PathBuf::from(path));
    let (bench, opened, title) = (bench.clone(), shown.clone(), SharedString::from(title));
    div()
        .id(id)
        .relative()
        .overflow_hidden()
        .rounded(px(8.))
        .bg(t.surface_sunken)
        .border(crate::theme::border())
        .border_color(t.line)
        .cursor_pointer()
        .child(match fill {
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
        })
        .clicks(move |_, window, cx| {
            cx.stop_propagation();
            bench
                .update(cx, |bench, cx| {
                    bench.show_picture_titled(opened.clone(), title.clone(), window, cx)
                })
                .ok();
        })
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
/// wait beside it, smaller and dimmed; a click on one chooses it.
pub(super) fn strip(
    call: &PersonCall,
    chosen: &[String],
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
        .h(px(STRIP_HEIGHT))
        .flex()
        .gap(SPACE_1H)
        .children(call.options.get(lead).map(|option| {
            shown(lead, option)
                .w(px(STRIP_LEAD))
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

/// What came of a call, in one quiet line where its card stood: what the person said and what
/// it led to.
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

pub(super) fn notice(call: &PersonCall, t: &Tokens) -> Option<AnyElement> {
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
    let when = crate::chat::clock(settled_at(call)).map(|clock| {
        div()
            .flex_none()
            .text_size(theme::ui_text(11.))
            .text_color(t.text_tertiary)
            .child(clock)
    });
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
                .bg(t.surface_raised)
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

    let picked_labels: Vec<String> = call
        .answer
        .as_ref()
        .map(|answer| {
            answer
                .option
                .iter()
                .filter_map(|id| {
                    call.options
                        .iter()
                        .find(|option| &option.id == id)
                        .map(|option| option.label.clone())
                })
                .collect()
        })
        .unwrap_or_default();
    let chips: Vec<AnyElement> = if !picked_labels.is_empty() {
        picked_labels
            .into_iter()
            .map(|label| {
                div()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded_full()
                    .bg(t.surface_hover)
                    .border(crate::theme::border())
                    .border_color(t.live.opacity(0.3))
                    .text_size(theme::ui_text(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_primary)
                    .child(label)
                    .into_any_element()
            })
            .collect()
    } else if let Some(said) = answered {
        vec![div()
            .px(px(8.))
            .py(px(2.))
            .rounded_full()
            .bg(t.surface_hover)
            .border(crate::theme::border())
            .border_color(t.live.opacity(0.28))
            .text_size(theme::ui_text(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .child(said)
            .into_any_element()]
    } else {
        Vec::new()
    };

    let wakes_agent = !call.asker.name.is_empty()
        && matches!(
            result,
            None | Some(CallResult::Heard | CallResult::HandedBack)
        );
    let card = div()
        .w_full()
        .px(px(12.))
        .py(px(9.))
        .rounded(theme::radius_3())
        .bg(t.surface_raised)
        .border(crate::theme::border())
        .border_color(t.border)
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    div()
                        .size(px(18.))
                        .flex_none()
                        .rounded_full()
                        .bg(t.live.opacity(0.14))
                        .border(crate::theme::border())
                        .border_color(t.live.opacity(0.32))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(ui::icon(Icon::Check, 10.).text_color(t.live)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(theme::ui_text(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.live)
                        .child(t!("Ask answered")),
                )
                .when(!headline.is_empty(), |row| {
                    row.child(div().text_color(t.text_disabled).child("·"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::ui_text(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(headline),
                        )
                })
                .children(when),
        )
        .child(
            div()
                .pl(px(26.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(SPACE_1H)
                .children(chips)
                .children(outcome.map(|outcome| {
                    div()
                        .text_size(theme::ui_text(11.5))
                        .text_color(t.text_tertiary)
                        .child(format!("· {outcome}"))
                })),
        );

    Some(
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(card)
            .when(wakes_agent, |wrap| {
                wrap.child(
                    div()
                        .pl(px(20.))
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .child(
                            div()
                                .w(px(1.5))
                                .h(px(14.))
                                .rounded_full()
                                .bg(t.live.opacity(0.45)),
                        )
                        .child(div().size(px(5.)).rounded_full().bg(t.live))
                        .child(
                            div()
                                .text_size(theme::ui_text(11.))
                                .text_color(t.text_tertiary)
                                .child(t!(
                                    "Resumed @{name}",
                                    name = call.asker.name.trim_start_matches('@')
                                )),
                        ),
                )
            })
            .into_any_element(),
    )
}
