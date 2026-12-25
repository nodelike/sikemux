//! Plan limits: a ring in the rail's footer that fills with the tightest limit in use, and the
//! popover it opens, which lists every account and turns to the one pressed.

use crate::ui::Clicks;
use std::cell::Cell;
use std::f32::consts::TAU;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{Button as BaseButton, Popover};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, Anchor, Animation, AnimationExt, AnyElement, App, Context, Div, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, RenderOnce, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Task, Transformation, WeakEntity, Window,
};
use sikemux_calls::agent_accounts::AccountUsage;
use sikemux_calls::agent_accounts::KeptReset;
use sikemux_calls::agent_accounts::Unpicking;
use sikemux_calls::agent_accounts::UsedReset;
use sikemux_calls::agent_accounts::UsingReset;
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_view::agent_accounts::{
    Profile, ResetKind, ResetOutcome, Usage, UsageWindow, ACCOUNT_NEEDS_VERIFICATION,
    LICENSE_REQUIRED, SUBSCRIPTION_EXPIRED, SUBSCRIPTION_PAST_DUE,
};
use sikemux_view::workspace::LauncherInfo;

use crate::core::Target;
use crate::icons::Icon;
use crate::rail::Rail;
use crate::theme::{
    radius_2, radius_4, Tokens, SPACE_2, TEXT_2XS, TEXT_2XS_H, TEXT_3XS, TEXT_3XS_H, TEXT_SM,
    TEXT_XS_H,
};
use crate::ui::IconButton;
use crate::workbench::Workbench;
use crate::{motion, theme, toast, ui};

const UNDO_FOR: Duration = Duration::from_secs(6);
/// How many seconds a reset waits, with Undo beside it, before it is sent.
const HOLD: u32 = 5;
const DONE_FOR: Duration = Duration::from_millis(2800);
/// A read that never answers, as when the core restarts, stops spinning after this.
const READING_AT_MOST: Duration = Duration::from_secs(60);
/// How old a reading may be when limits come into view, as claude.ai reads its own on every look.
const FRESH_FOR: Duration = Duration::from_secs(20);

const WIDTH: f32 = 368.;
const HEAD: f32 = 38.;
const FOOT: f32 = 34.;
const COLUMN: f32 = 48.;
/// The sheet's columns for the time left and the hour.
const LEFT: f32 = 50.;
const AT: f32 = 86.;
/// How far a page slides as the popover turns to it.
const TURN: f32 = 14.;
const MARK: f32 = 16.;
/// What the popover leaves of the window above and below its lists.
const AROUND: f32 = 170.;

/// What the Plan limits popover holds. A reset waiting to be sent lives here rather than in the
/// popover, so closing it neither sends the reset early nor loses it.
#[derive(Default)]
pub struct Reveal {
    shown: bool,
    /// The account the popover has turned to, by its key.
    opened: Option<String>,
    /// How far to the side the page now drawn slides in from, once one has been turned.
    turned: Option<f32>,
    /// Whether the accounts with no limits to draw are listed.
    more: bool,
    undo: Option<Undo>,
    reading: Option<Task<()>>,
    pending: Option<Pending>,
    /// The reset being spent, by account and kind.
    resetting: Option<Resetting>,
    done: Option<Done>,
    /// Whether the rail's last draw held the ring, which only drawing it can say.
    ring_drawn: Cell<bool>,
}

/// A pick, offered back for a few seconds with the chats it moved.
struct Undo {
    to: String,
    undoing: Unpicking,
    _expires: Task<()>,
}

/// A reset pressed and not yet sent. Dropping it takes the press back.
struct Pending {
    reset: Resetting,
    spend: Spend,
    left: u32,
    _countdown: Task<()>,
}

/// Which reset is on its way, and how its row says so.
#[derive(Clone)]
struct Resetting {
    key: String,
    account: String,
    doing: String,
    done: String,
}

struct Done {
    reset: Resetting,
    _expires: Task<()>,
}

/// One account as Plan limits shows it.
struct Shown<'a> {
    /// The account, or none for an agent the person never added an account to.
    profile: Option<&'a Profile>,
    name: String,
    email: Option<&'a str>,
    usage: Option<&'a AccountUsage>,
    signed_out: bool,
    /// Its agent has not yet said whether it is signed in.
    checking: bool,
}

/// A model's limits, or any other the plan has beside its session and week.
struct Scope<'a> {
    name: String,
    session: Option<&'a UsageWindow>,
    week: Option<&'a UsageWindow>,
}

impl<'a> Shown<'a> {
    fn id(&self) -> Option<&str> {
        self.profile.map(|profile| profile.id.as_str())
    }

    fn key(&self, provider: &str) -> String {
        self.id().unwrap_or(provider).to_owned()
    }

    fn usage(&self) -> Option<&'a Usage> {
        self.usage?.usage.as_ref()
    }

    /// The plan's own week, never one model's.
    fn week(&self) -> Option<&'a UsageWindow> {
        self.usage()?.week().filter(|window| window.scope.is_none())
    }

    fn session(&self) -> Option<&'a UsageWindow> {
        self.usage()?.session()
    }

    /// Every limit beside the plan's own session and week, a model's two on one line.
    fn scopes(&self) -> Vec<Scope<'a>> {
        let mut found: Vec<Scope<'a>> = Vec::new();
        let plan = [self.session(), self.week()];
        for window in self.usage().map_or(&[][..], |usage| &usage.windows) {
            if plan.iter().flatten().any(|own| std::ptr::eq(*own, window)) {
                continue;
            }
            let name = window.scope.as_deref().unwrap_or(&window.label);
            let (session, week) = match window.window_minutes {
                Some(300) => (Some(window), None),
                _ => (None, Some(window)),
            };
            match found.iter_mut().find(|scope| scope.name == name) {
                Some(scope) => {
                    scope.session = session.or(scope.session);
                    scope.week = week.or(scope.week);
                }
                None => found.push(Scope {
                    name: name.to_owned(),
                    session,
                    week,
                }),
            }
        }
        found
    }

    /// Whether its sign-in carries the person's own name, which tells two alike sign-ins apart.
    fn is_named(&self, agent: &Agent) -> bool {
        !self.name.contains('@') && self.name != agent.name
    }

    fn tier(&self) -> Option<&str> {
        self.usage()?.tier.as_deref()
    }

    fn is_subscription_inactive(&self) -> bool {
        self.usage().is_some_and(Usage::is_subscription_inactive)
    }

    /// Whether it has limits to draw, and so a row of its own.
    fn has_limits(&self) -> bool {
        !self.signed_out && self.usage().is_some_and(|usage| !usage.windows.is_empty())
    }

    fn resets(&self) -> &'a [ResetKind] {
        (self.usage().filter(|_| !self.signed_out))
            .and_then(|usage| usage.resets.as_ref())
            .map_or(&[], |resets| resets.kinds.as_slice())
    }

    /// Whether chats under the limit `kind` refills wait for a refill while it is kept.
    fn kept(&self, kind: &ResetKind) -> Option<&KeptReset> {
        let kept = self.usage?.kept.iter();
        kept.into_iter()
            .find(|kept| Some(&kept.window) == kind.window.as_ref())
    }

    /// The window a reset of `kind` refills.
    fn refilled(&self, kind: &ResetKind) -> Option<&'a UsageWindow> {
        let label = kind.window.as_deref()?;
        (self.usage()?.windows.iter()).find(|window| window.label == label)
    }

    fn reading(&self, window: &'a UsageWindow, now: u64) -> Reading {
        let past = window.is_past_reset(now);
        match self.usage {
            Some(usage) if past && usage.is_stale(now) => {
                Reading::Old(usage.read_at.map(ui::time::ago).unwrap_or_default())
            }
            _ if past => Reading::Refilling,
            _ => Reading::Used(window.used_at(now), reset_at(window).map(refills_in)),
        }
    }

    /// Why there is nothing to draw for a signed-in account.
    fn nothing(&self) -> String {
        if self.checking {
            return t!("Checking sign-in…").into();
        }
        let Some(usage) = self.usage else {
            return t!("Not read yet").into();
        };
        let reason = (usage.usage.as_ref()).and_then(|usage| usage.unavailable_reason.as_deref());
        match (&usage.problem, reason, &usage.usage) {
            (_, Some(SUBSCRIPTION_PAST_DUE), _) => t!("Past due").into(),
            (_, Some(SUBSCRIPTION_EXPIRED), _) => t!("Subscription ended").into(),
            (_, Some(ACCOUNT_NEEDS_VERIFICATION), _) => t!("Unverified").into(),
            (_, Some(LICENSE_REQUIRED), _) => t!("No license").into(),
            (Some(_), _, _) => t!("Could not read").into(),
            (None, _, Some(_)) => t!("No plan limits").into(),
            (None, _, None) => t!("Not read yet").into(),
        }
    }

    /// Why there are no limits to draw, in words too long for the row.
    fn no_limits_reason(&self) -> Option<String> {
        let usage = self.usage?;
        let reason = (usage.usage.as_ref()).and_then(|usage| usage.unavailable_reason.as_deref());
        match reason {
            Some(ACCOUNT_NEEDS_VERIFICATION) => Some(t!("Account needs verification").into()),
            Some(LICENSE_REQUIRED) => Some(t!("No valid license").into()),
            _ => (usage.problem.clone()).or_else(|| reason.map(str::to_owned)),
        }
    }
}

