//! Asks over the whole window whether a phone waiting to connect may, or another host on the
//! account asking to link, the one that has waited longest first, since each gives up after two
//! minutes. One that starts waiting while Sikemux is in the background is announced with a
//! notification and a bounce. Right after signing in, it first asks once about every phone
//! already on the account, as the Mac does.

use crate::ui::Clicks;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, div, px, AnyElement, App, ClipboardItem, Context, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, KeyBinding, ParentElement, SharedString, Styled, Window,
};
use serde_json::Value;
use sikemux_accounts::protocol::Device;
use sikemux_calls::account::{JoinOrgParams, SeatFoldLink};
use sikemux_calls::call;
use sikemux_calls::outside::OutsideAnswer;
use sikemux_calls::outside::OutsideWaiting;
use sikemux_calls::params::NoParams;
use sikemux_wire::protocol::{AllowedDevice, DeviceAccess, PendingDevice};

use crate::core::{typed_call, Ask, RemoteAsk, Target};
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_2, SPACE_2H, SPACE_3, SPACE_3H, SPACE_4, TEXT_2XS, TEXT_2XS_H,
    TEXT_SM, TEXT_XS,
};
use crate::ui::{self, Button, Variant};
use crate::workbench::Workbench;

actions!(pairing, [Allow, Decline, OtherAccess]);

const CONTEXT: &str = "Pairing";

pub fn install(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", Allow, Some(CONTEXT)),
        KeyBinding::new("escape", Decline, Some(CONTEXT)),
        KeyBinding::new("up", OtherAccess, Some(CONTEXT)),
        KeyBinding::new("down", OtherAccess, Some(CONTEXT)),
    ]);
}

/// The question while a phone or host waits: the access a phone would get, the hosts asking to
/// link, and the requests already told of.
pub struct RemotePairing {
    access: DeviceAccess,
    links: Vec<PendingDevice>,
    /// The phones on the account this host has not paired, asked about once after signing in.
    phones: Vec<AllowedDevice>,
    announced: HashSet<String>,
    ticking: bool,
    focus: FocusHandle,
}

impl RemotePairing {
    pub fn new(cx: &mut App) -> Self {
        Self {
            access: DeviceAccess::Full,
            links: Vec::new(),
            phones: Vec::new(),
            announced: HashSet::new(),
            ticking: false,
            focus: cx.focus_handle(),
        }
    }
}

/// Who waits: a phone that wants to connect, another host on the account that wants to link,
/// or a program on this computer, such as Claude Code, that wants to use the chats.
#[derive(Clone, Copy, PartialEq)]
enum Asker {
    Phone,
    Host,
    App,
}

impl Asker {
    fn name(self, request: &PendingDevice) -> String {
        match (request.name.is_empty(), self) {
            (false, _) => request.name.clone(),
            (true, Asker::Phone) => t!("A phone").into(),
            (true, Asker::Host) => t!("Another host").into(),
            (true, Asker::App) => t!("An app").into(),
        }
    }

    /// What the question says, on two lines.
    fn lines(self, name: &str) -> (String, &'static str) {
        match self {
            Asker::Phone => (
                t!("{name} wants to connect", name = name),
                t!("to this host"),
            ),
            Asker::Host => (
                t!("{name} wants to link", name = name),
                t!("with this host"),
            ),
            Asker::App => (
                t!("{name} wants to use", name = name),
                t!("your chats on this host"),
            ),
        }
    }

    /// What the notification says while Sikemux is in the background.
    fn notice(self, name: &str) -> (String, &'static str) {
        match self {
            Asker::Phone => (
                t!("{name} wants to connect to this host", name = name),
                t!("It is signed in to your Sikemux account. Allow or decline it in Sikemux."),
            ),
            Asker::Host => (
                t!("{name} wants to link with this host", name = name),
                t!("Its agents could start agents here. Allow or decline it in Sikemux."),
            ),
            Asker::App => (
                t!("{name} wants to use your chats", name = name),
                t!("It is signing in from this computer. Allow or decline it in Sikemux."),
            ),
        }
    }
}

