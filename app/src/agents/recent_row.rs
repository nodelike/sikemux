use std::rc::Rc;

use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, AnyElement, App, ClickEvent, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_calls::call;
use sikemux_calls::saved_sessions::{RecentChat, RecentRenamed};
use sikemux_calls::workspace::PinChatParams;
use sikemux_view::device::RecentInfo;

use crate::icons::Icon;
use crate::rail::Rail;
use crate::theme::{Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_4, TEXT_2XS};
use crate::ui::{self, Clicks, IconButton, Row};
use crate::workbench::Workbench;

const RECENT_ROW: &str = "recent-row";

pub(super) type Click = Rc<dyn Fn(&mut Window, &mut App)>;

pub(super) fn recent_row(
    bench: &Workbench,
    recent: &RecentInfo,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let waiting = recent.triggers.len();
    let number = bench.rails.numbers.badge(&recent.id, cx);
    let numbered = number.is_some();
    let tail = match (number, recent.pinned) {
        (Some(number), _) => number,
        _ if waiting > 0 => div()
            .flex()
            .items_center()
            .gap(px(3.))
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Timer, 11.).text_color(t.text_tertiary))
            .child(ui::mono(waiting.to_string(), TEXT_2XS, cx))
            .into_any_element(),
        (_, true) => ui::gives_way(
            RECENT_ROW,
            ui::icon(Icon::Pin, 11.).text_color(t.text_tertiary),
        )
        .into_any_element(),
        (_, false) => ui::mono(ui::time::age(recent.active_at), TEXT_2XS, cx).into_any_element(),
    };
    let elsewhere = (bench.found_host(&recent.id))
        .map(|key| SharedString::from(t!("On {host}", host = bench.host_name(key))));
    let row = Row::new(
        SharedString::from(format!("recent-{}", recent.id)),
        recent.title.clone(),
    )
    .mark(22., ui::mark(&recent.provider, 20., cx))
    .compact(bench.rail_compact())
    .when_some(bench.said_in(&recent.id), |row, said| {
        row.subtitle(crate::pickers::recent::said_line(said, cx))
    })
    .tip(elsewhere)
    .child(tail)
    .on_click(cx.listener({
        let recent = recent.clone();
        move |bench, _, _, cx| bench.take_up_chat(&recent, cx)
    }));
    if bench.found_host(&recent.id).is_some() {
        return div()
            .id(SharedString::from(format!("recent-menu-{}", recent.id)))
            .child(row)
            .into_any_element();
    }
    let pin = pin_chat(&cx.entity(), recent);
    let unpin = (recent.pinned && !numbered).then(|| {
        let unpin = pin.1.clone();
        ui::hover_actions(RECENT_ROW)
            .top_0()
            .h(px(crate::theme::dense(if bench.rail_compact() {
                27.
            } else {
                28.
            })))
            .child(
                IconButton::new(
                    SharedString::from(format!("unpin-{}", recent.id)),
                    Icon::PinOff,
                    t!("Unpin {title}", title = recent.title),
                )
                .small()
                .pressed(true)
                .on_click(move |_, window, cx| unpin(window, cx)),
            )
    });
    let deletable = bench
        .reads
        .catalog
        .kind(&recent.provider)
        .is_some_and(|kind| kind.deletable_chats);
    let (this, chat) = (cx.weak_entity(), recent.clone());
    let key = crate::agents::card::paused_key(&recent.id);
    let card = crate::agents::card::paused(bench, recent, cx);
    let dragged = crate::drag::DraggedChat {
        open: None,
        agent: None,
        recent: Some(recent.id.clone()),
        pinned: recent.pinned,
        tab: None,
        label: recent.title.clone().into(),
    };
    let wrap = div()
        .id(SharedString::from(format!("recent-menu-{}", recent.id)))
        .group(RECENT_ROW)
        .relative();
    let (keyed_id, label) = (format!("recent-{}", recent.id), recent.title.clone());
    let row = crate::drag::chat(wrap, dragged, cx.weak_entity())
        .when(waiting > 0, |wrap| {
            let rest = key.clone();
            wrap.on_hover(cx.listener(move |bench, inside: &bool, _, cx| {
                bench.rest_on_agent(&rest, *inside, cx)
            }))
            .on_mouse_move(cx.listener(move |bench, _, _, cx| bench.move_on_agent(&key, cx)))
        })
        .child(row)
        .children(unpin)
        .when(card.is_some(), |wrap| {
            wrap.child(crate::agents::card::follow_row(cx.entity()))
        })
        .children(card.map(|card| div().absolute().top_0().left_0().child(card)))
        .context_menu(ui::menu(move |popup, _, cx| {
            let (label, pin) = pin.clone();
            let pin = PopupMenuItem::new(label)
                .icon(Icon::Pin)
                .on_click(move |_, window, cx| pin(window, cx));
            if chat.pinned {
                return popup.item(pin);
            }
            let on = |work: fn(&mut Workbench, &RecentInfo, &mut Context<Workbench>)| {
                let (this, chat) = (this.clone(), chat.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |bench, cx| work(bench, &chat, cx));
                }
            };
            let popup = popup
                .item(
                    PopupMenuItem::new(t!("Open"))
                        .icon(Icon::Message)
                        .on_click(on(|bench, chat, cx| bench.resume_chat(chat, cx))),
                )
                .when(!chat.chief, |popup| {
                    popup.item(
                        PopupMenuItem::new(t!("Rename…"))
                            .icon(Icon::Pencil)
                            .on_click(on(rename_recent)),
                    )
                })
                .item(pin);
            if !deletable {
                return popup;
            }
            popup.separator().item(
                ui::MenuRow::new(t!("Delete…"))
                    .icon(Icon::Trash)
                    .danger(true)
                    .item(cx)
                    .on_click(on(delete_recent)),
            )
        }));
    (bench.rails.keyed(Rail::Agents)).row(keyed_id, label, row, cx)
}