/// What one limit says now.
enum Reading {
    /// Percent used, and how long until it refills.
    Used(f64, Option<String>),
    /// Its clock ran out and the core is reading it again.
    Refilling,
    /// Its clock ran out and nothing has been read since, so its number means nothing.
    Old(String),
}

/// An agent that reports plan limits, with its accounts in the order they were added.
struct Agent<'a> {
    provider: &'a str,
    name: &'a str,
    accounts: Vec<Shown<'a>>,
    in_use: usize,
}

impl<'a> Agent<'a> {
    fn read(bench: &'a Workbench, launcher: &'a LauncherInfo) -> Self {
        let provider = launcher.provider.as_str();
        let name = bench.agent_name(provider);
        let profiles = bench.accounts.of(provider);
        let accounts: Vec<Shown<'a>> = if profiles.is_empty() {
            let usage = bench.usage_of(&launcher.id);
            vec![Shown {
                profile: None,
                name: name.to_owned(),
                email: usage.and_then(|usage| usage.email.as_deref()),
                usage,
                signed_out: launcher.status.as_deref() == Some("signedOut"),
                checking: launcher.status.is_none(),
            }]
        } else {
            (profiles.into_iter())
                .map(|profile| {
                    let asked = crate::accounts::status(bench, profile);
                    let status = asked.and_then(|status| status.as_ref().ok());
                    Shown {
                        profile: Some(profile),
                        name: profile.shown_name(status),
                        email: status.and_then(|status| status.email.as_deref()),
                        usage: crate::accounts::usage(bench, profile),
                        signed_out: status.is_some_and(|status| !status.signed_in),
                        checking: asked.is_none(),
                    }
                })
                .collect()
        };
        let current = bench.accounts.current(provider).map(|profile| &profile.id);
        let next = accounts
            .iter()
            .position(|shown| shown.usage.is_some_and(|usage| usage.next));
        let in_use = next
            .or_else(|| {
                (accounts.iter())
                    .position(|shown| shown.profile.map(|profile| &profile.id) == current)
            })
            .unwrap_or(0);
        Self {
            provider,
            name,
            accounts,
            in_use,
        }
    }

    fn starts_on(&self, shown: &Shown) -> bool {
        (self.accounts.get(self.in_use)).is_some_and(|used| std::ptr::eq(used, shown))
    }
}

/// Whether the agent has limits to show. One without accounts shows them only once the core
/// has read some, as only some of its sign-ins have any.
fn reports_limits(bench: &Workbench, provider: &str) -> bool {
    let Some(agent) = bench.reads.catalog.kind(provider) else {
        return false;
    };
    let read = || (bench.reads.usage.iter()).any(|account| account.provider == provider);
    agent.usage && bench.has_agent(provider) && (agent.accounts || read())
}

/// Every agent that reports limits, in the rail's own order.
fn agents(bench: &Workbench) -> Vec<Agent<'_>> {
    let mut found: Vec<&LauncherInfo> = Vec::new();
    for launcher in bench.launchers() {
        if reports_limits(bench, &launcher.provider)
            && found.iter().all(|seen| seen.provider != launcher.provider)
        {
            found.push(
                bench
                    .launcher_of_kind(&launcher.provider)
                    .unwrap_or(launcher),
            );
        }
    }
    (found.into_iter())
        .map(|launcher| Agent::read(bench, launcher))
        .collect()
}

/// How full the fullest session or week is among the accounts new chats start on.
fn tightest(agents: &[Agent], now: u64) -> Option<f64> {
    (agents.iter())
        .filter_map(|agent| agent.accounts.get(agent.in_use))
        .filter(|shown| shown.has_limits())
        .flat_map(|shown| {
            [shown.session(), shown.week()]
                .into_iter()
                .flatten()
                .filter_map(|window| match shown.reading(window, now) {
                    Reading::Used(used, _) => Some(used),
                    Reading::Refilling => Some(0.),
                    Reading::Old(_) => None,
                })
        })
        .reduce(f64::max)
}

type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

/// What every piece of the popover draws from.
struct View<'a> {
    this: WeakEntity<Workbench>,
    now: u64,
    reveal: &'a Reveal,
    /// Whether smart accounts places new chats, so a pick pins them rather than moving any.
    smart: bool,
    dismiss: Dismiss,
}

impl View<'_> {
    fn on<E>(
        &self,
        act: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let this = self.this.clone();
        move |_, window, cx| {
            cx.stop_propagation();
            let _ = this.update(cx, |bench, cx| act(bench, window, cx));
        }
    }

    /// The same, for something that opens elsewhere and so closes the popover first.
    fn leaving<E>(
        &self,
        act: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let dismiss = self.dismiss.clone();
        let act = self.on(act);
        move |event, window, cx| {
            dismiss(window, cx);
            act(event, window, cx);
        }
    }

    /// Changes what the popover holds, and draws it.
    fn set<E>(&self, change: impl Fn(&mut Reveal) + 'static) -> impl Fn(&E, &mut Window, &mut App) {
        self.on(move |bench, _, cx| {
            change(&mut bench.accounts.limits);
            redraw(bench, cx);
        })
    }
}