const APP_ACCESS: [(DeviceAccess, Icon, &str, &str); 2] = [
    (
        DeviceAccess::Full,
        Icon::Pointer,
        n!("Full control"),
        n!("Start chats, send them messages, stop their turns"),
    ),
    (
        DeviceAccess::Watch,
        Icon::Eye,
        n!("Watch only"),
        n!("List and read chats"),
    ),
];

const ACCESS: [(DeviceAccess, Icon, &str, &str); 2] = [
    (
        DeviceAccess::Full,
        Icon::Pointer,
        n!("Full control"),
        n!("Start chats, answer agents, type in terminals"),
    ),
    (
        DeviceAccess::Watch,
        Icon::Eye,
        n!("Watch only"),
        n!("See chats and terminals, answer what agents ask"),
    ),
];

impl Workbench {
    /// Whether a phone or host waits on the person's answer, or the account's phones do.
    pub(crate) fn someone_waits(&self) -> bool {
        !self.pairing.phones.is_empty() || self.waiting().is_some()
    }

    /// Every phone, host and app waiting, as the person would be asked about them.
    fn waiting_all(&self) -> Vec<(Asker, PendingDevice)> {
        let phones = self
            .remote
            .iter()
            .flat_map(|remote| &remote.pending)
            .map(|request| (Asker::Phone, request.clone()));
        let hosts = self
            .pairing
            .links
            .iter()
            .map(|request| (Asker::Host, request.clone()));
        let apps = self
            .reads
            .outside
            .iter()
            .flat_map(|outside| &outside.waiting)
            .map(|app| {
                let request = PendingDevice {
                    id: app.id.clone(),
                    device_id: app.id.clone(),
                    name: app.name.clone(),
                    platform: String::new(),
                    from_account: false,
                    expires_at: app.expires_at,
                };
                (Asker::App, request)
            });
        phones.chain(hosts).chain(apps).collect()
    }

    /// The app waiting under `id`, with the digits its sign-in shows and where it returns to.
    fn app_waiting(&self, id: &str) -> Option<&OutsideWaiting> {
        let outside = self.reads.outside.as_ref()?;
        outside.waiting.iter().find(|app| app.id == id)
    }

    /// The phone, host or app that has waited longest, which the person is asked about first.
    fn waiting(&self) -> Option<(Asker, PendingDevice)> {
        self.waiting_all()
            .into_iter()
            .min_by_key(|(_, request)| request.expires_at)
    }

    fn answer_pairing(&mut self, allow: bool, cx: &mut Context<Self>) {
        if !self.pairing.phones.is_empty() {
            return self.answer_account_phones(allow, cx);
        }
        let Some((asker, id)) = self.waiting().map(|(asker, request)| (asker, request.id)) else {
            return;
        };
        let access = std::mem::replace(&mut self.pairing.access, DeviceAccess::Full);
        let access = match asker {
            Asker::Phone | Asker::App => access,
            Asker::Host => DeviceAccess::Full,
        };
        if asker == Asker::App {
            if let Some(outside) = &mut self.reads.outside {
                outside.waiting.retain(|app| app.id != id);
            }
            let answer = OutsideAnswer { id, allow, access };
            let _ = self.asks.send(typed_call::<call::AnswerOutside>(answer));
            self.parts.redraw(&self.parts.over, cx);
            return;
        }
        self.pairing.links.retain(|request| request.id != id);
        let _ = self
            .asks
            .send(Ask::Remote(RemoteAsk::Answer { id, allow, access }));
        self.parts.redraw(&self.parts.over, cx);
    }
}

impl Workbench {
    /// Lets every phone on the account connect, or declines only those already waiting, as the
    /// Mac does: the others can still ask later.
    fn answer_account_phones(&mut self, allow: bool, cx: &mut Context<Self>) {
        let access = std::mem::replace(&mut self.pairing.access, DeviceAccess::Full);
        let mut phones = std::mem::take(&mut self.pairing.phones);
        if allow {
            for phone in &mut phones {
                phone.access = access;
            }
            let _ = self.asks.send(Ask::Remote(RemoteAsk::Allow(phones)));
        } else {
            let waiting: Vec<String> = self
                .remote
                .iter()
                .flat_map(|remote| &remote.pending)
                .filter(|request| phones.iter().any(|phone| phone.id == request.device_id))
                .map(|request| request.id.clone())
                .collect();
            for id in waiting {
                let answer = RemoteAsk::Answer {
                    id,
                    allow: false,
                    access,
                };
                let _ = self.asks.send(Ask::Remote(answer));
            }
        }
        self.parts.redraw(&self.parts.over, cx);
        cx.notify();
    }
}