pub(super) fn older_when_seen(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let (scroll, this) = (bench.rails.scroll.clone(), cx.weak_entity());
    canvas(
        move |bounds, _, cx| {
            if bounds.top() <= scroll.bounds().bottom() {
                cx.defer(move |cx| {
                    let _ = this.update(cx, |bench, cx| {
                        bench.look_for_older(true, crate::pickers::recent::PAGE, cx)
                    });
                });
            }
        },
        |_, _, _, _| {},
    )
    .w_full()
    .h(px(1.))
    .into_any_element()
}

pub(super) fn other_hosts_line(
    bench: &Workbench,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let older = bench
        .older
        .as_ref()
        .filter(|_| !bench.filter_text().is_empty())?;
    if !bench.searches_hosts() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let line = div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .pt(SPACE_2)
        .pb(SPACE_1)
        .pl(px(46.))
        .pr(SPACE_4)
        .text_size(crate::theme::ui_text(TEXT_2XS))
        .text_color(t.text_tertiary);
    if !older.asking.is_empty() {
        let asking = match older.asking.len() {
            1 => SharedString::from(t!("Asking 1 more host…")),
            count => t!("Asking {count} more hosts…", count = count).into(),
        };
        return Some(
            line.child(ui::working(9., t.text_tertiary))
                .child(asking)
                .into_any_element(),
        );
    }
    if older.unanswered.is_empty() {
        return None;
    }
    let names: Vec<SharedString> = (older.unanswered.iter())
        .map(|key| bench.host_name(key))
        .collect();
    let silent = t!("{hosts} didn't answer", hosts = names.join(", "));
    let unanswered = older.unanswered.clone();
    let again = div()
        .id("search-hosts-again")
        .text_color(t.text_secondary)
        .hover(|again| again.text_color(t.text_primary))
        .child(t!("Try again"))
        .clicks(cx.listener(move |bench, _, _, cx| bench.search_hosts(unanswered.clone(), cx)));
    Some(
        line.child(silent)
            .child("·")
            .child(again)
            .into_any_element(),
    )
}

fn rename_recent(bench: &mut Workbench, chat: &RecentInfo, cx: &mut Context<Workbench>) {
    let (recent, cwd) = (chat.id.clone(), chat.cwd.clone());
    bench.prompt(
        t!("Rename chat"),
        chat.title.clone(),
        move |bench, title, _, _| {
            if !title.trim().is_empty() {
                bench
                    .target()
                    .call_typed::<call::RenameRecent>(RecentRenamed {
                        recent: recent.clone(),
                        title: title.trim().to_owned(),
                        cwd: Some(cwd.clone()),
                    });
                bench.retitle_older(&recent, title.trim());
            }
        },
        cx,
    );
}

fn delete_recent(bench: &mut Workbench, chat: &RecentInfo, cx: &mut Context<Workbench>) {
    let (recent, cwd) = (chat.id.clone(), chat.cwd.clone());
    bench.confirm(
        t!("Delete this chat?"),
        t!(
            "“{title}” will be removed from disk for good and can no longer be resumed.",
            title = chat.title
        ),
        t!("Delete"),
        true,
        move |bench, yes, _, _| {
            if yes {
                bench.target().call_typed::<call::DeleteRecent>(RecentChat {
                    recent: recent.clone(),
                    cwd: Some(cwd.clone()),
                });
                bench.forget_older(&recent);
            }
        },
        cx,
    );
}

pub(super) fn pin_chat(this: &Entity<Workbench>, recent: &RecentInfo) -> (&'static str, Click) {
    let (this, id, pinned) = (this.clone(), recent.id.clone(), recent.pinned);
    let label = if pinned { t!("Unpin") } else { t!("Pin") };
    let pin = move |_: &mut Window, cx: &mut App| {
        let params = PinChatParams {
            recent: id.clone(),
            pinned: !pinned,
        };
        this.update(cx, |bench, _| {
            bench.target().call_typed::<call::PinChat>(params)
        });
    };
    (label, Rc::new(pin))
}