/// The ring at the end of the rail's footer, once some agent reports limits.
pub(crate) fn ring(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<impl IntoElement> {
    let agents = agents(bench);
    if agents.is_empty() {
        return None;
    }
    bench.accounts.limits.ring_drawn.set(true);
    let used = tightest(&agents, ui::time::now_ms());
    let this = cx.weak_entity();
    let told = this.clone();
    Some(
        Popover::new("plan-limits")
            .anchor(Anchor::BottomRight)
            .offset(SPACE_2)
            .trigger_with(move |open, _, _| Ring { used, open }.into_any_element())
            .on_open_change(move |open: &bool, _, cx| {
                let open = *open;
                let _ = told.update(cx, |bench, cx| opened_or_closed(bench, open, cx));
            })
            .content(move |_, window, cx| {
                let dismiss = ui::list_picker::dismiss(cx.entity());
                let Some(bench) = this.upgrade() else {
                    return div().into_any_element();
                };
                popover(bench.read(cx), this.clone(), dismiss, window, cx)
            }),
    )
}

fn opened_or_closed(bench: &mut Workbench, open: bool, cx: &mut Context<Workbench>) {
    let reveal = &mut bench.accounts.limits;
    reveal.shown = open;
    if open {
        // A reset still counting down is what the person comes back for.
        reveal.opened = (reveal.pending.as_ref()).map(|pending| pending.reset.account.clone());
        reveal.turned = None;
        reveal.more = false;
        crate::accounts::read(bench, cx);
        if reading_is_old(bench, ui::time::now_ms()) {
            start_reading(bench, cx);
        }
    }
    redraw(bench, cx);
}

/// How full the tightest limit is, as a glyph that fills clockwise from the top.
#[derive(IntoElement)]
struct Ring {
    used: Option<f64>,
    open: bool,
}

impl RenderOnce for Ring {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = gpui_kit::ElementId::from("plan-limits-ring");
        let t = Tokens::get(cx).clone();
        let (over, keep_over) = motion::hovered(&id, window, cx);
        let ink = match self.used {
            Some(used) if used >= 70. => signal(used, &t),
            _ if over || self.open => t.text_primary,
            _ => t.icon_quiet,
        };
        let wash = match (over, self.open) {
            (true, _) => t.surface_hover,
            (_, true) => t.surface_chosen,
            _ => t.surface_hover.opacity(0.),
        };
        let wash = motion::fade(&id, "wash", wash, motion::CONTROL_TINT, window, cx);
        let ink = motion::fade(&id, "ink", ink, motion::CONTROL_TINT, window, cx);
        // Even an unused plan shows where the ring starts filling.
        let filled = self.used.map(|used| (used.max(3.4), ink));
        BaseButton::new(id)
            .accessibility_label(t!("Plan limits"))
            .when(!self.open, |button| {
                button.tooltip(ui::tooltip(t!("Plan limits")))
            })
            .w(px(32.))
            .h(px(26.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius_2())
            .bg(wash)
            .cursor_pointer()
            .on_hover(keep_over)
            .child(ui::ring(filled, 12.5, 1.25, ink.opacity(0.32)))
    }
}

fn popover(
    bench: &Workbench,
    this: WeakEntity<Workbench>,
    dismiss: Dismiss,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let agents = agents(bench);
    let view = View {
        this,
        now: ui::time::now_ms(),
        reveal: &bench.accounts.limits,
        smart: bench.accounts.smart(),
        dismiss,
    };
    let room = (window.viewport_size().height - px(AROUND)).max(px(160.));
    let opened = view.reveal.opened.as_deref().and_then(|key| {
        (agents.iter())
            .flat_map(|agent| agent.accounts.iter().map(move |shown| (agent, shown)))
            .find(|(agent, shown)| shown.has_limits() && shown.key(agent.provider) == key)
    });
    let page = match opened {
        Some((agent, shown)) => sheet(&view, &agents, agent, shown, room, cx),
        None => list(&view, &agents, room, cx),
    };
    let page = match view.reveal.turned.filter(|_| !cx.reduce_motion()) {
        Some(from) => page
            .with_animation(
                SharedString::from(format!("plan-limits-turned-{from}")),
                motion::entrance(motion::PAGE_TURN),
                move |page, shown| page.opacity(shown).relative().left(px(from * (1. - shown))),
            )
            .into_any_element(),
        None => page.into_any_element(),
    };
    div()
        .w(px(scaled(WIDTH, cx)))
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(t.surface_overlay)
        .backdrop_blur(px(20.))
        .border(theme::border())
        .border_color(t.border)
        .rounded(radius_4())
        .shadow(t.shadow_float())
        .font_features(theme::tabular())
        .whitespace_nowrap()
        .occlude()
        .child(page)
        .with_animation(
            "plan-limits-in",
            motion::entrance(motion::POP_UP),
            |popover, shown| popover.opacity(shown).relative().top(px(4. * (1. - shown))),
        )
        .into_any_element()
}

/// The columns every row shares: a mark, a name, the session and the week.
fn columns(
    mark: AnyElement,
    name: impl IntoElement,
    session: AnyElement,
    week: AnyElement,
    cx: &App,
) -> Div {
    let column = |cell| {
        div()
            .flex_none()
            .w(px(scaled(COLUMN, cx)))
            .flex()
            .flex_col()
            .items_end()
            .child(cell)
    };
    div()
        .flex()
        .items_start()
        .gap(SPACE_2)
        .child(div().flex_none().w(px(MARK)).child(mark))
        .child(div().flex_1().min_w_0().child(name))
        .child(column(session))
        .child(column(week))
}

/// A column's name, in spaced capitals.
fn caps(text: &'static str, cx: &App) -> Div {
    ui::text(text, TEXT_3XS, FontWeight::MEDIUM)
        .letter_spacing(0.08)
        .text_color(Tokens::get(cx).text_tertiary)
}

fn header(cx: &App) -> Div {
    let t = Tokens::get(cx);
    let column = |text| {
        div()
            .flex_none()
            .w(px(scaled(COLUMN, cx)))
            .flex()
            .justify_end()
            .child(caps(text, cx))
    };
    div()
        .flex_none()
        .h(px(HEAD))
        .px(px(14.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            ui::text(t!("Plan limits"), TEXT_XS_H, FontWeight::SEMIBOLD)
                .flex_1()
                .min_w_0()
                .text_color(t.text_primary),
        )
        .child(column(t!("SESSION")))
        .child(column(t!("WEEK")))
}

/// Every account, and the way into each.
fn list(view: &View, agents: &[Agent], room: gpui_kit::Pixels, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let (rows, rest): (Vec<_>, Vec<_>) = (agents.iter())
        .flat_map(|agent| agent.accounts.iter().map(move |shown| (agent, shown)))
        .partition(|(_, shown)| shown.has_limits());
    let bare = rows.is_empty();
    // With no limits to draw, the accounts say why without a press.
    let more = view.reveal.more || bare;
    let list = div()
        .id("plan-limits-list")
        .max_h(room)
        .overflow_y_scroll()
        .px(px(6.))
        .pb(px(6.))
        .flex()
        .flex_col()
        .gap(px(1.))
        .children(
            rows.iter()
                .map(|(agent, shown)| account(view, agent, shown, cx)),
        )
        .when(more, |list| {
            list.when(!bare, |list| {
                list.child(
                    div()
                        .flex_none()
                        .mx(px(-6.))
                        .my(px(5.))
                        .h(theme::border())
                        .bg(t.border),
                )
            })
            .children(
                rest.iter()
                    .map(|(agent, shown)| other(view, agent, shown, cx)),
            )
            .child(add_row(view, cx))
        });
    div()
        .flex()
        .flex_col()
        .child(header(cx))
        .child(list)
        .child(footer(view, agents, rest.len(), bare, cx))
}

/// Whose account it is: the agent, then the sign-in with most of it hidden.
fn who(agent: &Agent, shown: &Shown, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let part = |text: String| ui::text(text, TEXT_XS_H, FontWeight::NORMAL).flex_none();
    let named = signed_in_as(agent, shown, TEXT_XS_H, cx);
    div()
        .min_w_0()
        .flex()
        .items_baseline()
        .overflow_hidden()
        .line_height(px(scaled(16., cx)))
        .text_color(t.text_secondary)
        .child(
            ui::text(agent.name.to_owned(), TEXT_XS_H, FontWeight::MEDIUM)
                .flex_none()
                .text_color(t.text_primary),
        )
        .when_some(named, |who, named| {
            who.child(part("·".into()).mx(px(4.)).text_color(t.icon_quiet))
                .child(named)
        })
}

/// The account's sign-in with most of it hidden, or the person's own name on it.
fn signed_in_as(agent: &Agent, shown: &Shown, size: f32, cx: &App) -> Option<Div> {
    let part = |text: String| ui::text(text, size, FontWeight::NORMAL);
    let line = div().min_w_0().flex().items_baseline().overflow_hidden();
    let mail = (shown.email).or_else(|| shown.name.contains('@').then_some(shown.name.as_str()));
    if let Some(mail) = mail {
        let (start, end) = masked(mail);
        return Some(
            line.child(part(start).flex_none())
                .child(
                    ui::text("•••", TEXT_3XS, FontWeight::NORMAL)
                        .flex_none()
                        .mx(px(1.))
                        .text_color(Tokens::get(cx).text_tertiary),
                )
                .child(part(end).min_w_0().truncate()),
        );
    }
    (shown.profile.is_some() && shown.name != agent.name)
        .then(|| line.child(part(shown.name.clone()).min_w_0().truncate()))
}

/// An email cut to what tells accounts apart: `vik` and `s@gmail.com`.
fn masked(mail: &str) -> (String, String) {
    let (local, domain) = mail.split_once('@').unwrap_or((mail, ""));
    let letters: Vec<char> = local.chars().collect();
    let start = letters.iter().take(3.min(letters.len() / 2)).collect();
    let last = letters.last().filter(|_| letters.len() > 4);
    let end = last.into_iter().collect::<String>();
    match domain {
        "" => (start, end),
        domain => (start, format!("{end}@{domain}")),
    }
}

/// The agent's mark, with a dot on it when new chats start on this account.
fn mark(
    agent: &Agent,
    shown: &Shown,
    size: f32,
    group: Option<SharedString>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let hovered = theme::over(t.surface_hover, t.surface_overlay);
    let mark = div()
        .id(SharedString::from(format!(
            "plan-limits-mark-{}",
            shown.key(agent.provider)
        )))
        .relative()
        .size(px(size))
        .child(ui::mark(agent.provider, size, cx));
    if !agent.starts_on(shown) || !shown.has_limits() {
        return mark.into_any_element();
    }
    mark.tooltip(ui::tooltip(t!("New chats start on this account")))
        .child(
            div()
                .absolute()
                .right(px(-5.))
                .bottom(px(-5.))
                .size(px(10.))
                .rounded_full()
                .bg(t.surface_overlay)
                .when_some(group, |ring, group| {
                    ring.group_hover(group, move |ring| ring.bg(hovered))
                })
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(6.)).rounded_full().bg(t.accent)),
        )
        .into_any_element()
}