/// Right after signing in, reads the phones already on the account that this host has not
/// paired, to ask about them all at once.
pub fn offer_account_phones(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let asked = Target::here(&bench.asks).request_typed::<call::AccountPhones>(NoParams {});
    cx.spawn(async move |bench, cx| {
        let Ok(found) = asked.await else {
            return;
        };
        let platform_word = |phone: &Device| match serde_json::to_value(phone.platform) {
            Ok(Value::String(word)) => word,
            _ => String::new(),
        };
        let phones: Vec<AllowedDevice> = found
            .into_iter()
            .map(|phone| AllowedDevice {
                platform: platform_word(&phone),
                id: phone.key.to_string(),
                name: phone.name,
                access: DeviceAccess::Full,
            })
            .filter(|phone| !phone.id.is_empty())
            .collect();
        let _ = bench.update(cx, |bench, cx| {
            bench.pairing.phones = phones;
            bench.parts.redraw(&bench.parts.over, cx);
            cx.notify();
        });
    })
    .detach();
}

/// Hears what the core says of phones waiting, and reads again which hosts ask to link.
pub fn remote_moved(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let asked = Target::here(&bench.asks).request_typed::<call::RemotePairing>(NoParams {});
    cx.spawn(async move |bench, cx| {
        let Ok(pairing) = asked.await else {
            return;
        };
        let _ = bench.update(cx, |bench, cx| {
            bench.pairing.links = pairing.pending_links;
            waiting_moved(bench, cx);
        });
    })
    .detach();
    waiting_moved(bench, cx);
}

/// Tells the person of phones and hosts that started waiting while Sikemux is in the background,
/// and keeps the countdown moving while one waits.
fn waiting_moved(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let waiting = bench.waiting_all();
    let fresh: Vec<&(Asker, PendingDevice)> = waiting
        .iter()
        .filter(|(_, request)| !bench.pairing.announced.contains(&request.id))
        .collect();
    if !fresh.is_empty() && cx.active_window().is_none() {
        if let Some(window) = cx.windows().first().copied() {
            let _ = window.update(cx, |_, window, _| window.request_attention());
        }
        for (asker, request) in &fresh {
            let (title, body) = asker.notice(&asker.name(request));
            crate::notifications::post(title, body.into(), None, cx);
        }
    }
    bench.pairing.announced = waiting
        .iter()
        .map(|(_, request)| request.id.clone())
        .collect();
    if !waiting.is_empty() && !bench.pairing.ticking {
        bench.pairing.ticking = true;
        cx.spawn(async move |bench, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let going = bench.update(cx, |bench, cx| {
                let going = bench.waiting().is_some();
                bench.pairing.ticking = going;
                match going {
                    true => bench.parts.redraw(&bench.parts.over, cx),
                    false => cx.notify(),
                }
                going
            });
            if !matches!(going, Ok(true)) {
                return;
            }
        })
        .detach();
    }
    bench.redraw(
        crate::workbench::PartSet::OVER | crate::workbench::PartSet::SHELL,
        cx,
    );
}

/// What is left of the two minutes, as m:ss.
fn waits(expires_at: u64) -> String {
    let now = crate::ui::time::now_ms();
    let left = expires_at.saturating_sub(now).div_ceil(1000);
    format!("{}:{:02}", left / 60, left % 60)
}

