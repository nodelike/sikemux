use std::path::Path;

use sikemux_view::calls::{CallLink, CallOption};

use super::super::prose::{self, Prose};
use super::super::*;
use super::actions::{format_option_label, tiles};
use super::opened::opened_by;
use super::{kbd_chip, Page, HERO_PREVIEW_HEIGHT};
use crate::ui::selectable;

/// The chat whose desk holds the page, and whether it is drawn beside it.
#[derive(Clone, Copy)]
pub(super) struct Chat<'a> {
    pub of: &'a str,
    pub beside: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn story_card(
    call: &PersonCall,
    why_open: bool,
    chat: Chat<'_>,
    page: &WeakEntity<Page>,
    through: Through,
    prose: &Prose<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Div {
    let t = Tokens::get(cx).clone();
    let (chosen, sending, active_opt) = {
        let cards = through.cards.read(cx);
        (
            cards.chosen(call),
            cards.sending(&call.id),
            cards.effective_pick(call).cloned(),
        )
    };
    let asker = &call.asker.agent_id;
    let in_view = chat.beside && asker == chat.of;
    let open_chat = (!asker.is_empty() && !in_view).then(|| {
        let (bench, target) = (through.bench.clone(), through.target.clone());
        let (id, asker) = (call.id.clone(), asker.clone());
        Button::new(
            SharedString::from(format!("call-page-chat-{}", call.id)),
            t!("Open chat"),
            Variant::Ghost,
        )
        .icon(Icon::Message)
        .sized(24., 8., 12.)
        .on_click(move |_, _, cx| {
            bench
                .update(cx, |bench, cx| {
                    // A child agent's desk never holds asks, so its chat opens alone.
                    if bench.is_child_agent(&asker) {
                        bench.open_agent_from(&asker, target.clone(), cx);
                    } else {
                        bench.open_ask(&id, cx);
                    }
                })
                .ok();
        })
    });
    let tail = open_chat.map(|btn| {
        div()
            .flex_1()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(div().ml_auto().child(btn))
            .into_any_element()
    });
    let who = who(call, through, tail, cx);
    let has_tiles = !call.options.is_empty();
    let question = match has_tiles {
        true => prose.selectable(prose.headline_only("call-page", &call.id, window, cx)),
        false => prose.question("call-page", &call.id, px(10.), window, cx),
    }
    .mt(px(10.));
    let hero = hero_preview(call, active_opt.as_ref(), through, &t, cx);
    let link = (call.link.as_ref())
        .filter(|link| {
            !call.tab.as_ref().is_some_and(|tab| {
                let live_url = live_tab_url(tab, through, cx);
                same_site_as_tab(tab, live_url.as_deref(), &link.url)
            })
        })
        .map(|link| div().mt(px(12.)).child(link_tile(call, link, through, &t)));
    let tiles = has_tiles.then(|| {
        div()
            .mt(px(12.))
            .child(tiles(call, &chosen, sending, through, &t))
    });
    let why = why_strip_and_drawer(
        call, has_tiles, why_open, page, through, prose, window, &t, cx,
    );
    let banner = forwarded_ask_banner(call, through, &t, cx);

    div()
        .flex_none()
        .pb(px(10.))
        .flex()
        .flex_col()
        .children(banner)
        .child(who)
        .child(question)
        .children(hero)
        .children(link)
        .children(tiles)
        .children(why)
}

fn forwarded_ask_banner(
    call: &PersonCall,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> Option<AnyElement> {
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let read = through.bench.upgrade();
    if let Some(sender) = &call.from_person {
        let face = read
            .as_ref()
            .map(|b| crate::task_list::face(sender, 20., &b.read(cx).asks, cx))
            .unwrap_or_else(|| {
                ui::initials(&sender.name, &sender.member, 20., cx).into_any_element()
            });
        let project_name = Path::new(&call.project)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| call.project.clone());
        let is_share = call.asker.agent_id.is_empty();
        let heading = if is_share {
            let what = call
                .page
                .as_ref()
                .and_then(|page| read.as_ref()?.read(cx).pages.page(&page.id))
                .and_then(|listed| listed.from_teammate.as_ref())
                .map(|received| match received.kind {
                    sikemux_calls::harness::ReceivedKind::Artifact => t!("an artifact"),
                    sikemux_calls::harness::ReceivedKind::Chat => t!("a chat"),
                    sikemux_calls::harness::ReceivedKind::Screenshot => t!("a screenshot"),
                })
                .unwrap_or_else(|| t!("an artifact"));
            if project_name.is_empty() {
                t!("{who} shared {what}", who = sender.name, what = what)
            } else {
                t!(
                    "{who} shared {what} · {project}",
                    who = sender.name,
                    what = what,
                    project = project_name
                )
            }
        } else if project_name.is_empty() {
            t!(
                "{who} sent you an ask · @{agent}",
                who = sender.name,
                agent = call.asker.name
            )
        } else {
            t!(
                "{who} sent you an ask · {project} · @{agent}",
                who = sender.name,
                project = project_name,
                agent = call.asker.name
            )
        };
        let send_back = (!is_share).then(|| {
            let (bench_back, call_id, sender_name) =
                (through.bench.clone(), call.id.clone(), sender.name.clone());
            BaseButton::new(SharedString::from(format!("call-send-back-{}", call.id)))
                .h(px(24.))
                .px(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .rounded(radius_2())
                .border(theme::border())
                .border_color(t.border_strong)
                .text_size(theme::ui_text(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .hover(move |s| s.bg(hover).text_color(ink))
                .on_click(move |_, _, cx| {
                    let _ = bench_back.update(cx, |bench, cx| {
                        bench.send_back_forwarded_ask(&call_id, &sender_name, cx);
                    });
                })
                .child(ui::icon(Icon::Reply, 12.).text_color(t.text_secondary))
                .child(t!("Send back"))
        });

        return Some(
            div()
                .w_full()
                .mb(px(14.))
                .px(px(11.))
                .py(px(9.))
                .rounded(theme::radius_3())
                .bg(t.surface_raised)
                .border(theme::border())
                .border_color(t.border)
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .child(
                            div()
                                .size(px(20.))
                                .rounded_full()
                                .overflow_hidden()
                                .flex_none()
                                .child(face),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::ui_text(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(heading),
                        )
                        .children(send_back),
                )
                .children(call.from_note.as_deref().map(|note| {
                    div()
                        .ml(px(29.))
                        .pl(px(9.))
                        .border_l(theme::border())
                        .border_color(t.border_strong)
                        .text_size(theme::ui_text(12.5))
                        .text_color(t.text_secondary)
                        .child(note.to_owned())
                }))
                .into_any_element(),
        );
    }

    if let Some(by) = &call.returned_by {
        let face = read
            .as_ref()
            .map(|b| crate::task_list::face(by, 18., &b.read(cx).asks, cx))
            .unwrap_or_else(|| ui::initials(&by.name, &by.member, 18., cx).into_any_element());
        return Some(
            div()
                .w_full()
                .mb(px(12.))
                .px(px(11.))
                .py(px(8.))
                .rounded(theme::radius_3())
                .bg(t.surface_raised)
                .border(theme::border())
                .border_color(t.border)
                .flex()
                .items_center()
                .gap(px(9.))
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
                        .flex_1()
                        .min_w_0()
                        .text_size(theme::ui_text(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(t!("{who} sent it back", who = by.name)),
                )
                .into_any_element(),
        );
    }
    None
}

fn hero_preview(
    call: &PersonCall,
    active_opt: Option<&CallOption>,
    through: Through,
    t: &Tokens,
    cx: &mut App,
) -> Option<gpui_kit::Div> {
    let pictured_opts: Vec<(usize, &CallOption)> = call
        .options
        .iter()
        .enumerate()
        .filter(|(_, opt)| opt.picture.is_some())
        .collect();
    if !pictured_opts.is_empty() {
        let active_ix = active_opt
            .and_then(|opt| pictured_opts.iter().position(|(_, item)| item.id == opt.id))
            .unwrap_or(0);
        let &(_, shown_opt) = pictured_opts.get(active_ix)?;
        let shown = shown_opt.picture.as_deref().map(|path| {
            picture(
                SharedString::from(format!("call-hero-pic-{}-{active_ix}", call.id)),
                path,
                shown_opt.label.clone(),
                Fill::Contain,
                through.bench,
                t,
            )
            .size_full()
            .rounded(px(4.))
            .border_0()
        });
        let dots = pictured_opts.iter().enumerate().map(|(ix, (_, opt))| {
            let on = ix == active_ix;
            let (cards, call_id, opt_id) = (through.cards.clone(), call.id.clone(), opt.id.clone());
            BaseButton::new(SharedString::from(format!(
                "call-hero-dot-{}-{ix}",
                call.id
            )))
            .size(px(8.))
            .rounded_full()
            .bg(if on { t.accent } else { t.line })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cards.update(cx, |cards, cx| {
                    cards.set_chosen(&call_id, opt_id.clone(), cx)
                });
            })
        });
        let open_art = call.page.as_ref().map(|linked| {
            let (bench, id, page_id) = (through.bench.clone(), call.id.clone(), linked.id.clone());
            let hover = t.surface_hover;
            BaseButton::new(SharedString::from(format!("call-hero-open-{}", call.id)))
                .h(px(24.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(5.))
                .rounded(radius_2())
                .bg(t.surface_raised.opacity(0.92))
                .border(theme::border())
                .border_color(t.border)
                .text_size(theme::ui_text(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .hover(move |s| s.bg(hover))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let _ = bench.update(cx, |bench, cx| {
                        bench.open_call_page_with_window(&id, &page_id, window, cx)
                    });
                })
                .child(ui::icon(Icon::Resize, 11.5).text_color(t.text_secondary))
                .child(t!("Open"))
        });
        return Some(
            div()
                .mt(px(14.))
                .relative()
                .w_full()
                .h(px(HERO_PREVIEW_HEIGHT))
                .rounded(px(10.))
                .border(theme::border())
                .border_color(t.border)
                .bg(t.surface_sunken)
                .overflow_hidden()
                .p(px(12.))
                .children(shown)
                .child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .bottom(px(10.))
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(radius_2())
                        .bg(t.surface_raised.opacity(0.92))
                        .border(theme::border())
                        .border_color(t.line_soft)
                        .child(
                            div()
                                .text_size(theme::ui_text(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_secondary)
                                .child(short_option_label(shown_opt)),
                        )
                        .children(dots),
                )
                .when_some(open_art, |frame, btn| {
                    frame.child(div().absolute().right(px(10.)).bottom(px(10.)).child(btn))
                }),
        );
    }

    if let Some(tab) = call.tab.as_ref() {
        return Some(div().mt(px(14.)).child(tab_tile(
            SharedString::from(format!("call-page-tab-{}", call.id)),
            call,
            tab,
            None,
            through,
            t,
            cx,
        )));
    }

    let front = front_row(
        SharedString::from(format!("call-page-front-{}", call.id)),
        call,
        None,
        through,
        t,
        cx,
    );
    let page = linked_page(
        SharedString::from(format!("call-page-pages-{}", call.id)),
        call,
        None,
        through,
        cx,
    );
    if front.is_none() && page.is_none() {
        return None;
    }
    Some(
        div()
            .mt(px(14.))
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .children(front)
            .children(page),
    )
}

#[allow(clippy::too_many_arguments)]
fn why_strip_and_drawer(
    call: &PersonCall,
    body_in_drawer: bool,
    why_open: bool,
    page: &WeakEntity<Page>,
    through: Through,
    prose: &Prose<'_>,
    window: &mut Window,
    t: &Tokens,
    cx: &mut App,
) -> Option<gpui_kit::Div> {
    let pick_detail = call
        .pick
        .as_ref()
        .and_then(|pick| call.options.iter().find(|option| &option.id == pick))
        .and_then(|option| option.detail.as_deref());
    let option_details =
        body_in_drawer && call.options.iter().any(|option| option.detail.is_some());
    let body_moved = body_in_drawer && prose.rendered.body.is_some();
    let summary_text = pick_detail
        .or(call.context.as_deref())
        .or(call.against.as_deref())
        .or_else(|| call.evidence.first().map(|e| e.what.as_str()));
    let has_drawer = summary_text.is_some()
        || body_moved
        || option_details
        || !call.opened.is_empty()
        || call.action.is_some();
    if !has_drawer {
        return None;
    }
    let tag = if call.pick.is_some() {
        t!("PICK")
    } else {
        t!("WHY")
    };
    let preview_line = summary_text
        .map(|s| s.lines().next().unwrap_or(s).trim().to_owned())
        .unwrap_or_else(|| t!("See context and details").to_owned());
    let ink = t.text_secondary;
    let page_toggle = page.clone();
    let strip = BaseButton::new(SharedString::from(format!("call-why-strip-{}", call.id)))
        .w_full()
        .h(px(30.))
        .mt(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_color(t.text_tertiary)
        .hover(move |s| s.text_color(ink))
        .on_click(move |_, _, cx| {
            let _ = page_toggle.update(cx, |page, cx| page.toggle_why(cx));
        })
        .child(
            div()
                .flex_none()
                .text_size(theme::ui_text(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.live)
                .child(tag),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(12.))
                .child(preview_line),
        )
        .child(kbd_chip("Space", false, t));

    let drawer = why_open.then(|| {
        let label = |words: &str| {
            div()
                .text_size(theme::ui_text(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_tertiary)
                .child(words.to_owned())
        };
        let body = body_in_drawer
            .then(|| prose.body("call-page", &call.id, window, cx))
            .flatten();
        let against = prose.rendered.against.as_ref().map(|against| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(label(t!("AGAINST")))
                .child(prose.pen.markdown_with(
                    &prose.styles.against,
                    SharedString::from(format!("call-page-against-{}", call.id)),
                    against,
                    window,
                    cx,
                ))
        });
        let options = option_details.then(|| {
            div().flex().flex_col().gap(px(4.)).children(
                call.options.iter().enumerate().filter_map(|(ix, option)| {
                    let detail = option.detail.as_deref()?;
                    Some(
                        div()
                            .text_size(theme::ui_text(12.5))
                            .line_height(relative(1.45))
                            .text_color(t.text_tertiary)
                            .child(selectable::plain(
                                SharedString::from(format!("call-option-detail-{}-{ix}", call.id)),
                                format!("{}: {detail}", format_option_label(ix, &option.label)),
                            )),
                    )
                }),
            )
        });
        let context = prose.rendered.context.as_ref().map(|context| {
            prose::block(prose.pen.markdown(
                SharedString::from(format!("call-page-context-{}", call.id)),
                context,
                window,
                cx,
            ))
        });
        let evidence = prose
            .rendered
            .evidence
            .iter()
            .enumerate()
            .map(|(ix, evidence)| {
                prose::block(prose.pen.markdown_with(
                    &prose.styles.evidence,
                    SharedString::from(format!("call-page-evidence-{ix}-{}", call.id)),
                    evidence,
                    window,
                    cx,
                ))
            });
        let blocks: Vec<gpui_kit::Div> = body
            .into_iter()
            .chain(context)
            .chain(against)
            .chain(options)
            .chain(evidence)
            .collect();
        let reading = (!blocks.is_empty())
            .then(|| prose.selectable(div().flex().flex_col().gap(px(8.)).children(blocks)));
        let runs = call.action.as_deref().map(|action| runs(call, action, t));
        let opened = opened_by(call, through, t, cx);
        div()
            .mb(px(4.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(8.))
            .border(theme::border())
            .border_color(t.line)
            .bg(t.surface_composer)
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(theme::ui_text(12.5))
            .text_color(t.text_secondary)
            .children(reading)
            .children(runs)
            .children(opened)
    });

    Some(div().flex().flex_col().child(strip).children(drawer))
}

fn link_tile(call: &PersonCall, link: &CallLink, through: Through, t: &Tokens) -> AnyElement {
    let mark = crate::chat::link::service_mark(&link.url).unwrap_or(Icon::Globe);
    let url = (link.label != link.url).then(|| {
        div()
            .min_w_0()
            .truncate()
            .text_size(theme::ui_text(12.))
            .text_color(t.text_tertiary)
            .child(link.url.clone())
    });
    let bench = through.bench.clone();
    let (place, held) = (through.target.place().clone(), call.clone());
    let href = link.url.clone();
    let hover = crate::see_through::hovered_surface(t);
    BaseButton::new(SharedString::from(format!("call-link-{}", call.id)))
        .w_full()
        .h(px(44.))
        .px(px(14.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(theme::radius_3())
        .border(crate::theme::border())
        .border_color(t.border)
        .bg(t.surface_composer)
        .hover(move |style| style.bg(hover))
        .child(ui::icon(mark, 14.).text_color(t.text_secondary))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(SPACE_2)
                .child(
                    div()
                        .flex_none()
                        .text_size(theme::ui_text(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(link.label.clone()),
                )
                .children(url),
        )
        .child(ui::icon(Icon::ExternalLink, 12.).text_color(t.text_tertiary))
        .on_click(move |_, window, cx| {
            let desk = (bench.read_with(cx, |bench, _| bench.desk_showing(&place, &held)))
                .unwrap_or_else(|_| held.desk().to_owned());
            crate::chat::link::open(&href, &desk, &bench, window, cx);
        })
        .into_any_element()
}

fn runs(call: &PersonCall, action: &str, t: &Tokens) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(
            div()
                .text_size(theme::ui_text(12.))
                .text_color(t.text_tertiary)
                .child(t!("What runs")),
        )
        .child(
            div()
                .px(SPACE_3_PX)
                .py(px(9.))
                .rounded(px(8.))
                .border(crate::theme::border())
                .border_color(t.line_soft)
                .bg(t.surface_sunken)
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(12.))
                .line_height(relative(1.55))
                .text_color(t.text_secondary)
                .child(selectable::plain(
                    SharedString::from(format!("call-page-action-{}", call.id)),
                    action.to_owned(),
                )),
        )
}