/// A percent, after the red dot when the account has one.
fn marked(dot: Option<AnyElement>, percent: Div) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .children(dot)
        .child(percent)
}

/// A limit's two lines: how much is used, over how long until it refills.
fn cell(
    id: String,
    shown: &Shown,
    window: &UsageWindow,
    label: &str,
    dot: Option<AnyElement>,
    now: u64,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let percent = |text: String, ink: Hsla, weight| {
        ui::text(text, TEXT_SM, weight)
            .line_height(px(scaled(16., cx)))
            .text_color(ink)
    };
    let when = |text: String| {
        ui::text(text, TEXT_3XS_H, FontWeight::NORMAL)
            .h(px(scaled(14., cx)))
            .line_height(px(scaled(14., cx)))
            .text_color(t.text_tertiary)
            .into_any_element()
    };
    let (used, when, says) = match shown.reading(window, now) {
        Reading::Used(used, refills) => {
            let shown = used.round().min(100.);
            let ink = if used >= 70. {
                signal(used, t)
            } else {
                t.text_primary
            };
            let says = match &refills {
                Some(time) => t!(
                    "{limit}: {used}% used, refills in {time}",
                    limit = label,
                    used = shown,
                    time = time
                ),
                None => t!("{limit}: {used}% used", limit = label, used = shown),
            };
            (
                percent(format!("{shown}%"), ink, FontWeight::SEMIBOLD),
                when(refills.unwrap_or_default()),
                says,
            )
        }
        Reading::Refilling => (
            percent("0%".into(), t.text_primary, FontWeight::SEMIBOLD),
            div()
                .h(px(scaled(14., cx)))
                .flex()
                .items_center()
                .child(ui::working(10., t.text_tertiary))
                .into_any_element(),
            t!("Refilling…").to_owned(),
        ),
        Reading::Old(age) => (
            percent("–".into(), t.icon_quiet, FontWeight::NORMAL),
            when(age.clone()),
            t!("{limit}: last read {age}", limit = label, age = age),
        ),
    };
    div()
        .id(SharedString::from(id))
        .flex()
        .flex_col()
        .items_end()
        .tooltip(ui::tooltip(says))
        .child(marked(dot, used))
        .child(when)
        .into_any_element()
}

/// A column the plan has no limit for.
fn no_cell(id: String, says: &'static str, dot: Option<AnyElement>, cx: &App) -> AnyElement {
    div()
        .id(SharedString::from(id))
        .tooltip(ui::tooltip(says))
        .child(marked(
            dot,
            ui::text("–", TEXT_SM, FontWeight::NORMAL)
                .line_height(px(scaled(16., cx)))
                .text_color(Tokens::get(cx).icon_quiet),
        ))
        .into_any_element()
}

/// An account's row, which turns the popover to it.
fn account(view: &View, agent: &Agent, shown: &Shown, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let key = shown.key(agent.provider);
    let id = |part: &str| format!("plan-limits-{part}-{key}");
    let group = SharedString::from(id("row"));
    let mut scopes = shown.scopes();
    let (session, week) = (shown.session(), shown.week());
    // A plan with neither shows its first other limit in their place, by name.
    let stand_in =
        (session.is_none() && week.is_none() && !scopes.is_empty()).then(|| scopes.remove(0));
    let (session, week, session_name, week_name) = match &stand_in {
        Some(scope) => (
            scope.session,
            scope.week,
            scope.name.as_str(),
            scope.name.as_str(),
        ),
        None => (session, week, t!("Session"), t!("Week")),
    };
    let spent = (scopes.iter())
        .flat_map(|scope| [scope.session, scope.week])
        .flatten()
        .map(|window| window.used_at(view.now))
        .fold(0., f64::max);
    let dot = (spent >= 90.).then(|| {
        div()
            .id(SharedString::from(id("spent")))
            .tooltip(ui::tooltip(t!(
                "A model limit on this account is at {used}%",
                used = spent.round()
            )))
            .child(div().size(px(5.)).rounded_full().bg(t.danger))
            .into_any_element()
    });
    let draw = |part: &str, window: Option<&UsageWindow>, label: &str, none, dot| match window {
        Some(window) => cell(id(part), shown, window, label, dot, view.now, cx),
        None => no_cell(id(part), none, dot, cx),
    };
    let session = draw(
        "session",
        session,
        session_name,
        t!("This plan has no session limit"),
        None,
    );
    let week = draw(
        "week",
        week,
        week_name,
        t!("This plan has no week limit"),
        dot,
    );
    let name = div()
        .id(SharedString::from(id("who")))
        .min_w_0()
        .flex()
        .flex_col()
        .child(who(agent, shown, cx))
        .when_some(stand_in.as_ref(), |name, scope| {
            name.child(
                ui::text(scope.name.clone(), TEXT_3XS_H, FontWeight::NORMAL)
                    .truncate()
                    .line_height(px(scaled(14., cx)))
                    .text_color(t.text_tertiary),
            )
        })
        .when(shown.is_named(agent), |name| {
            name.tooltip(ui::tooltip(shown.name.clone()))
        });
    let open = view.set(move |reveal: &mut Reveal| {
        reveal.opened = Some(key.clone());
        reveal.turned = Some(TURN);
    });
    columns(
        mark(agent, shown, MARK, Some(group.clone()), cx),
        name,
        session,
        week,
        cx,
    )
    .id(group.clone())
    .role(Role::Button)
    .aria_label(said_as(agent, shown))
    .test_support()
    .group(group.clone())
    .flex_none()
    .p(SPACE_2)
    .rounded(radius_2())
    .hover(|row| row.bg(t.surface_hover))
    .clicks(open)
    .into_any_element()
}

/// One account's own page: every limit it has with the hour it refills, over its resets.
fn sheet(
    view: &View,
    agents: &[Agent],
    agent: &Agent,
    shown: &Shown,
    room: gpui_kit::Pixels,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx);
    let back = div()
        .id("plan-limits-back")
        .role(Role::Button)
        .aria_label(t!("All accounts"))
        .test_support()
        .h(px(26.))
        .pl(px(4.))
        .pr(px(9.))
        .flex()
        .items_center()
        .gap(px(1.))
        .rounded(radius_2())
        .text_color(t.text_secondary)
        .hover(|back| back.bg(t.surface_hover).text_color(t.text_primary))
        .clicks(view.set(|reveal| {
            reveal.opened = None;
            reveal.turned = Some(-TURN);
        }))
        .child(ui::icon(Icon::ChevronLeft, 12.))
        .child(ui::text(t!("All accounts"), TEXT_2XS_H, FontWeight::MEDIUM));
    let head = div()
        .flex_none()
        .h(px(HEAD))
        .pl(px(6.))
        .pr(SPACE_2)
        .flex()
        .items_center()
        .border_b(theme::border())
        .border_color(t.border)
        .child(back)
        .child(div().flex_1())
        .child(refresh_button(view, agents, cx));
    div().flex().flex_col().child(head).child(
        div()
            .id("plan-limits-sheet")
            .max_h(room)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(identity(view, agent, shown, cx))
            .child(limits(view, shown, cx))
            .children(resets(view, agent, shown, cx)),
    )
}