pub fn overlay(
    bench: &Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let phones = &bench.pairing.phones;
    let waiting = bench.waiting();
    if phones.is_empty() && waiting.is_none() {
        return None;
    }
    let asker = waiting
        .as_ref()
        .filter(|_| phones.is_empty())
        .map(|(asker, _)| *asker);
    let host = asker == Some(Asker::Host);
    let app = waiting
        .as_ref()
        .filter(|_| asker == Some(Asker::App))
        .and_then(|(_, request)| bench.app_waiting(&request.id));
    let t = Tokens::get(cx).clone();
    if !bench.pairing.focus.is_focused(window) {
        cx.defer_in(window, |bench, window, cx| {
            bench.pairing.focus.focus(window, cx)
        });
    }
    let (first, second) = match (phones.as_slice(), &waiting) {
        ([], Some((asker, request))) => asker.lines(&asker.name(request)),
        (phones, _) => {
            let who = match phones {
                [one] if !one.name.is_empty() => one.name.clone(),
                [_] => t!("your phone").to_owned(),
                many => t!("your {count} phones", count = many.len()),
            };
            (t!("Let {who} connect", who = who), t!("to this host?"))
        }
    };
    let names = (phones.len() > 1).then(|| {
        phones
            .iter()
            .map(|phone| phone.name.as_str())
            .collect::<Vec<_>>()
            .join(" · ")
    });
    let waits_for = waiting
        .as_ref()
        .filter(|_| phones.is_empty())
        .map(|(_, request)| waits(request.expires_at));
    let decline = if phones.is_empty() {
        t!("Decline")
    } else {
        t!("Not now")
    };
    let account = bench
        .this_view()
        .and_then(|view| view.account.as_deref())
        .map(|account| {
            account
                .name
                .clone()
                .unwrap_or_else(|| t!("Your account").into())
        });
    let tile = |icon: Icon| {
        div()
            .size(px(72.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme::radius_4())
            .border(crate::theme::border())
            .border_color(t.border)
            .bg(t.surface_raised)
            .child(ui::icon(icon, 36.).text_color(t.text_primary))
    };
    let access_rows = if app.is_some() { &APP_ACCESS } else { &ACCESS };
    let choices = access_rows.iter().map(|&(access, icon, label, detail)| {
        let on = bench.pairing.access == access;
        div()
            .id(SharedString::from(format!("pairing-{label}")))
            .w(px(360.))
            .flex()
            .items_center()
            .gap(SPACE_3)
            .px(SPACE_3H)
            .py(SPACE_2H)
            .rounded(theme::radius_3())
            .border(crate::theme::border())
            .border_color(if on { t.text_secondary } else { t.border })
            .when(on, |choice| choice.bg(t.surface_chosen))
            .child(ui::icon(icon, 16.).text_color(t.text_secondary))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(SPACE_0)
                    .child(
                        ui::text(crate::i18n::tr(label), TEXT_SM, FontWeight::MEDIUM)
                            .text_color(t.text_primary),
                    )
                    .child(
                        ui::text(crate::i18n::tr(detail), TEXT_2XS_H, FontWeight::NORMAL)
                            .text_color(t.text_tertiary),
                    ),
            )
            .clicks(cx.listener(move |bench, _, _, cx| {
                bench.pairing.access = access;
                bench.parts.redraw(&bench.parts.over, cx);
            }))
    });
    let hint = |keys: &'static str, what: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(ui::kbd(keys, cx))
            .child(ui::text(what, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary))
    };
    let column = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(18.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_3H)
                .child(tile(match asker {
                    Some(Asker::Host) => {
                        crate::hosts::host_icon(sikemux_view::device::HostKind::default())
                    }
                    Some(Asker::App) => Icon::Terminal,
                    _ => Icon::Phone,
                }))
                .child(div().w(px(48.)).h(px(1.)).bg(t.border))
                .child(tile(crate::hosts::host_icon(bench.this_host_kind()))),
        )
        .child(
            div()
                .text_center()
                .text_size(crate::theme::ui_text(22.))
                .text_color(t.text_primary)
                .child(first)
                .child(div().child(second)),
        )
        .children(names.map(|names| {
            div()
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.text_secondary)
                .child(names)
        }))
        .when(host, |column| {
            column.child(
                div()
                    .text_size(crate::theme::ui_text(TEXT_XS))
                    .text_color(t.text_secondary)
                    .child(t!(
                        "Its agents could start agents here, on this host's sign-ins."
                    )),
            )
        })
        .children(app.map(|app| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(SPACE_2)
                .child(
                    ui::text(
                        t!("Allow it only if its sign-in page shows"),
                        TEXT_XS,
                        FontWeight::NORMAL,
                    )
                    .text_color(t.text_secondary),
                )
                .child(
                    div()
                        .font_family(theme::mono_font())
                        .text_size(crate::theme::ui_text(28.))
                        .text_color(t.text_primary)
                        .child(app.check.clone()),
                )
                .children(app.redirect.as_ref().map(|redirect| {
                    ui::text(
                        t!("Signs in through {redirect}", redirect = redirect),
                        TEXT_2XS,
                        FontWeight::NORMAL,
                    )
                    .text_color(t.text_tertiary)
                }))
        }))
        .children(account.filter(|_| app.is_none()).map(|account| {
            div()
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(t!("Signed in as {account}", account = account))
        }))
        .when(!host, |column| {
            column.child(div().flex().flex_col().gap(SPACE_2).children(choices))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2H)
                .children(
                    waits_for.map(|left| ui::mono(t!("waits {left}", left = left), TEXT_2XS, cx)),
                )
                .child(
                    Button::new("pairing-decline", decline, Variant::Outline)
                        .on_click(cx.listener(|bench, _, _, cx| bench.answer_pairing(false, cx))),
                )
                .child(
                    Button::new("pairing-allow", t!("Allow"), Variant::Primary)
                        .on_click(cx.listener(|bench, _, _, cx| bench.answer_pairing(true, cx))),
                ),
        )
        .child(
            div()
                .flex()
                .gap(SPACE_4)
                .child(hint("esc", decline))
                .when(!host, |hints| hints.child(hint("↑↓", t!("Choose access"))))
                .child(hint("↵", t!("Allow"))),
        );
    Some(
        div()
            .id("pairing")
            .key_context(CONTEXT)
            .track_focus(&bench.pairing.focus)
            .on_action(cx.listener(|bench, _: &Allow, _, cx| bench.answer_pairing(true, cx)))
            .on_action(cx.listener(|bench, _: &Decline, _, cx| bench.answer_pairing(false, cx)))
            .on_action(cx.listener(move |bench, _: &OtherAccess, _, cx| {
                if host {
                    return;
                }
                bench.pairing.access = match bench.pairing.access {
                    DeviceAccess::Full => DeviceAccess::Watch,
                    DeviceAccess::Watch => DeviceAccess::Full,
                };
                bench.parts.redraw(&bench.parts.over, cx);
            }))
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(crate::see_through::overlay(t.surface, &t))
            .child(column)
            .child(
                div()
                    .absolute()
                    .bottom(px(24.))
                    .text_size(crate::theme::ui_text(TEXT_2XS_H))
                    .text_color(t.text_tertiary)
                    .child(match asker {
                        Some(Asker::App) => t!("Only allow a sign-in you just started. Remove an app any time in Settings → Developer."),
                        _ => t!("Only allow phones you own. Remove one any time on the Devices page."),
                    }),
            )
            .into_any_element(),
    )
}

impl Workbench {
    pub fn sign_out(&self) {
        Target::here(&self.asks).call_typed::<call::AccountSignOut>(NoParams {});
    }

    pub fn prompt_join_org(&mut self, cx: &mut Context<Self>) {
        self.prompt(
            t!("Join org"),
            "",
            move |bench, entered, _, cx| {
                let (token, server) = match extract_invite_link(&entered) {
                    Ok(Some(found)) => found,
                    Ok(None) => {
                        bench.notify(
                            crate::toast::error(t!(
                                "Paste a full org invite link, including what follows the #."
                            )),
                            cx,
                        );
                        return;
                    }
                    Err(error) => {
                        bench.notify(crate::toast::error(error), cx);
                        return;
                    }
                };
                bench.join_org_by_token(token, server, cx);
            },
            cx,
        );
        cx.notify();
    }

    pub fn join_org_by_token(
        &mut self,
        token: String,
        server: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(origin) = server {
            if let Some(existing) = self.servers.by_origin(&origin).cloned() {
                if crate::servers::signed_in(&existing) {
                    self.send_join_org(token, Some(existing.server_url), cx);
                } else {
                    self.sign_in_to_server_for_join(&existing.server_id, token, cx);
                }
            } else {
                self.offer_server_for_join(origin, token, cx);
            }
            return;
        }
        if self
            .this_view()
            .and_then(|view| view.account.as_deref())
            .is_none()
        {
            self.notify(
                crate::toast::error(t!("Sign in to Sikemux first to join an org.")),
                cx,
            );
            return;
        }
        self.send_join_org(token, None, cx);
    }