/// Whose page it is, on which plan, and whether new chats start there.
fn identity(view: &View, agent: &Agent, shown: &Shown, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let tier = shown.tier().map(|tier| {
        ui::text(tier.to_owned(), TEXT_3XS, FontWeight::MEDIUM)
            .min_w_0()
            .truncate()
            .h(px(16.))
            .line_height(px(16.))
            .px(px(5.))
            .rounded(px(4.))
            .border(theme::border())
            .border_color(t.border)
            .bg(t.surface_hover)
            .text_color(t.text_secondary)
    });
    let who = div()
        .id("plan-limits-who")
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(1.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(
                    ui::text(agent.name.to_owned(), TEXT_SM, FontWeight::SEMIBOLD)
                        .flex_none()
                        .line_height(px(scaled(18., cx)))
                        .text_color(t.text_primary),
                )
                .children(tier),
        )
        .children(signed_in_as(agent, shown, TEXT_2XS_H, cx).map(|mail| {
            mail.line_height(px(scaled(15., cx)))
                .text_color(t.text_secondary)
        }))
        .when(shown.is_named(agent), |who| {
            who.tooltip(ui::tooltip(shown.name.clone()))
        });
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(14.))
        .pt(px(14.))
        .pb(px(4.))
        .child(mark(agent, shown, 22., None, cx))
        .child(who)
        .child(new_chats(view, agent, shown, cx))
}

/// Whether new chats start on the account, or the way to start them there.
fn new_chats(view: &View, agent: &Agent, shown: &Shown, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let said = |text| ui::text(text, TEXT_2XS, FontWeight::NORMAL);
    let state = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_color(t.text_tertiary);
    let moved =
        (view.reveal.undo.as_ref()).is_some_and(|undo| Some(undo.to.as_str()) == shown.id());
    if moved {
        return state.child(said(t!("Chats moved here"))).child(
            said(t!("Undo"))
                .id("plan-limits-undo")
                .underline()
                .text_color(t.text_secondary)
                .hover(|link| link.text_color(t.text_primary))
                .clicks(view.on(|bench, _, cx| undo_pick(bench, cx))),
        );
    }
    if agent.starts_on(shown) {
        return state
            .child(div().size(px(6.)).rounded_full().bg(t.accent))
            .child(said(t!("New chats start here")));
    }
    let several = agent.accounts.len() > 1;
    let target = shown.profile.filter(|_| several && !view.smart).cloned();
    state.children(target.map(|target| {
        ui::Button::new(
            "plan-limits-move",
            t!("Move chats here"),
            ui::Variant::Outline,
        )
        .sized(24., 10., TEXT_2XS_H)
        .on_click(view.on(move |bench, _, cx| pick(bench, &target, cx)))
    }))
}

/// Every limit the account has, one to a line.
fn limits(view: &View, shown: &Shown, cx: &App) -> Div {
    let own = [(shown.session(), t!("Session")), (shown.week(), t!("Week"))];
    let own = (own.into_iter()).filter_map(|(window, name)| Some((name.to_owned(), window?)));
    let others = shown.scopes().into_iter().flat_map(|scope| {
        let session =
            (scope.session).map(|window| (t!("{model} · 5h", model = scope.name), window));
        let week = (scope.week).map(|window| match (&window.scope, window.window_minutes) {
            (Some(_), Some(10_080)) => (t!("{model} · week", model = scope.name), window),
            _ => (scope.name.clone(), window),
        });
        session.into_iter().chain(week)
    });
    div()
        .flex_none()
        .px(px(14.))
        .pt(px(12.))
        .pb(px(14.))
        .child(
            line(
                caps(t!("LIMITS"), cx),
                caps(t!("USED"), cx),
                None,
                caps(t!("REFILLS"), cx),
                cx,
            )
            .h(px(22.)),
        )
        .children(
            own.chain(others)
                .map(|(name, window)| limit(name, window, shown, view.now, cx)),
        )
}

/// The columns of the sheet's table. Without a countdown the hour takes both last columns.
fn line(name: Div, used: Div, refills: Option<Div>, at: Div, cx: &App) -> Div {
    let column = |width: f32, cell: Div| {
        div()
            .flex_none()
            .w(px(scaled(width, cx)))
            .flex()
            .justify_end()
            .child(cell)
    };
    let last = match refills {
        Some(_) => AT,
        None => LEFT + 10. + AT,
    };
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(name.flex_1().min_w_0().truncate())
        .child(column(40., used))
        .children(refills.map(|refills| column(LEFT, refills)))
        .child(column(last, at))
}

fn limit(name: String, window: &UsageWindow, shown: &Shown, now: u64, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let name = ui::text(name, TEXT_XS_H, FontWeight::NORMAL).text_color(t.text_primary);
    let percent = |used: f64| {
        let ink = match used {
            used if used >= 70. => signal(used, t),
            _ => t.text_primary,
        };
        let used = used.round().min(100.);
        ui::text(format!("{used}%"), TEXT_SM, FontWeight::SEMIBOLD).text_color(ink)
    };
    let quiet =
        |text: String| ui::text(text, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary);
    let row = match shown.reading(window, now) {
        Reading::Used(used, refills) => {
            let at = quiet(reset_at(window).map(refills_at).unwrap_or_default());
            // A week or more off, the countdown is a date the hour already says.
            let soon = reset_at(window)
                .is_none_or(|at| at.timestamp_millis() < now as i64 + 7 * 86_400_000);
            let refills = refills.filter(|_| soon).map(|refills| {
                ui::text(refills, TEXT_2XS_H, FontWeight::NORMAL).text_color(t.text_secondary)
            });
            line(name, percent(used), refills, at, cx)
        }
        Reading::Refilling => {
            let working = div().child(ui::working(10., t.text_tertiary));
            line(name, percent(0.), None, working, cx)
        }
        Reading::Old(age) => {
            let unknown = ui::text("–", TEXT_SM, FontWeight::NORMAL).text_color(t.icon_quiet);
            line(
                name,
                unknown,
                None,
                quiet(t!("last read {age}", age = age)),
                cx,
            )
        }
    };
    row.h(px(scaled(26., cx)))
}

fn footer(view: &View, agents: &[Agent], others: usize, bare: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let more = view.reveal.more;
    let label = match others {
        0 => t!("Add an account").to_owned(),
        1 => t!("1 more account").to_owned(),
        count => t!("{count} more accounts", count = count),
    };
    let disclose = div()
        .id("plan-limits-more")
        .role(Role::Button)
        .aria_label(t!("More accounts"))
        .aria_expanded(view.reveal.more)
        .test_support()
        .h(px(24.))
        .flex()
        .items_center()
        .gap(px(3.))
        .text_color(t.text_tertiary)
        .hover(|more| more.text_color(t.text_primary))
        .clicks(view.set(|reveal| reveal.more = !reveal.more))
        .child(ui::text(label, TEXT_2XS_H, FontWeight::NORMAL))
        .child(motion::animated(
            "plan-limits-more-chevron",
            if more { -motion::fold_angle(true) } else { 0. },
            motion::LANE_FOLD,
            {
                let ink = t.text_tertiary;
                move |turned| {
                    ui::icon(Icon::Chevron, 10.)
                        .text_color(ink)
                        .with_transformation(Transformation::rotate(gpui_kit::Radians(turned)))
                        .into_any_element()
                }
            },
        ));
    div()
        .flex_none()
        .h(px(FOOT))
        .pl(px(14.))
        .pr(SPACE_2)
        .flex()
        .items_center()
        .gap(px(2.))
        .border_t(theme::border())
        .border_color(t.border)
        .when(!bare, |footer| footer.child(disclose))
        .child(div().flex_1())
        .child(refresh_button(view, agents, cx))
        .child(
            small_button(
                "plan-limits-settings",
                Icon::Settings,
                t!("Settings → Agents").into(),
            )
            .on_click(view.leaving(|bench, window, cx| {
                bench.open_settings(crate::settings::Page::Agents, window, cx);
            })),
        )
}

fn small_button(id: &'static str, icon: Icon, label: String) -> IconButton {
    IconButton::new(id, icon, label)
        .width(22.)
        .height(22.)
        .glyph(12.)
}

fn refresh_button(view: &View, agents: &[Agent], cx: &App) -> AnyElement {
    if view.reveal.reading.is_some() && !cx.reduce_motion() {
        return div()
            .size(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                ui::icon(Icon::Refresh, 12.)
                    .text_color(Tokens::get(cx).text_primary)
                    .with_animation(
                        "limits-reading",
                        Animation::new(Duration::from_millis(800))
                            .repeat()
                            .with_max_fps(30.),
                        |glyph, turned| {
                            glyph.with_transformation(Transformation::rotate(gpui_kit::Radians(
                                turned * TAU,
                            )))
                        },
                    ),
            )
            .into_any_element();
    }
    let providers: Vec<String> = agents.iter().map(|a| a.provider.to_owned()).collect();
    small_button(
        "refresh-limits",
        Icon::Refresh,
        t!("Refresh plan limits").into(),
    )
    .on_click(view.on(move |bench, _, cx| {
        if bench.accounts.limits.reading.is_none() {
            start_reading(bench, cx);
            crate::accounts::read(bench, cx);
            for provider in &providers {
                crate::accounts::ask_again(bench, provider, cx);
            }
        }
    }))
    .into_any_element()
}