    pub(crate) fn send_join_org(
        &mut self,
        token: String,
        server: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let asked = Target::here(&self.asks)
            .request_typed::<call::AccountJoinOrg>(JoinOrgParams { token, server });
        cx.spawn(async move |this, cx| {
            let result = asked.await;
            let _ = this.update(cx, |bench, cx| match result {
                Ok(joined) => {
                    bench.notify(
                        crate::toast::success(t!("Joined {org}", org = joined.name)),
                        cx,
                    );
                    bench.redraw(
                        crate::workbench::PartSet::SIDE | crate::workbench::PartSet::STAGE,
                        cx,
                    );
                }
                Err(error) => {
                    bench.notify(crate::toast::error(error), cx);
                }
            });
        })
        .detach();
    }

    pub fn start_add_account(&mut self, cx: &mut Context<Self>) {
        if self.adding_account.as_ref().is_some_and(|state| state.busy) {
            return;
        }
        let baseline_orgs = (crate::servers::orgs(self).into_iter())
            .map(|org| org.id)
            .collect();
        let generation = ADD_ACCOUNT_GEN.fetch_add(1, Ordering::Relaxed);
        self.adding_account = Some(AddAccount {
            busy: true,
            link: None,
            copied: false,
            baseline_orgs,
            generation,
            copy_generation: 0,
        });
        self.redraw(
            crate::workbench::PartSet::SIDE | crate::workbench::PartSet::STAGE,
            cx,
        );
        let asked = Target::here(&self.asks).request_typed::<call::AccountBringSeat>(NoParams {});
        cx.spawn(async move |this, cx| {
            let result = asked.await;
            let _ = this.update(cx, |bench, cx| {
                let Some(state) = bench.adding_account.as_mut() else {
                    return;
                };
                if state.generation != generation {
                    return;
                }
                match result {
                    Ok(link) => {
                        let url = link.url.clone();
                        state.busy = false;
                        state.link = Some(link);
                        cx.open_url(&url);
                        bench.redraw(
                            crate::workbench::PartSet::SIDE | crate::workbench::PartSet::STAGE,
                            cx,
                        );
                        bench.expire_add_account(generation, cx);
                    }
                    Err(error) => {
                        bench.adding_account = None;
                        bench.notify(crate::toast::error(error), cx);
                        bench.redraw(
                            crate::workbench::PartSet::SIDE | crate::workbench::PartSet::STAGE,
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    pub fn copy_add_account_link(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.adding_account.as_mut() else {
            return;
        };
        let Some(url) = state.link.as_ref().map(|link| link.url.clone()) else {
            return;
        };
        state.copied = true;
        state.copy_generation = state.copy_generation.wrapping_add(1);
        let (generation, copy_generation) = (state.generation, state.copy_generation);
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.notify(crate::toast::success(t!("Link copied")), cx);
        self.redraw(
            crate::workbench::PartSet::SIDE | crate::workbench::PartSet::STAGE,
            cx,
        );
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FLASH).await;
            let _ = this.update(cx, |bench, cx| {
                let Some(state) = bench.adding_account.as_mut() else {
                    return;
                };
                if state.generation == generation && state.copy_generation == copy_generation {
                    state.copied = false;
                    bench.redraw(
                        crate::workbench::PartSet::SIDE | crate::workbench::PartSet::STAGE,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub fn cancel_add_account(&mut self, cx: &mut Context<Self>) {
        if self.adding_account.take().is_some() {
            self.redraw(
                crate::workbench::PartSet::SIDE | crate::workbench::PartSet::STAGE,
                cx,
            );
        }
    }

    pub(crate) fn settle_add_account(&mut self, cx: &mut Context<Self>) {
        let Some((baseline, fold_id)) = self.adding_account.as_ref().map(|state| {
            (
                state.baseline_orgs.clone(),
                state.link.as_ref().map(|link| link.id.clone()),
            )
        }) else {
            return;
        };
        let account = self.this_view().and_then(|view| view.account.as_deref());
        let Some(account) = account else {
            self.cancel_add_account(cx);
            return;
        };
        let Some(note) = settle_add_account_note(&baseline, fold_id.as_deref(), account) else {
            return;
        };
        self.adding_account = None;
        self.notify(crate::toast::success(note), cx);
        self.redraw(
            crate::workbench::PartSet::SIDE | crate::workbench::PartSet::STAGE,
            cx,
        );
    }

    fn expire_add_account(&self, generation: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ADD_ACCOUNT_TTL).await;
            let _ = this.update(cx, |bench, cx| {
                if bench
                    .adding_account
                    .as_ref()
                    .is_some_and(|state| state.generation == generation)
                {
                    bench.adding_account = None;
                    bench.redraw(
                        crate::workbench::PartSet::SIDE | crate::workbench::PartSet::STAGE,
                        cx,
                    );
                }
            });
        })
        .detach();
    }
}

fn extract_invite_link(input: &str) -> Result<Option<(String, Option<String>)>, String> {
    let trimmed = input.trim();
    if sikemux_accounts::discovery::valid_invite_token(trimmed) {
        return Ok(Some((trimmed.to_owned(), None)));
    }
    match sikemux_accounts::discovery::parse_join_deep_link(trimmed) {
        Ok(Some(join)) => {
            let server = join
                .server
                .or_else(|| Some(sikemux_accounts::CLOUD_API_ORIGIN.to_owned()));
            return Ok(Some((join.token, server)));
        }
        Err(error) => return Err(error.to_string()),
        Ok(None) => {}
    }
    let token = trimmed
        .rsplit_once('#')
        .map(|(_, fragment)| fragment)
        .filter(|candidate| sikemux_accounts::discovery::valid_invite_token(candidate))
        .map(str::to_owned)
        .or_else(|| {
            let url = url::Url::parse(trimmed).ok()?;
            url.query_pairs()
                .find(|(key, _)| key == "token")
                .map(|(_, value)| value.into_owned())
                .filter(|candidate| sikemux_accounts::discovery::valid_invite_token(candidate))
        });
    let Some(token) = token else {
        return Ok(None);
    };
    let server = if let Ok(url) = url::Url::parse(trimmed) {
        if !url.username().is_empty() || url.password().is_some() {
            return Err("Org invite link must not contain credentials.".to_owned());
        }
        let host = url
            .host_str()
            .ok_or_else(|| "Org invite link has an invalid server URL: missing host".to_owned())?
            .to_ascii_lowercase();
        let origin_raw = match url.port() {
            Some(port) => format!("{}://{host}:{port}", url.scheme()),
            None => format!("{}://{host}", url.scheme()),
        };
        let canonical = sikemux_accounts::canonical_origin(&origin_raw)
            .map_err(|error| format!("Org invite link has an invalid server URL: {error}"))?;
        let is_cloud = canonical == sikemux_accounts::CLOUD_API_ORIGIN
            || canonical == "https://app.sikemux.com";
        if is_cloud {
            Some(sikemux_accounts::CLOUD_API_ORIGIN.to_owned())
        } else {
            Some(canonical)
        }
    } else {
        None
    };
    Ok(Some((token, server)))
}

static ADD_ACCOUNT_GEN: AtomicU64 = AtomicU64::new(1);
const ADD_ACCOUNT_TTL: Duration = Duration::from_secs(10 * 60);
const COPIED_FLASH: Duration = Duration::from_millis(1600);

pub struct AddAccount {
    pub busy: bool,
    pub link: Option<SeatFoldLink>,
    pub copied: bool,
    baseline_orgs: HashSet<String>,
    generation: u64,
    copy_generation: u64,
}

impl Workbench {
    /// Draws again what asks about programs outside Sikemux, once the core says who waits.
    pub(crate) fn outside_read(&mut self, cx: &mut Context<Self>) {
        waiting_moved(self, cx);
        self.parts.redraw(&self.parts.over, cx);
    }
}

fn settle_add_account_note(
    baseline: &HashSet<String>,
    fold_id: Option<&str>,
    account: &sikemux_view::device::AccountInfo,
) -> Option<String> {
    let added: Vec<String> = sikemux_accounts::shown_orgs(Some(account))
        .filter(|org| !baseline.contains(&org.id))
        .map(|org| org.name.clone())
        .collect();
    let folded = fold_id
        .filter(|id| !id.is_empty())
        .is_some_and(|id| account.last_fold_id.as_deref() == Some(id));
    if added.is_empty() && !folded {
        return None;
    }
    Some(match added.as_slice() {
        [name] => t!("{name} added to your account", name = name),
        [_, ..] => t!("{count} orgs added to your account", count = added.len()),
        [] => t!("Seat linked to your account").to_owned(),
    })
}

#[cfg(test)]
mod add_account_tests {
    use super::settle_add_account_note;
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use std::collections::HashSet;

    fn account(orgs: Vec<AccountOrg>, last_fold_id: Option<&str>) -> AccountInfo {
        AccountInfo {
            name: Some("Kishore".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            orgs,
            last_fold_id: last_fold_id.map(str::to_owned),
            pending_approval: false,
            pending_approval_reason: None,
        }
    }

    fn org(id: &str, name: &str) -> AccountOrg {
        AccountOrg {
            id: id.into(),
            name: name.into(),
            role: OrgRole::Owner,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }
    }

    #[test]
    fn settles_when_fold_completes_for_existing_org() {
        let baseline = HashSet::from([String::from("org-northstar")]);
        let before = account(
            vec![org("org-northstar", "Northstar")],
            Some("fold-previous"),
        );
        assert_eq!(
            settle_add_account_note(&baseline, Some("fold-current"), &before),
            None
        );

        let after = account(
            vec![org("org-northstar", "Northstar")],
            Some("fold-current"),
        );
        assert_eq!(
            settle_add_account_note(&baseline, Some("fold-current"), &after),
            Some("Seat linked to your account".into())
        );
    }

    #[test]
    fn names_new_org_when_fold_adds_one() {
        let baseline = HashSet::from([String::from("org-northstar")]);
        let after = account(
            vec![org("org-northstar", "Northstar"), org("org-acme", "Acme")],
            Some("fold-current"),
        );
        assert_eq!(
            settle_add_account_note(&baseline, Some("fold-current"), &after),
            Some("Acme added to your account".into())
        );
    }

    #[test]
    fn extracts_self_hosted_and_cloud_invite_links() {
        let token = "a".repeat(43);

        assert_eq!(
            super::extract_invite_link(&token).unwrap(),
            Some((token.clone(), None))
        );
        assert_eq!(
            super::extract_invite_link(&format!("sikemux://join#{token}")).unwrap(),
            Some((
                token.clone(),
                Some(sikemux_accounts::CLOUD_API_ORIGIN.into())
            ))
        );
        assert_eq!(
            super::extract_invite_link(&format!("https://app.sikemux.com/join#{token}")).unwrap(),
            Some((
                token.clone(),
                Some(sikemux_accounts::CLOUD_API_ORIGIN.into())
            ))
        );
        assert_eq!(
            super::extract_invite_link(&format!("https://app.sikemux.swishx.com/join#{token}"))
                .unwrap(),
            Some((token.clone(), Some("https://app.sikemux.swishx.com".into())))
        );
        assert_eq!(
            super::extract_invite_link(&format!("http://localhost:5173/join#{token}")).unwrap(),
            Some((token.clone(), Some("http://localhost:5173".into())))
        );
        assert_eq!(
            super::extract_invite_link(&format!(
                "sikemux://join?server=https%3A%2F%2Fapp.sikemux.swishx.com#{token}"
            ))
            .unwrap(),
            Some((token.clone(), Some("https://app.sikemux.swishx.com".into())))
        );
        assert!(super::extract_invite_link(&format!(
            "sikemux://join?server=http%3A%2F%2Fevil.example#{token}"
        ))
        .is_err());
        assert!(
            super::extract_invite_link(&format!("http://app.sikemux.swishx.com/join#{token}"))
                .is_err(),
            "remote http:// web invite link must error rather than fall back to primary()"
        );
        assert!(super::extract_invite_link(&format!(
            "https://user:pass@app.sikemux.swishx.com/join#{token}"
        ))
        .is_err());
        assert!(super::extract_invite_link(&format!(
            "https://user@app.sikemux.swishx.com/join#{token}"
        ))
        .is_err());
        assert!(super::extract_invite_link(&format!(
            "https://:pass@app.sikemux.swishx.com/join#{token}"
        ))
        .is_err());
        assert!(
            super::extract_invite_link(&format!("javascript:alert(1)#{token}")).is_err(),
            "non-http(s) URL with invite fragment must error"
        );
    }
}