fn one_line(id: String) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .flex_none()
        .h(px(30.))
        .px(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .rounded(radius_2())
}

/// An account with no limits to draw: why, and the way to sign in when that is it.
fn other(view: &View, agent: &Agent, shown: &Shown, cx: &App) -> Stateful<Div> {
    let t = Tokens::get(cx);
    let row = one_line(format!("plan-limits-other-{}", shown.key(agent.provider)))
        .child(mark(agent, shown, MARK, None, cx))
        .child(who(agent, shown, cx).flex_1());
    let state = |text: String, weight, ink| {
        ui::text(text, TEXT_3XS_H, weight)
            .flex_none()
            .text_color(ink)
    };
    if shown.signed_out {
        return row
            .hover(|row| row.bg(t.surface_hover))
            .clicks(sign_in(view, agent.provider, shown))
            .child(state(
                t!("Signed out").into(),
                FontWeight::NORMAL,
                t.text_tertiary,
            ))
            .child(
                ui::text(t!("Sign in"), TEXT_3XS_H, FontWeight::NORMAL)
                    .flex_none()
                    .underline()
                    .text_color(t.text_secondary),
            );
    }
    let (weight, ink) = match shown.is_subscription_inactive() {
        true => (FontWeight::MEDIUM, t.warn),
        false => (FontWeight::NORMAL, t.text_tertiary),
    };
    row.when_some(shown.no_limits_reason(), |row, reason| {
        row.tooltip(ui::tooltip(reason))
    })
    .child(state(shown.nothing(), weight, ink))
}

fn add_row(view: &View, cx: &App) -> Stateful<Div> {
    let t = Tokens::get(cx);
    one_line("plan-limits-add".into())
        .text_color(t.text_tertiary)
        .hover(|row| row.bg(t.surface_hover).text_color(t.text_primary))
        .clicks(view.leaving(|bench, window, cx| {
            bench.open_settings(crate::settings::Page::Agents, window, cx);
        }))
        .child(
            div()
                .size(px(MARK))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::icon(Icon::Plus, 11.)),
        )
        .child(ui::text(
            t!("Add an account"),
            TEXT_2XS_H,
            FontWeight::NORMAL,
        ))
}

fn sign_in(
    view: &View,
    provider: &str,
    shown: &Shown,
) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
    let provider = provider.to_owned();
    let id = shown.id().map(str::to_owned);
    view.leaving(move |bench, window, cx| {
        crate::accounts::sign_in_agent(bench, &provider, id.as_deref(), window, cx);
    })
}

fn scaled(width: f32, cx: &App) -> f32 {
    (width * theme::text_scale(cx)).round()
}

/// The hour a limit refills by the person's clock, short enough for its column.
fn refills_at(at: chrono::DateTime<chrono::Utc>) -> String {
    let at = at.with_timezone(&chrono::Local);
    let days = (at.date_naive() - chrono::Local::now().date_naive()).num_days();
    let time = ui::time::time_of_day(at);
    match days {
        ..=0 => t!("today {time}", time = time),
        1..=6 => format!("{} {time}", ui::time::weekday(at)),
        _ => format!("{}, {time}", ui::time::month_day(at)),
    }
}

/// How long until a limit refills, short enough for its column.
fn refills_in(at: chrono::DateTime<chrono::Utc>) -> String {
    ui::time::countdown(Some(at))
}

/// The resets the account holds, on a ground of their own at the foot of its page.
fn resets(view: &View, agent: &Agent, shown: &Shown, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    let resets = shown.resets();
    let key = shown.key(agent.provider);
    let done =
        (view.reveal.done.as_ref().map(|done| &done.reset)).filter(|done| done.account == key);
    if resets.is_empty() && done.is_none() {
        return None;
    }
    let left: u32 = resets.iter().map(|kind| kind.left).sum();
    // The last of a kind leaves the list once it is spent, before its row has said so.
    let gone = done.filter(|done| resets.iter().all(|kind| reset_key(shown, kind) != done.key));
    let band = div()
        .flex_none()
        .px(px(14.))
        .pt(px(10.))
        .pb(px(9.))
        .bg(t.surface_sunken)
        // The popover clips to a square, so its foot rounds itself.
        .rounded_b(radius_4() - px(1.))
        .border_t(theme::border())
        .border_color(t.border)
        .child(
            div()
                .h(px(20.))
                .mb(px(1.))
                .flex()
                .items_center()
                .justify_between()
                .child(caps(t!("RESETS"), cx))
                .child(
                    ui::text(
                        t!("{left} left", left = left),
                        TEXT_3XS_H,
                        FontWeight::NORMAL,
                    )
                    .text_color(t.text_tertiary),
                ),
        )
        .children(resets.iter().map(|kind| {
            match done.filter(|done| reset_key(shown, kind) == done.key) {
                Some(done) => done_row(done, cx),
                None => reset_row(view, agent, shown, kind, cx),
            }
        }))
        .children(gone.map(|done| done_row(done, cx)));
    Some(band)
}

fn reset_key(shown: &Shown, kind: &ResetKind) -> String {
    let launcher = shown.usage.map_or("", |usage| usage.launcher.as_str());
    format!("{launcher}/{}", kind.label)
}

/// A reset kind as the person says it: Weekly, Fable, Full.
fn short_kind(kind: &ResetKind) -> &str {
    match kind.label.strip_suffix(" reset") {
        Some("5-hour") => t!("Session"),
        Some(short) => short,
        None => &kind.label,
    }
}

/// The colour of a reset's last day: red within a week, amber within a month, else quiet.
fn expiry_ink(use_by: u64, now: u64, t: &Tokens) -> Hsla {
    const DAY: u64 = 86_400_000;
    match use_by.saturating_sub(now) / DAY {
        0..7 => t.danger,
        7..31 => t.warn,
        _ => t.text_tertiary,
    }
}

/// A reset's last day, as "Mar 9".
fn day(use_by: Option<u64>) -> Option<String> {
    let at = chrono::DateTime::from_timestamp_millis(i64::try_from(use_by?).ok()?)?;
    Some(
        at.with_timezone(&chrono::Local)
            .format("%b %-d")
            .to_string(),
    )
}

/// The limit a reset of `kind` refills, as it reads mid-sentence: week, or Fable. None when it
/// starts every used-up one over.
fn refills_what(shown: &Shown, kind: &ResetKind) -> Option<String> {
    let window = shown.refilled(kind)?;
    Some(match (&window.scope, window.window_minutes) {
        (Some(scope), _) => scope.clone(),
        (None, Some(300)) => t!("session").to_owned(),
        (None, Some(10_080)) => t!("week").to_owned(),
        (None, _) => window.label.clone(),
    })
}

/// What spending one reset of `kind` does, said before it is spent.
fn reset_says(shown: &Shown, kind: &ResetKind, now: u64) -> String {
    let does = match (shown.refilled(kind), refills_what(shown, kind)) {
        (Some(window), Some(name)) if window.scope.is_some() => t!(
            "Refills your {name} allowance and gives back what {name} used of your week.",
            name = name
        ),
        (Some(window), Some(what)) => t!(
            "Refills your whole {what} now, from {used}% used back to 0%.",
            what = what,
            used = window.used_at(now).round()
        ),
        _ => t!("Refills every used-up limit now.").to_owned(),
    };
    let after = match kind.left {
        1 => t!(
            "No {kind} resets will be left.",
            kind = short_kind(kind).to_lowercase()
        ),
        left => t!("{count} will be left.", count = left - 1),
    };
    let Some(kept) = shown.kept(kind) else {
        return format!("{does} {after}");
    };
    let refills = i64::try_from(kept.refills)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis);
    let waits = t!(
        "While it is kept, chats wait {time} for the refill.",
        time = ui::time::countdown(refills)
    );
    format!("{does} {after} {waits}")
}

fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

fn reset_frame() -> Div {
    div().flex().items_center()
}

fn reset_row(view: &View, agent: &Agent, shown: &Shown, kind: &ResetKind, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let key = reset_key(shown, kind);
    let reveal = view.reveal;
    let pending = (reveal.pending.as_ref()).filter(|pending| pending.reset.key == key);
    let busy = (reveal.resetting.as_ref()).filter(|reset| reset.key == key);
    let taken = reveal.pending.is_some() || reveal.resetting.is_some();
    let title = match pending.map(|pending| &pending.reset).or(busy) {
        Some(reset) => reset.doing.clone(),
        None => t!("{kind} reset", kind = short_kind(kind)),
    };
    let quiet = |text: String| {
        ui::text(text, TEXT_3XS_H, FontWeight::NORMAL)
            .flex_none()
            .line_height(px(scaled(14., cx)))
            .text_color(t.text_tertiary)
    };
    let about = match (pending, busy) {
        (Some(pending), _) => div().child(quiet(t!(
            "in {seconds}s, then it cannot be taken back",
            seconds = pending.left
        ))),
        (None, Some(_)) => div().child(quiet(t!("Sending the reset…").into())),
        (None, None) => div().child(
            div()
                .flex()
                .child(quiet(t!("{left} left", left = kind.left)))
                .when_some(kind.use_by.zip(day(kind.use_by)), |line, (use_by, day)| {
                    line.child(quiet("·".into()).mx(px(4.))).child(
                        quiet(t!("until {day}", day = day))
                            .text_color(expiry_ink(use_by, view.now, t))
                            .id(SharedString::from(format!("plan-reset-until-{key}")))
                            .tooltip(ui::tooltip(t!("Last day to use it"))),
                    )
                }),
        ),
    };
    let button = |id: &str, label: &'static str| {
        ui::Button::new(
            SharedString::from(format!("plan-reset-{id}-{key}")),
            label,
            ui::Variant::Outline,
        )
        .sized(24., 10., TEXT_2XS_H)
    };
    let action = match (pending, busy) {
        (Some(_), _) => button("undo", t!("Undo"))
            .on_click(view.set(|reveal| reveal.pending = None))
            .into_any_element(),
        (None, Some(_)) => div()
            .h(px(24.))
            .flex()
            .items_center()
            .child(ui::working(12., t.text_tertiary))
            .into_any_element(),
        (None, None) if !kind.usable => quiet(t!("Not yet").into())
            .line_height(px(24.))
            .into_any_element(),
        (None, None) => {
            let what = refills_what(shown, kind);
            let reset = Resetting {
                key: key.clone(),
                account: shown.key(agent.provider),
                doing: match &what {
                    Some(what) => t!("Resetting {what} to 0%", what = what),
                    None => t!("Resetting every used-up limit").to_owned(),
                },
                done: match &what {
                    Some(what) => t!("{what} is back to 0%", what = capitalized(what)),
                    None => t!("Every used-up limit is back to 0%").to_owned(),
                },
            };
            let spend = Spend {
                launcher: (shown.usage).map_or_else(String::new, |usage| usage.launcher.clone()),
                kind: kind.id.clone(),
                account: said_as(agent, shown),
                what: kind.label.clone(),
            };
            button("use", t!("Use"))
                .tooltip(reset_says(shown, kind, view.now))
                .disabled(taken)
                .on_click(view.on(move |bench, _, cx| {
                    hold_reset(bench, reset.clone(), spend.clone(), cx);
                }))
                .into_any_element()
        }
    };
    reset_frame()
        .gap(px(12.))
        .py(px(5.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    ui::text(title, TEXT_XS_H, FontWeight::MEDIUM)
                        .line_height(px(scaled(16., cx)))
                        .text_color(t.text_primary),
                )
                .child(about),
        )
        .child(div().flex_none().child(action))
}

fn done_row(done: &Resetting, cx: &App) -> Div {
    let t = Tokens::get(cx);
    reset_frame()
        .gap(px(7.))
        .min_h(px(34.))
        .child(ui::icon(Icon::Check, 12.).text_color(t.live))
        .child(
            ui::text(done.done.clone(), TEXT_2XS_H, FontWeight::NORMAL)
                .text_color(t.text_secondary),
        )
}

/// The account in words, for toasts and screen readers, with its email masked.
fn said_as(agent: &Agent, shown: &Shown) -> String {
    match shown.name.contains('@') {
        true => {
            let (start, end) = masked(&shown.name);
            format!("{} {start}•••{end}", agent.name)
        }
        false => shown.name.clone(),
    }
}

/// A reset to spend, and the names a toast says it by.
#[derive(Clone)]
struct Spend {
    launcher: String,
    kind: Option<String>,
    account: String,
    what: String,
}

/// Counts a reset down before it is sent, as nothing can take it back afterwards.
fn hold_reset(bench: &mut Workbench, reset: Resetting, spend: Spend, cx: &mut Context<Workbench>) {
    let limits = &mut bench.accounts.limits;
    if limits.pending.is_some() || limits.resetting.is_some() {
        return;
    }
    limits.pending = Some(Pending {
        reset,
        spend,
        left: HOLD,
        _countdown: cx.spawn(async move |bench, cx| {
            for left in (0..HOLD).rev() {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let counted = bench.update(cx, |bench, cx| {
                    if left > 0 {
                        if let Some(pending) = &mut bench.accounts.limits.pending {
                            pending.left = left;
                        }
                        redraw(bench, cx);
                    } else if let Some(pending) = bench.accounts.limits.pending.take() {
                        use_reset(bench, pending.reset, pending.spend, cx);
                    }
                });
                if counted.is_err() {
                    return;
                }
            }
        }),
    });
    redraw(bench, cx);
}

/// Spends one of the account's resets and says how it went. The core reads its limits again.
fn use_reset(bench: &mut Workbench, reset: Resetting, spend: Spend, cx: &mut Context<Workbench>) {
    bench.accounts.limits.resetting = Some(reset);
    redraw(bench, cx);
    let asked = Target::here(&bench.asks).request_typed::<call::UseAgentReset>(UsingReset {
        launcher: spend.launcher,
        kind: spend.kind,
    });
    let Spend { account, what, .. } = spend;
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            let reset = bench.accounts.limits.resetting.take();
            let note = match answer {
                Ok(UsedReset {
                    outcome: ResetOutcome::Reset,
                    left,
                }) => {
                    if let Some(reset) = reset {
                        say_done(bench, reset, cx);
                    }
                    // Its row on the account's open page already says it.
                    let limits = &bench.accounts.limits;
                    let said = limits.shown
                        && (limits.done.as_ref()).is_some_and(|done| {
                            limits.opened.as_ref() == Some(&done.reset.account)
                        });
                    (!said).then(|| {
                        toast::success(match left {
                            Some(left) => t!(
                                "{what} used on {account} · {left} left",
                                what = what,
                                account = account,
                                left = left
                            ),
                            None => t!("{what} used on {account}", what = what, account = account),
                        })
                    })
                }
                Ok(UsedReset {
                    outcome: ResetOutcome::NothingToReset,
                    ..
                }) => Some(toast::info(t!(
                    "Nothing to reset on {account} yet, so none was used",
                    account = account
                ))),
                Ok(UsedReset {
                    outcome: ResetOutcome::NoReset,
                    ..
                }) => Some(toast::info(t!(
                    "{account} has no {what} left",
                    account = account,
                    what = what
                ))),
                Err(error) => Some(toast::error(t!(
                    "Couldn't reset {account}: {error}",
                    account = account,
                    error = error
                ))),
            };
            if let Some(note) = note {
                bench.notify(note, cx);
            }
            redraw(bench, cx);
        });
    })
    .detach();
}

fn say_done(bench: &mut Workbench, reset: Resetting, cx: &mut Context<Workbench>) {
    bench.accounts.limits.done = Some(Done {
        reset,
        _expires: cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(DONE_FOR).await;
            let _ = bench.update(cx, |bench, cx| {
                bench.accounts.limits.done = None;
                redraw(bench, cx);
            });
        }),
    });
}

/// Puts the agent on `profile`, which moves its open chats, and offers the way back.
fn pick(bench: &mut Workbench, profile: &Profile, cx: &mut Context<Workbench>) {
    let to = profile.id.clone();
    crate::accounts::pick(bench, profile, cx, move |bench, undoing, cx| {
        bench.accounts.limits.undo = Some(Undo {
            to: to.clone(),
            undoing,
            _expires: cx.spawn(async move |bench, cx| {
                cx.background_executor().timer(UNDO_FOR).await;
                let _ = bench.update(cx, |bench, cx| {
                    bench.accounts.limits.undo = None;
                    redraw(bench, cx);
                });
            }),
        });
        redraw(bench, cx);
    });
}

fn undo_pick(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(undo) = bench.accounts.limits.undo.take() else {
        return;
    };
    crate::accounts::unpick(bench, undo.undoing, cx);
    redraw(bench, cx);
}

impl Reveal {
    pub(crate) fn drawing_rail(&mut self) {
        *self.ring_drawn.get_mut() = false;
    }
}

/// Draws the rail's plan limits again.
pub(crate) fn redraw(bench: &Workbench, cx: &mut App) {
    bench.parts.redraw(&bench.parts.agents, cx);
}

/// Reads the limits again when the window comes to the front with them on screen and the last
/// reading is a little old, so they are current whenever the person looks.
pub(crate) fn window_came_forward(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    if bench.limits_shown() && reading_is_old(bench, ui::time::now_ms()) {
        start_reading(bench, cx);
    }
}

/// Stops the refresh spinning: the core has answered, or never will.
pub(crate) fn usage_read(bench: &mut Workbench, cx: &mut App) {
    if bench.accounts.limits.reading.take().is_some() {
        redraw(bench, cx);
    }
}

/// Reads every account's limits, with the refresh button turning until the core answers.
fn start_reading(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    if bench.accounts.limits.reading.is_some() {
        return;
    }
    bench.read_usage();
    bench.accounts.limits.reading = Some(cx.spawn(async move |bench, cx| {
        cx.background_executor().timer(READING_AT_MOST).await;
        let _ = bench.update(cx, |bench, cx| usage_read(bench, cx));
    }));
    redraw(bench, cx);
}

/// Whether a signed-in account's reading is older than the reads made while limits show.
fn reading_is_old(bench: &Workbench, now: u64) -> bool {
    let every = FRESH_FOR.as_millis() as u64;
    (bench.reads.usage.iter())
        .filter(|account| account.signed_in)
        .any(|account| {
            account
                .read_at
                .is_none_or(|read| now.saturating_sub(read) >= every)
        })
}

/// When a window resets, as a person would say it: today, tomorrow, a weekday or a date.
pub(crate) fn day_and_time(at: chrono::DateTime<chrono::Utc>) -> String {
    let at = at.with_timezone(&chrono::Local);
    let days = (at.date_naive() - chrono::Local::now().date_naive()).num_days();
    let time = at.format("%-I:%M %p");
    match days {
        ..=0 => t!("today {time}", time = time),
        1 => t!("tomorrow {time}", time = time),
        2..=6 => format!("{} {time}", at.format("%a")),
        _ => format!("{}, {time}", at.format("%b %-d")),
    }
}

/// The colour of a window used `percent` full: quiet until it nears its limit.
pub(crate) fn signal(percent: f64, t: &Tokens) -> Hsla {
    if percent >= 90. {
        t.danger
    } else if percent >= 70. {
        t.warn
    } else {
        Hsla {
            a: 0.62,
            ..t.text_primary
        }
    }
}

/// When a window starts again: Unix seconds, as a number or digits, or an ISO time.
pub(crate) fn reset_at(window: &UsageWindow) -> Option<chrono::DateTime<chrono::Utc>> {
    let at = window.resets_at.as_ref()?.unix_ms()?;
    chrono::DateTime::from_timestamp_millis(i64::try_from(at).ok()?)
}

impl Workbench {
    /// Whether the rail is up and its last draw held the ring. On an SSH host the rail draws
    /// something else, and a peeking rail draws it with the rail kept closed.
    pub(crate) fn limits_shown(&self) -> bool {
        (self.rails.tab_open || self.rails.peeking == Some(Rail::Agents))
            && self.accounts.limits.ring_drawn.get()
    }

    /// Notes that the popover went with its ring, which it never hears itself.
    pub(crate) fn settle_limits(&mut self) {
        if !self.limits_shown() {
            self.accounts.limits.shown = false;
        }
    }

    /// Reads the limits as the app starts, once the core has listed its agents.
    pub(crate) fn read_usage_at_start(&mut self, cx: &mut gpui_kit::App) {
        let ready = self.preferences().onboarding_complete && !self.launchers().is_empty();
        if ready && self.store.update(cx, |store, _| store.take_usage_wanted()) {
            self.read_usage();
        }
    }

    /// Reads the plan limits again: each lookup reaches the agent's service on the person's
    /// sign-in, so it runs as the app starts, every few minutes while they show, and when the
    /// person asks, and never before the first-run setup has said so.
    pub fn read_usage(&self) {
        if !self.preferences().onboarding_complete {
            return;
        }
        Target::here(&self.asks).call_typed::<call::ReadAgentUsages>(NoParams {});
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, size, Bounds, Modifiers, Pixels, Point, TestAppContext, VisualTestContext};
    use gpui_kit::AppContext as _;
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::*;
    use crate::core::{Link, Update};
    use crate::hosts::Place;
    use crate::reads::Read;

    fn settle(window: &mut VisualTestContext) {
        for _ in 0..3 {
            window.update(|window, _| window.refresh());
            window.run_until_parked();
        }
    }

    fn bounds_of(id: &str, window: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        window.update(|window, _| {
            (gpui_base::test_support::snapshots(window).iter())
                .find(|element| {
                    element.visible()
                        && element
                            .path()
                            .last()
                            .is_some_and(|last| last.to_string() == id)
                })
                .map(|element| element.bounds())
        })
    }

    fn click(at: Point<Pixels>, window: &mut VisualTestContext) {
        window.simulate_click(at, Modifiers::none());
        settle(window);
    }

    #[gpui::test]
    fn the_popover_closes_on_a_press_anywhere_else(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::install(cx);
        });
        let (updates, from_core) = mpsc::unbounded_channel();
        let (asks, _asked) = mpsc::unbounded_channel();
        let link = Link {
            updates: from_core,
            asks: asks.into(),
        };
        let mut made = None;
        let (_, window) = cx.add_window_view(|window, cx| {
            let bench = cx.new(|cx| Workbench::new(link, window, cx));
            made = Some(bench.clone());
            gpui_kit::base::Root::new(bench, window, cx)
        });
        let bench = made.expect("window built");
        window.simulate_resize(size(px(1200.), px(800.)));
        let catalog = json!([{
            "type": "claude", "label": "Claude", "about": "", "command": "claude",
            "brand": "claude", "maker": null, "featured": true, "accounts": true,
            "usage": true, "deletableChats": true, "resumesByPath": false,
            "relocatableSessions": false, "bypass": true, "terminalBypass": true,
            "commitModels": [], "efforts": [], "install": null, "login": null, "chat": null,
        }]);
        let usage = json!([{
            "launcher": "claude", "provider": "claude", "label": "Claude", "signedIn": true,
            "readAt": 1, "problem": null,
            "usage": {
                "provider": "claude", "plan": null, "unavailableReason": null,
                "windows": [{
                    "label": "Week", "usedPercent": 40., "resetsAt": null, "windowMinutes": 10080,
                }],
            },
        }]);
        let view = crate::tabs::tests::view_with_project();
        for update in [
            Update::View(Place::This, Box::new(view)),
            Update::Read(Place::This, Read::Catalog, catalog),
            Update::Read(Place::This, Read::Usage, usage),
        ] {
            updates.send(update).expect("window listens");
        }
        settle(window);

        let shown = |window: &mut VisualTestContext| {
            window.update(|_, cx| bench.read(cx).accounts.limits.shown)
        };
        let ring = bounds_of("plan-limits-ring", window)
            .expect("ring drawn")
            .center();
        let outside = [point(px(600.), px(300.)), point(px(100.), px(100.)), ring];
        for at in outside {
            click(ring, window);
            assert!(shown(window), "opens before {at:?}");
            click(ring - point(px(20.), px(60.)), window);
            assert!(shown(window), "stays open on a press inside");
            click(at, window);
            assert!(!shown(window), "closes on {at:?}");
        }
        click(ring, window);
        window.simulate_keystrokes("escape");
        settle(window);
        assert!(!shown(window), "closes on Escape");
    }
}
