//! Plan limits: a section at the foot of the rail's chats, and a button in the rail's footer. Both
//! open the one popover, which lists every account and turns to the one pressed.

use crate::ui::Clicks;
use std::cell::Cell;
use std::f32::consts::TAU;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::Popover;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, Anchor, Animation, AnimationExt, AnyElement, App, Context, Div, ElementId,
    FocusHandle, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, Task,
    Transformation, WeakEntity, Window,
};
use sikemux_calls::agent_accounts::AccountUsage;
use sikemux_calls::agent_accounts::KeptReset;
use sikemux_calls::agent_accounts::Unpicking;
use sikemux_calls::agent_accounts::UsedReset;
use sikemux_calls::agent_accounts::UsingReset;
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_view::agent_accounts::{
    masked_within, Identity, Profile, ResetKind, ResetOutcome, Usage, UsageWindow,
    ACCOUNT_NEEDS_VERIFICATION, LICENSE_REQUIRED, SUBSCRIPTION_EXPIRED, SUBSCRIPTION_PAST_DUE,
};
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::workspace::LauncherInfo;

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::rail::Rail;
use crate::theme::{
    radius_2, radius_4, Tokens, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_2XS_H, TEXT_3XS, TEXT_3XS_H,
    TEXT_SM, TEXT_XS_H,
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

const WIDTH: f32 = 404.;
const HEAD: f32 = 38.;
const FOOT: f32 = 34.;
/// The popover's margin on both sides.
const SIDE: f32 = 14.;
/// The widest a limit's name may stand, in ems of its own size; a longer one is cut.
const LABEL_MOST: f32 = 10.8;
/// What parts a limit's name, its meter, its percent and its time.
const AFTER_LABEL: f32 = 12.;
const BEFORE_PERCENT: f32 = 6.;
const BEFORE_WHEN: f32 = 10.;
const METER: f32 = 8.;
/// How far a page slides as the popover turns to it.
const TURN: f32 = 14.;
const MARK: f32 = 16.;
/// The rail section's key among the rail's folds, and its columns and rows.
const SECTION: &str = "limits";
const RAIL_PERCENT: f32 = 28.;
const RAIL_WEEK: f32 = 3.;
/// Narrower than this, the rail leaves the week's percent to its thin meter.
const RAIL_BOTH: f32 = 270.;
/// How wide a rail row's meter may be, and how much of the row its email keeps from it.
const RAIL_METER: std::ops::RangeInclusive<f32> = 24.0..=72.;
const RAIL_EMAIL: f32 = 106.;
/// The fewest letters a long email is cut to.
const SHORTEST_EMAIL: usize = 10;
/// How much of the rail the section's rows may take before they scroll, and never less than this.
const RAIL_SHARE: f32 = 0.4;
const RAIL_LEAST: f32 = 160.;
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
    /// Whether the accounts the person hid are listed.
    unfolded: bool,
    /// The fold's button, which takes the keyboard when the eye that held it is folded away.
    fold: Option<FocusHandle>,
    scroll: ScrollHandle,
    undo: Option<Undo>,
    reading: Option<Task<()>>,
    pending: Option<Pending>,
    /// The reset being spent, by account and kind.
    resetting: Option<Resetting>,
    done: Option<Done>,
    /// Whether the press now on a rail row is the one that closed the popover on its account.
    closing: bool,
    /// Whether the rail's last draw held the button, which only drawing it can say.
    button_drawn: Cell<bool>,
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
    who: Identity,
    usage: Option<&'a AccountUsage>,
    signed_out: bool,
    /// Its agent has not yet said whether it is signed in.
    checking: bool,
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

    /// Every limit by name: the plan's own session and week, then each model's.
    fn limits(&self) -> Vec<(String, &'a UsageWindow)> {
        let own = [(self.session(), t!("Session")), (self.week(), t!("Week"))];
        let windows = self.usage().map_or(&[][..], |usage| &usage.windows);
        let others = (windows.iter())
            .filter(|window| {
                (own.iter()).all(|(own, _)| own.is_none_or(|own| !std::ptr::eq(own, *window)))
            })
            .map(|window| {
                let name = match (window.scope.as_deref(), window.window_minutes) {
                    (Some(model), Some(300)) => t!("{model} · 5h", model = model),
                    (Some(model), Some(10_080)) => t!("{model} · week", model = model),
                    (scope, _) => scope.unwrap_or(&window.label).to_owned(),
                };
                (name, window)
            });
        (own.iter())
            .filter_map(|(window, name)| Some(((*name).to_owned(), (*window)?)))
            .chain(others)
            .collect()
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

    fn resets_left(&self) -> u32 {
        self.resets().iter().map(|kind| kind.left).sum()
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

/// How many resets, in words, or none when there are none.
fn count_resets(left: u32) -> Option<String> {
    match left {
        0 => None,
        1 => Some(t!("1 reset left").to_owned()),
        left => Some(t!("{left} resets left", left = left)),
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

impl Reading {
    /// Percent used, or none when the last reading no longer says.
    fn used(&self) -> Option<f64> {
        match self {
            Self::Used(used, _) => Some(*used),
            Self::Refilling => Some(0.),
            Self::Old(_) => None,
        }
    }

    /// The whole of it in words, for the limit called `name`.
    fn says(&self, name: &str) -> String {
        match self {
            Self::Used(used, Some(time)) => t!(
                "{limit}: {used}% used, refills in {time}",
                limit = name,
                used = used.round().min(100.),
                time = time
            ),
            Self::Used(used, None) => t!(
                "{limit}: {used}% used",
                limit = name,
                used = used.round().min(100.)
            ),
            Self::Refilling => format!("{name}: {}", t!("Refilling…")),
            Self::Old(age) => t!("{limit}: last read {age}", limit = name, age = age),
        }
    }

    /// `says`, with the hour `window` refills by the person's clock.
    fn says_when(&self, name: &str, window: &UsageWindow) -> String {
        let says = self.says(name);
        match (self, reset_at(window)) {
            (Self::Used(..), Some(at)) => format!("{says} · {}", refills_at(at)),
            _ => says,
        }
    }
}

/// An agent that reports plan limits, with its accounts in the order they were added.
struct Agent<'a> {
    provider: &'a str,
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
            let signed_out = launcher.status.as_deref() == Some("signedOut");
            let mut who = Identity::new(name.to_owned(), None);
            who.name_or(usage.and_then(|usage| usage.name.as_deref()));
            who.email = usage.and_then(|usage| usage.email.clone());
            vec![Shown {
                profile: None,
                who: who.by_first_name(),
                usage,
                signed_out,
                checking: launcher.status.is_none(),
            }]
        } else {
            (profiles.into_iter())
                .map(|profile| {
                    let asked = crate::accounts::status(bench, profile);
                    let status = asked.and_then(|status| status.as_ref().ok());
                    Shown {
                        profile: Some(profile),
                        who: crate::accounts::who(bench, &Place::This, profile).by_first_name(),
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

/// Every account in the order both the popover and the rail list them: those with limits to draw,
/// then the rest.
fn in_order<'a, 'b>(agents: &'b [Agent<'a>]) -> Vec<(&'b Agent<'a>, &'b Shown<'a>)> {
    let mut accounts: Vec<_> = (agents.iter())
        .flat_map(|agent| agent.accounts.iter().map(move |shown| (agent, shown)))
        .collect();
    accounts.sort_by_key(|(_, shown)| !shown.has_limits());
    accounts
}

/// The accounts the person hid on this computer, by key.
fn hidden(bench: &Workbench) -> &[String] {
    (bench.preferences.as_ref()).map_or(&[], |kept| &kept.hidden_limit_accounts)
}

fn is_hidden(hidden: &[String], agent: &Agent, shown: &Shown) -> bool {
    hidden.contains(&shown.key(agent.provider))
}

/// Folds the account `key` away on this computer, or brings it back.
fn hide_or_show(
    bench: &mut Workbench,
    key: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let mut kept = hidden(bench).to_vec();
    let hides = !kept.iter().any(|hidden| hidden == key);
    let keys: Vec<String> = (agents(bench).iter())
        .flat_map(|agent| agent.accounts.iter().map(|shown| shown.key(agent.provider)))
        .collect();
    let all_were = keys.iter().all(|key| kept.contains(key));
    if hides {
        kept.push(key.to_owned());
    } else {
        kept.retain(|hidden| hidden != key);
    }
    let some_are = keys.iter().any(|key| kept.contains(key));
    let change = PreferenceChange::HiddenLimitAccounts(kept);
    // Kept here at once, so a second press before the core answers adds to the first.
    if let Some(preferences) = bench.preferences.as_mut() {
        change.clone().apply(preferences);
    }
    crate::settings::set(bench, change);
    let reveal = &mut bench.accounts.limits;
    // With every account hidden they were all in view, and stay so as the first comes back.
    reveal.unfolded = some_are && (reveal.unfolded || all_were);
    if hides && !reveal.unfolded {
        if let Some(fold) = &reveal.fold {
            fold.focus(window, cx);
        }
    }
    redraw(bench, cx);
}

type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

/// What every piece of the popover draws from.
struct View<'a> {
    this: WeakEntity<Workbench>,
    now: u64,
    reveal: &'a Reveal,
    /// Whether smart accounts places new chats, so a pick pins them rather than moving any.
    smart: bool,
    hidden: &'a [String],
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

/// The button at the end of the rail's footer, once some agent reports limits.
pub(crate) fn button(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<impl IntoElement> {
    if agents(bench).is_empty() {
        return None;
    }
    bench.accounts.limits.button_drawn.set(true);
    let this = cx.weak_entity();
    let told = this.clone();
    Some(
        Popover::new("plan-limits")
            .anchor(Anchor::BottomRight)
            .offset(SPACE_2)
            .open(bench.accounts.limits.shown)
            .trigger_with(|open, _, _| {
                IconButton::new("plan-limits-button", Icon::ChartColumn, t!("Plan limits"))
                    .width(32.)
                    .pressed(open)
                    .tipped(!open)
                    .into_any_element()
            })
            .on_open_change(move |open: &bool, _, cx| {
                let open = *open;
                let _ = told.update(cx, |bench, cx| opened_or_closed(bench, open, cx));
            })
            .content(move |_, window, cx| {
                crate::keyboard::keep_in_popover(&this, window, cx);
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
        reveal.unfolded = false;
        reveal.scroll = ScrollHandle::new();
        reveal.fold.get_or_insert_with(|| cx.focus_handle());
        crate::accounts::read(bench, cx);
        if reading_is_old(bench, ui::time::now_ms()) {
            start_reading(bench, cx);
        }
    }
    redraw(bench, cx);
}

/// The agents the rail's own section lists.
fn listed(bench: &Workbench) -> Vec<Agent<'_>> {
    let picked = bench.launcher().map(|launcher| &launcher.provider);
    (agents(bench).into_iter())
        .filter(|agent| {
            bench.rails.all_harnesses || picked.is_some_and(|picked| picked == agent.provider)
        })
        .collect()
}

/// The rail's rows: the popover's own, without the hidden ones.
fn rail_accounts<'a, 'b>(
    bench: &Workbench,
    agents: &'b [Agent<'a>],
) -> Vec<(&'b Agent<'a>, &'b Shown<'a>)> {
    let hidden = hidden(bench);
    let mut accounts = in_order(agents);
    accounts.retain(|(agent, shown)| !is_hidden(hidden, agent, shown));
    accounts
}

/// The rail's own section: the accounts of the agents it lists, folding under one heading.
pub(crate) fn section(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let agents = listed(bench);
    let count = rail_accounts(bench, &agents).len();
    if count == 0 {
        return None;
    }
    let this = cx.weak_entity();
    let view = rail_view(bench, this.clone());
    let folded = bench.rails.folded(SECTION);
    let heading = super::folding(ui::Group::new(t!("Limits"), ""), SECTION, bench, cx)
        .first()
        .heading_only()
        .total(Some(count))
        .actions(refresh_button("refresh-rail-limits", &view, &agents, cx));
    // The rows' columns are measured from their words, which takes the window.
    let body = motion::with_window(move |window, cx| {
        let shown = motion::fold_share("rail-limits-fold", !folded, window, cx);
        let bench = this.upgrade().filter(|_| !folded || shown > 0.);
        let Some(bench) = bench else {
            return div().into_any_element();
        };
        let rows = rail_rows(bench.read(cx), this, window, cx);
        motion::folded("rail-limits-folding", shown, rows, window, cx)
    });
    Some(
        div()
            .id("rail-limits")
            .flex_none()
            .child(heading)
            .child(body)
            .into_any_element(),
    )
}

fn rail_view(bench: &Workbench, this: WeakEntity<Workbench>) -> View<'_> {
    View {
        this,
        now: ui::time::now_ms(),
        reveal: &bench.accounts.limits,
        smart: bench.accounts.smart(),
        hidden: hidden(bench),
        // A press on the rail has already closed the popover.
        dismiss: Rc::new(|_, _| ()),
    }
}

/// What a metered account's rail row draws beside its email.
struct RailMeter<'a> {
    /// The limit its meter shows: its session, else its week, else its fullest model's.
    main: &'a UsageWindow,
    /// The week, under a session's meter.
    week: Option<&'a UsageWindow>,
}

impl<'a> RailMeter<'a> {
    fn of(shown: &Shown<'a>, now: u64) -> Option<Self> {
        let used = |window: &'a UsageWindow| shown.reading(window, now).used().unwrap_or(0.);
        let fullest = || {
            (shown.limits().into_iter().map(|(_, window)| window))
                .max_by(|a, b| used(a).total_cmp(&used(b)))
        };
        let main = (shown.session())
            .or_else(|| shown.week())
            .or_else(fullest)?;
        let week = shown.week().filter(|week| !std::ptr::eq(*week, main));
        Some(Self { main, week })
    }
}

/// How the rail's rows share their width, so every meter starts and ends on the same line.
struct RailColumns {
    meter: f32,
    both: bool,
}

/// The section's rows, one line an account.
fn rail_rows(
    bench: &Workbench,
    this: WeakEntity<Workbench>,
    window: &mut Window,
    cx: &App,
) -> Stateful<Div> {
    let agents = listed(bench);
    let view = rail_view(bench, this);
    let width = bench.rail_width(Rail::Agents);
    let both = width >= RAIL_BOTH;
    let gap = f32::from(SPACE_2);
    let border = 2. * f32::from(theme::border());
    let room = width - border - 2. * f32::from(SPACE_2H) - 2. * gap - MARK - gap;
    let percents = scaled(RAIL_PERCENT, cx) * if both { 2. } else { 1. };
    let left = room - 2. * gap - percents;
    let email_room = (left - 40.).max(scaled(RAIL_EMAIL, cx));
    let accounts: Vec<_> = (rail_accounts(bench, &agents).into_iter())
        .map(|(agent, shown)| {
            let state = (!shown.has_limits()).then(|| rail_state(shown, cx));
            let email_room = match &state {
                Some(state) => room - gap - state.width(window, cx),
                None => email_room,
            };
            let email = rail_email(shown, email_room, window, cx);
            (agent, shown, state, email)
        })
        .collect();
    let longest = (accounts.iter())
        .filter(|(_, _, state, _)| state.is_none())
        .map(|(.., email)| email_width(email, window, cx).min(email_room))
        .fold(0., f32::max);
    let meter = ((left - longest) / 4.).floor() * 4.;
    let columns = RailColumns {
        meter: meter.clamp(*RAIL_METER.start(), *RAIL_METER.end()),
        both,
    };
    let rows = accounts.into_iter().map(|(agent, shown, state, email)| {
        let row = rail_line(agent, shown, email, bench.rail_compact(), cx);
        match state {
            Some(state) => rail_other(row, &view, agent, shown, state, cx),
            None => rail_metered(row, &view, agent, shown, &columns, cx),
        }
    });
    let tallest = (bench.rails.frame.get()[3] * RAIL_SHARE).max(RAIL_LEAST);
    div()
        .id("rail-limits-rows")
        .max_h(px(tallest))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(1.))
        .font_features(theme::tabular())
        .whitespace_nowrap()
        .children(rows)
}

fn email_width(email: &SharedString, window: &mut Window, cx: &App) -> f32 {
    f32::from(ui::text_width(
        email,
        TEXT_XS_H,
        FontWeight::NORMAL,
        window,
        cx,
    ))
    .ceil()
}

/// The account's masked email, cut in the middle to fit `room`; what else it goes by when it has
/// none.
fn rail_email(shown: &Shown, room: f32, window: &mut Window, cx: &App) -> SharedString {
    let Some(mail) = shown.who.email.as_deref() else {
        return shown.who.label().into();
    };
    let whole = masked_within(mail, usize::MAX);
    (SHORTEST_EMAIL..=whole.chars().count())
        .rev()
        .map(|letters| SharedString::from(masked_within(mail, letters)))
        .find(|email| email_width(email, window, cx) <= room)
        .unwrap_or_else(|| masked_within(mail, SHORTEST_EMAIL).into())
}

/// The start of a rail row: whose account it is, and which agent's.
fn rail_line(
    agent: &Agent,
    shown: &Shown,
    email: SharedString,
    compact: bool,
    cx: &App,
) -> Stateful<Div> {
    let t = Tokens::get(cx);
    div()
        .id(SharedString::from(format!(
            "rail-limits-{}",
            shown.key(agent.provider)
        )))
        .flex_none()
        .h(px(scaled(if compact { 26. } else { 29. }, cx)))
        .px(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .rounded(radius_2())
        .child(ui::mark(agent.provider, MARK, cx))
        .child(
            ui::text(email, TEXT_XS_H, FontWeight::NORMAL)
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text_primary),
        )
}

/// An account's session as a meter with its week's, thinner, under it. Its other limits and its
/// resets are left to the popover.
fn rail_metered(
    row: Stateful<Div>,
    view: &View,
    agent: &Agent,
    shown: &Shown,
    columns: &RailColumns,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let Some(meter) = RailMeter::of(shown, view.now) else {
        return row.into_any_element();
    };
    let key = shown.key(agent.provider);
    let used = |window: &UsageWindow| shown.reading(window, view.now).used();
    let says: Vec<String> = std::iter::once(shown.who.label())
        .chain(
            (shown.limits().into_iter())
                .map(|(name, window)| shown.reading(window, view.now).says(&name)),
        )
        .chain(count_resets(shown.resets_left()).map(|count| {
            let kinds = reset_kinds(shown);
            match kinds.is_empty() {
                true => count,
                false => format!("{count}: {kinds}"),
            }
        }))
        .collect();
    let rulers = div()
        .flex_none()
        .w(px(columns.meter))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(ticks(used(meter.main), t).w_full().h(px(METER)))
        .children((meter.week).map(|week| ticks(used(week), t).w_full().h(px(RAIL_WEEK))));
    let main = percent(used(meter.main), TEXT_2XS, FontWeight::MEDIUM, cx);
    let week = meter.week.map(|week| {
        let used = used(week);
        percent(used, TEXT_2XS, FontWeight::NORMAL, cx)
            .when(used.is_some_and(|used| used < 70.), |figure| {
                figure.text_color(t.text_tertiary)
            })
    });
    let figures = match (columns.both, week) {
        (true, Some(week)) => vec![main, week],
        // A lone limit's percent keeps to the row's end, under the others' last.
        (true, None) => vec![div(), main],
        (false, _) => vec![main],
    };
    let figures = (figures.into_iter()).map(|figure| cell(scaled(RAIL_PERCENT, cx), figure));
    let open_here = view.reveal.shown && view.reveal.opened.as_ref() == Some(&key);
    row.role(Role::Button)
        .aria_label(says.join(", "))
        .hover(|row| row.bg(t.surface_hover))
        .on_mouse_down(gpui_kit::MouseButton::Left, {
            let this = view.this.clone();
            move |_, _, cx| {
                let _ = this.update(cx, |bench, _| bench.accounts.limits.closing = open_here);
            }
        })
        .clicks(view.on(move |bench, _, cx| {
            if !std::mem::take(&mut bench.accounts.limits.closing) {
                opened_or_closed(bench, true, cx);
                bench.accounts.limits.opened = Some(key.clone());
            }
        }))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .child(rulers.mr(SPACE_2))
                .children(figures),
        )
        .test_support()
        .into_any_element()
}

/// Why an account has no meter, in a word or two at the end of its row.
struct RailState {
    words: SharedString,
    weight: FontWeight,
    ink: Hsla,
}

impl RailState {
    fn width(&self, window: &mut Window, cx: &App) -> f32 {
        f32::from(ui::text_width(
            &self.words,
            TEXT_2XS,
            self.weight,
            window,
            cx,
        ))
        .ceil()
    }
}

fn rail_state(shown: &Shown, cx: &App) -> RailState {
    let t = Tokens::get(cx);
    if shown.signed_out {
        return RailState {
            words: t!("Sign in").into(),
            weight: FontWeight::NORMAL,
            ink: t.text_secondary,
        };
    }
    let (weight, ink) = nothing_ink(shown, t);
    RailState {
        words: shown.nothing().into(),
        weight,
        ink,
    }
}

/// A rail row with no meter: whose account it is and why, and the way to sign in when that is it.
fn rail_other(
    row: Stateful<Div>,
    view: &View,
    agent: &Agent,
    shown: &Shown,
    state: RailState,
    cx: &App,
) -> AnyElement {
    let hover = Tokens::get(cx).surface_hover;
    let why = match shown.signed_out {
        true => t!("Signed out").to_owned(),
        false => (shown.no_limits_reason()).unwrap_or_else(|| state.words.to_string()),
    };
    let label = shown.who.label();
    row.aria_label(format!("{label}, {why}"))
        .child(
            ui::text(state.words, TEXT_2XS, state.weight)
                .flex_none()
                .text_color(state.ink)
                .when(shown.signed_out, |words| words.underline()),
        )
        .when(shown.signed_out, |row| {
            row.role(Role::Button)
                .hover(|row| row.bg(hover))
                .clicks(sign_in(view, agent.provider, shown))
        })
        .test_support()
        .into_any_element()
}

fn popover(
    bench: &Workbench,
    this: WeakEntity<Workbench>,
    dismiss: Dismiss,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let agents = agents(bench);
    let view = View {
        this,
        now: ui::time::now_ms(),
        reveal: &bench.accounts.limits,
        smart: bench.accounts.smart(),
        hidden: hidden(bench),
        dismiss,
    };
    let room = (window.viewport_size().height - px(AROUND)).max(px(160.));
    let opened = view.reveal.opened.as_deref().and_then(|key| {
        (agents.iter())
            .flat_map(|agent| agent.accounts.iter().map(move |shown| (agent, shown)))
            .find(|(agent, shown)| shown.has_limits() && shown.key(agent.provider) == key)
    });
    let page = match opened {
        Some((agent, shown)) => sheet(&view, &agents, agent, shown, room, window, cx),
        None => list(&view, &agents, room, window, cx),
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

/// A column's name, in spaced capitals.
fn caps(text: &'static str, cx: &App) -> Div {
    ui::text(text, TEXT_3XS, FontWeight::MEDIUM)
        .letter_spacing(0.08)
        .text_color(Tokens::get(cx).text_tertiary)
}

fn header(columns: &Columns, metered: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .h(px(HEAD))
        .px(px(SIDE))
        .flex()
        .items_center()
        .child(
            ui::text(t!("Plan limits"), TEXT_XS_H, FontWeight::SEMIBOLD)
                .flex_1()
                .min_w_0()
                .text_color(t.text_primary),
        )
        .when(metered, |header| {
            header
                .child(cell(columns.percent, caps(t!("USED"), cx)))
                .child(cell(columns.when, div()))
        })
}

/// Every account, and the way into each.
fn list(
    view: &View,
    agents: &[Agent],
    room: gpui_kit::Pixels,
    window: &mut Window,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx);
    let accounts = in_order(agents);
    let metered: Vec<_> = (accounts.iter().map(|(_, shown)| *shown))
        .filter(|shown| shown.has_limits())
        .collect();
    // Measured with the hidden ones too, so that opening the fold moves no meter.
    let columns = Columns::of(&metered, LimitLine::Listed, view.now, window, cx);
    let (folded, kept): (Vec<_>, Vec<_>) =
        (accounts.into_iter()).partition(|(agent, shown)| is_hidden(view.hidden, agent, shown));
    let fold = match (folded.len(), kept.len()) {
        (0, _) => Fold::Empty,
        (_, 0) => Fold::Everything,
        (count, above) => Fold::Some { count, above },
    };
    let unfolded = match fold {
        Fold::Empty => false,
        Fold::Everything => true,
        Fold::Some { .. } => view.reveal.unfolded,
    };
    let lot = match fold {
        Fold::Everything => Lot::AllHidden,
        _ => Lot::Folded,
    };
    let any_metered = (kept.iter())
        .chain(folded.iter().filter(|_| unfolded))
        .any(|(_, shown)| shown.has_limits());
    let row = |agent: &Agent, shown: &Shown, lot: Lot| match shown.has_limits() {
        true => account(view, agent, shown, lot, &columns, cx),
        false => other(view, agent, shown, lot, cx),
    };
    let list = div()
        .id("plan-limits-list")
        .track_scroll(&view.reveal.scroll)
        .max_h(room)
        .overflow_y_scroll()
        .px(px(6.))
        .pb(px(6.))
        .flex()
        .flex_col()
        .gap(px(1.))
        .children(
            kept.iter()
                .map(|(agent, shown)| row(agent, shown, Lot::Kept)),
        )
        .when(unfolded, |list| {
            list.child(match lot {
                Lot::AllHidden => ui::text(
                    t!("Every account is hidden. Point at one and click its eye to bring it back."),
                    TEXT_2XS_H,
                    FontWeight::NORMAL,
                )
                .flex_none()
                .whitespace_normal()
                .px(SPACE_2)
                .pt(px(2.))
                .pb(px(10.))
                .text_color(t.text_secondary),
                _ => div()
                    .flex_none()
                    .mx(px(-6.))
                    .my(px(5.))
                    .h(theme::border())
                    .bg(t.border),
            })
            .children(folded.iter().map(|(agent, shown)| row(agent, shown, lot)))
            .child(add_row(view, cx))
        });
    div()
        .flex()
        .flex_col()
        .child(header(&columns, any_metered, cx))
        .child(list)
        .child(footer(view, agents, fold, room, cx))
}

/// How many accounts the popover's fold holds.
#[derive(Clone, Copy)]
enum Fold {
    Empty,
    Some {
        count: usize,
        above: usize,
    },
    /// Every account there is, so they are listed with no fold to open.
    Everything,
}

/// Which part of the popover's list an account is in.
#[derive(Clone, Copy, PartialEq)]
enum Lot {
    Kept,
    Folded,
    AllHidden,
}

impl Lot {
    /// The ink of its account's name.
    fn ink(self, t: &Tokens) -> Hsla {
        match self {
            Self::Folded => t.text_secondary,
            _ => t.text_primary,
        }
    }
}

/// The right end of an account's row: its plan or its state, which gives way in place to the eye
/// that hides the account or brings it back.
#[derive(IntoElement)]
struct Corner {
    eye: IconButton,
    id: ElementId,
    /// The row's hover group.
    row: SharedString,
    tag: Option<AnyElement>,
    /// Whether the eye stands there with nothing pointing at the row.
    rests: bool,
}

impl RenderOnce for Corner {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = window
            .use_keyed_state(self.id, cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let keyed = focus.is_focused(window) && window.last_input_was_keyboard();
        let tag = self.tag.map(|tag| {
            div()
                .min_w_0()
                .flex()
                .when(keyed, |tag| tag.opacity(0.))
                .group_hover(self.row.clone(), |tag| tag.opacity(0.))
                .child(tag)
        });
        div()
            .relative()
            .flex_none()
            .min_w(px(17.))
            .h(px(16.))
            .flex()
            .items_center()
            .justify_end()
            .children(tag)
            .child(
                div()
                    .absolute()
                    .right(px(-5.))
                    .top(px(-3.))
                    .when(!keyed && !self.rests, |eye| eye.opacity(0.))
                    .group_hover(self.row, |eye| eye.opacity(1.))
                    .child(self.eye.track_focus(&focus))
                    .when(keyed, |eye| {
                        eye.child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(radius_2())
                                .border(theme::border())
                                .border_color(Tokens::get(cx).border_selected),
                        )
                    }),
            )
    }
}

fn corner(
    view: &View,
    agent: &Agent,
    shown: &Shown,
    lot: Lot,
    row: SharedString,
    tag: Option<AnyElement>,
) -> Corner {
    let key = shown.key(agent.provider);
    let account = shown.who.label();
    let (icon, tip, label) = match lot {
        Lot::Kept => (
            Icon::EyeOff,
            t!("Hide"),
            t!("Hide {account}", account = account),
        ),
        Lot::Folded | Lot::AllHidden => (
            Icon::Eye,
            t!("Show"),
            t!("Show {account}", account = account),
        ),
    };
    let id = |part: &str| ElementId::from(SharedString::from(format!("plan-limits-{part}-{key}")));
    Corner {
        rests: tag.is_none() && lot != Lot::Kept,
        id: id("eye-focus"),
        row,
        tag,
        eye: IconButton::new(id("eye"), icon, label)
            .width(22.)
            .height(22.)
            .glyph(12.)
            .quiet(false)
            .tip(tip)
            .tip_above()
            .on_click(view.on(move |bench, window, cx| hide_or_show(bench, &key, window, cx))),
    }
}

/// Whose account it is, beside the mark that says which agent's.
fn who(shown: &Shown, ink: Hsla, cx: &App) -> Div {
    crate::accounts::who_line(&shown.who, TEXT_XS_H, ink, cx).line_height(px(scaled(16., cx)))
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

/// A cell of `width`, its words against the right edge.
fn cell(width: f32, words: impl IntoElement) -> Div {
    div()
        .flex_none()
        .w(px(width))
        .flex()
        .justify_end()
        .child(words)
}

fn percent(used: Option<f64>, size: f32, weight: FontWeight, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let Some(used) = used else {
        return ui::text("–", size, FontWeight::NORMAL).text_color(t.icon_quiet);
    };
    ui::text(format!("{}%", used.round().min(100.)), size, weight).text_color(match used {
        used if used >= 70. => signal(used, t),
        _ => t.text_primary,
    })
}

/// How full a limit is, with nothing lit when that is not known.
fn ticks(used: Option<f64>, t: &Tokens) -> gpui_kit::Canvas<()> {
    let used = used.unwrap_or(0.);
    ui::ruler(
        used as f32 / 100.,
        1.5,
        signal(used, t),
        t.text_primary.opacity(0.10),
    )
}

fn meter(used: Option<f64>, t: &Tokens) -> impl IntoElement {
    ticks(used, t).flex_1().min_w_0().h(px(METER))
}

/// A limit's name as its model's name and how often it refills, as in " · week".
fn split_name(name: &str) -> (&str, &str) {
    name.split_at(name.rfind(" · ").unwrap_or(name.len()))
}

/// `model` cut in its middle to fit, keeping its last word, which tells it from its siblings.
fn cut_model(model: &str, mut fits: impl FnMut(&str) -> bool) -> String {
    let joint = |letter: char| matches!(letter, '-' | ' ' | '.');
    let (head, last) = model.split_at(model.rfind(['-', ' ']).map_or(0, |at| at + 1));
    let cut = |head: &str, last: &str| {
        let head = head.trim_end_matches(joint);
        (!head.is_empty()).then(|| format!("{head}…{last}"))
    };
    let mut longest = |text: &str, last: &str| {
        (text.char_indices().rev())
            .filter_map(|(at, _)| cut(text.split_at(at).0, last))
            .find(|short| fits(short))
    };
    longest(head, last)
        .or_else(|| longest(model, ""))
        .unwrap_or_else(|| "…".into())
}

/// The columns the popover's lines share, so that every meter is the same length and starts and
/// ends in the same places. Names, percents and times take what they need; the meter has the rest.
struct Columns {
    label: f32,
    /// The models whose names are too long to stand whole, with what they are cut to.
    cut: Vec<(String, String)>,
    percent: f32,
    when: f32,
}

impl Columns {
    fn of(accounts: &[&Shown], line: LimitLine, now: u64, window: &mut Window, cx: &App) -> Self {
        let (_, size) = line.sizes();
        let mut wide = |text: String, size, weight| {
            // Figures are tabular, so each is as wide as a nought.
            let text = text.replace(|letter: char| letter.is_ascii_digit(), "0");
            f32::from(ui::text_width(&text.into(), size, weight, window, cx)).ceil()
        };
        let percent = wide("100%".into(), size.max(TEXT_2XS), FontWeight::MEDIUM) + BEFORE_PERCENT;
        // Every line of a model leaves room for the longest ending, so all are cut alike.
        let names = || (accounts.iter()).flat_map(|shown| shown.limits().into_iter());
        let ending = (names())
            .map(|(name, _)| wide(split_name(&name).1.to_owned(), size, FontWeight::NORMAL))
            .fold(0., f32::max);
        let most = scaled(LABEL_MOST * size, cx);
        let mut cut: Vec<(String, String)> = Vec::new();
        let mut label = 0_f32;
        let mut when = wide("0h 00m".into(), size, FontWeight::NORMAL);
        for shown in accounts {
            for (name, limit) in shown.limits() {
                let (model, every) = split_name(&name);
                let room = most - if every.is_empty() { 0. } else { ending };
                let known = cut.iter().any(|(whole, _)| whole == model);
                if !known && wide(model.to_owned(), size, FontWeight::NORMAL) > room {
                    let short = cut_model(model, |text| {
                        wide(text.to_owned(), size, FontWeight::NORMAL) <= room
                    });
                    cut.push((model.to_owned(), short));
                }
                label = label.max(wide(shorten(&cut, &name), size, FontWeight::NORMAL));
                if let Reading::Used(_, Some(time)) | Reading::Old(time) = shown.reading(limit, now)
                {
                    when = when.max(wide(time, size, FontWeight::NORMAL));
                }
            }
            let resets = match line {
                LimitLine::Listed => count_resets(shown.resets_left()),
                LimitLine::Page => None,
            };
            label = label.max(resets.map_or(0., |count| wide(count, size, FontWeight::MEDIUM)));
        }
        let when = when + BEFORE_WHEN;
        let label = label.min(most) + AFTER_LABEL;
        let room = scaled(WIDTH, cx) - 2. * f32::from(theme::border()) - 2. * SIDE;
        let rest = room - percent - when;
        // Whole ticks, and half a pixel over so that rounding never costs a meter its last.
        let meter = ((rest - label - 0.5) / 4.).floor() * 4. + 0.5;
        Self {
            label: rest - meter,
            cut,
            percent,
            when,
        }
    }
}

/// `name` with its model as `cut` has it.
fn shorten(cut: &[(String, String)], name: &str) -> String {
    let (model, every) = split_name(name);
    match cut.iter().find(|(whole, _)| whole == model) {
        Some((_, short)) => format!("{short}{every}"),
        None => name.to_owned(),
    }
}

/// Where a limit's line is drawn, which sets how tall it stands.
#[derive(Clone, Copy)]
enum LimitLine {
    /// Under an account in the list.
    Listed,
    /// On the account's own page.
    Page,
}

impl LimitLine {
    /// The line's height and its text's size.
    fn sizes(self) -> (f32, f32) {
        match self {
            Self::Listed => (20., TEXT_3XS_H),
            Self::Page => (29., TEXT_2XS_H),
        }
    }
}

/// One limit on one line: its name, its meter, how much is used, and the time to its refill.
fn metered(
    id: String,
    name: String,
    window: &UsageWindow,
    shown: &Shown,
    now: u64,
    (line, columns): (LimitLine, &Columns),
    cx: &App,
) -> impl IntoElement {
    let t = Tokens::get(cx);
    let reading = shown.reading(window, now);
    let used = reading.used();
    let (height, size) = line.sizes();
    let ink = match line {
        LimitLine::Listed => t.text_secondary,
        LimitLine::Page => t.text_primary,
    };
    let quiet = |text: String| {
        ui::text(text, size, FontWeight::NORMAL)
            .text_color(t.text_tertiary)
            .into_any_element()
    };
    let says = reading.says_when(&name, window);
    let when = match reading {
        Reading::Used(_, time) => quiet(time.unwrap_or_default()),
        Reading::Refilling => ui::working(10., t.text_tertiary).into_any_element(),
        Reading::Old(age) => quiet(age),
    };
    div()
        .id(SharedString::from(id))
        .h(px(scaled(height, cx)))
        .flex()
        .items_center()
        .tooltip(ui::tooltip(says))
        .child(
            div()
                .flex_none()
                .w(px(columns.label))
                .pr(px(AFTER_LABEL))
                .child(
                    ui::text(shorten(&columns.cut, &name), size, FontWeight::NORMAL)
                        .whitespace_nowrap()
                        .text_color(ink),
                ),
        )
        .child(meter(used, t))
        .child(cell(
            columns.percent,
            percent(used, size.max(TEXT_2XS), FontWeight::MEDIUM, cx),
        ))
        .child(cell(columns.when, when))
}

/// The kinds of reset the account holds, as "Weekly ×1 · Fable ×1".
fn reset_kinds(shown: &Shown) -> String {
    let resets = shown.resets();
    let kinds: Vec<String> = (resets.iter())
        .filter_map(|kind| {
            let name = short_kind(kind)?;
            Some(match resets.len() {
                1 => name.to_owned(),
                _ => format!("{name} ×{}", kind.left),
            })
        })
        .collect();
    kinds.join(" · ")
}

/// How many resets the account holds, of which kinds, and the last day of the first to run out.
fn resets_left(id: String, label: f32, shown: &Shown, now: u64, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    let resets = shown.resets();
    let left = shown.resets_left();
    let count = count_resets(left)?;
    let first = resets.iter().filter_map(|kind| kind.use_by).min();
    let until = first.zip(day(first)).map(|(use_by, day)| {
        ui::text(t!("until {day}", day = day), TEXT_3XS_H, FontWeight::NORMAL)
            .flex_none()
            .pl(SPACE_2)
            .text_color(expiry_ink(use_by, now, t))
            .id(SharedString::from(id))
            .tooltip(ui::tooltip(match left {
                1 => t!("Last day to use it"),
                _ => t!("Last day to use the first of them"),
            }))
    });
    Some(
        div()
            .h(px(scaled(20., cx)))
            .flex()
            .items_center()
            .child(
                ui::text(count, TEXT_3XS_H, FontWeight::MEDIUM)
                    .flex_none()
                    .min_w(px(label))
                    .text_color(t.text_primary),
            )
            .child(
                ui::text(reset_kinds(shown), TEXT_3XS_H, FontWeight::NORMAL)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_secondary),
            )
            .children(until),
    )
}

/// An account's row: whose it is over a meter for each limit and the resets it holds. Pressing it
/// turns the popover to the account.
fn account(
    view: &View,
    agent: &Agent,
    shown: &Shown,
    lot: Lot,
    columns: &Columns,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let key = shown.key(agent.provider);
    let id = |part: &str| format!("plan-limits-{part}-{key}");
    let group = SharedString::from(id("row"));
    let name = div()
        .id(SharedString::from(id("who")))
        .min_w_0()
        .child(who(shown, lot.ink(t), cx))
        .tooltip(ui::tooltip(shown.who.label()));
    let head = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .flex_none()
                .child(mark(agent, shown, MARK, Some(group.clone()), cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(name)
                .child(
                    ui::icon(Icon::Chevron, 10.)
                        .flex_none()
                        .text_color(t.text_tertiary),
                ),
        )
        .child(corner(
            view,
            agent,
            shown,
            lot,
            group.clone(),
            tier_pill(shown, cx).map(IntoElement::into_any_element),
        ));
    let limits = shown
        .limits()
        .into_iter()
        .enumerate()
        .map(|(at, (name, window))| {
            metered(
                id(&format!("limit-{at}")),
                name,
                window,
                shown,
                view.now,
                (LimitLine::Listed, columns),
                cx,
            )
        });
    let limits = div()
        .flex()
        .flex_col()
        .children(limits)
        .children(resets_left(
            id("resets-until"),
            columns.label,
            shown,
            view.now,
            cx,
        ));
    let open = {
        let key = key.clone();
        view.set(move |reveal: &mut Reveal| {
            reveal.opened = Some(key.clone());
            reveal.turned = Some(TURN);
        })
    };
    div()
        .id(group.clone())
        .role(Role::Button)
        .aria_label(shown.who.label())
        .test_support()
        .group(group)
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(3.))
        .p(SPACE_2)
        .rounded(radius_2())
        .hover(|row| row.bg(t.surface_hover))
        .clicks(open)
        .child(head)
        .child(limits)
        .into_any_element()
}

/// The plan an account is on, as its provider names it, unless its name already says so.
fn tier_pill(shown: &Shown, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    let tier = shown.tier()?;
    (shown.who.name.as_deref() != Some(tier)).then(|| {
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
    })
}

/// One account's own page: every limit it has, over its resets.
fn sheet(
    view: &View,
    agents: &[Agent],
    agent: &Agent,
    shown: &Shown,
    room: gpui_kit::Pixels,
    window: &mut Window,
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
        .child(refresh_button("refresh-limits", view, agents, cx));
    div().flex().flex_col().child(head).child(
        div()
            .id("plan-limits-sheet")
            .max_h(room)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(identity(view, agent, shown, cx))
            .child(limits(view, shown, window, cx))
            .children(resets(view, agent, shown, cx)),
    )
}

/// Whose page it is, on which plan, and whether new chats start there.
fn identity(view: &View, agent: &Agent, shown: &Shown, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let title = (shown.who.name.clone())
        .or_else(|| shown.who.masked_email())
        .unwrap_or_else(|| shown.who.label());
    let mail = (shown.who.email.as_deref()).filter(|_| shown.who.name.is_some());
    let tier = tier_pill(shown, cx);
    // Without a name the address is the title and needs the whole line, so the plan goes under it.
    let (beside, under) = match mail {
        Some(_) => (tier, None),
        None => (None, tier),
    };
    let who = div()
        .id("plan-limits-who")
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(if under.is_some() { 3. } else { 1. }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(
                    ui::text(title, TEXT_SM, FontWeight::SEMIBOLD)
                        .min_w_0()
                        .truncate()
                        .line_height(px(scaled(18., cx)))
                        .text_color(t.text_primary),
                )
                .children(beside),
        )
        .children(under.map(|tier| div().flex().child(tier)))
        .children(mail.map(|mail| {
            crate::accounts::masked_email(mail, TEXT_2XS_H)
                .line_height(px(scaled(15., cx)))
                .text_color(t.text_secondary)
        }))
        .tooltip(ui::tooltip(shown.who.label()));
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(SIDE))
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

/// Every limit the account has, a line each.
fn limits(view: &View, shown: &Shown, window: &mut Window, cx: &App) -> Div {
    let columns = Columns::of(&[shown], LimitLine::Page, view.now, window, cx);
    div()
        .flex_none()
        .px(px(SIDE))
        .pt(px(12.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .child(div().pb(px(3.)).child(caps(t!("LIMITS"), cx)))
        .children(
            (shown.limits().into_iter())
                .enumerate()
                .map(|(at, (name, window))| {
                    let id = format!("plan-limit-{at}");
                    metered(
                        id,
                        name,
                        window,
                        shown,
                        view.now,
                        (LimitLine::Page, &columns),
                        cx,
                    )
                }),
        )
}

fn footer(view: &View, agents: &[Agent], fold: Fold, room: gpui_kit::Pixels, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let words = |id: &'static str| {
        div()
            .id(id)
            .role(Role::Button)
            .test_support()
            .h(px(24.))
            .flex()
            .items_center()
            .text_color(t.text_tertiary)
            .hover(|words| words.text_color(t.text_primary))
    };
    let start = match fold {
        Fold::Everything => None,
        Fold::Empty => Some(
            words("plan-limits-add")
                .gap(px(5.))
                .aria_label(t!("Add an account"))
                .clicks(add_account(view))
                .child(ui::icon(Icon::Plus, 10.))
                .child(ui::text(
                    t!("Add an account"),
                    TEXT_2XS_H,
                    FontWeight::NORMAL,
                )),
        ),
        Fold::Some { count, above } => {
            let label = t!("{count} hidden", count = count);
            let open = view.reveal.unfolded;
            let chevron = motion::animated(
                "plan-limits-hidden-chevron",
                if open { -motion::fold_angle(true) } else { 0. },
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
            );
            Some(
                words("plan-limits-hidden")
                    .gap(px(3.))
                    .aria_label(label.clone())
                    .aria_expanded(open)
                    .when_some(view.reveal.fold.as_ref(), |words, focus| {
                        words.track_focus(&focus.clone().tab_index(0).tab_stop(true))
                    })
                    .clicks(view.set(move |reveal| {
                        reveal.unfolded = !reveal.unfolded;
                        if reveal.unfolded {
                            bring_fold_up(&reveal.scroll, above, room);
                        }
                    }))
                    .child(ui::text(label, TEXT_2XS_H, FontWeight::NORMAL))
                    .child(chevron),
            )
        }
    };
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
        .children(start)
        .child(div().flex_1())
        .child(refresh_button("refresh-limits", view, agents, cx))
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

/// Scrolls the list so that the fold opening under its first `above` rows starts a third of the
/// way down it, when the list is too long to show whole.
fn bring_fold_up(scroll: &ScrollHandle, above: usize, room: gpui_kit::Pixels) {
    let Some(last) = above
        .checked_sub(1)
        .and_then(|at| scroll.bounds_for_item(at))
    else {
        return;
    };
    let fold = last.bottom() - scroll.bounds().top();
    let mut offset = scroll.offset();
    // Drawing the list holds this to how far it can scroll.
    offset.y = offset.y.min((room / 3. - fold).min(px(0.)));
    scroll.set_offset(offset);
}

fn small_button(id: &'static str, icon: Icon, label: String) -> IconButton {
    IconButton::new(id, icon, label)
        .width(22.)
        .height(22.)
        .glyph(12.)
}

fn refresh_button(id: &'static str, view: &View, agents: &[Agent], cx: &App) -> AnyElement {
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
    small_button(id, Icon::Refresh, t!("Refresh plan limits").into())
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

/// How the reason an account has no limits to draw is set.
fn nothing_ink(shown: &Shown, t: &Tokens) -> (FontWeight, Hsla) {
    match shown.is_subscription_inactive() {
        true => (FontWeight::MEDIUM, t.warn),
        false => (FontWeight::NORMAL, t.text_tertiary),
    }
}

/// An account with no limits to draw: why, and the way to sign in when that is it.
fn other(view: &View, agent: &Agent, shown: &Shown, lot: Lot, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let key = shown.key(agent.provider);
    let group = SharedString::from(format!("plan-limits-row-{key}"));
    let state = |text: String, weight, ink| {
        ui::text(text, TEXT_3XS_H, weight)
            .flex_none()
            .text_color(ink)
    };
    let (why, weight, ink) = match shown.signed_out {
        true => (
            t!("Signed out").to_owned(),
            FontWeight::NORMAL,
            t.text_tertiary,
        ),
        false => {
            let (weight, ink) = nothing_ink(shown, t);
            (shown.nothing(), weight, ink)
        }
    };
    let name = div()
        .id(SharedString::from(format!("plan-limits-who-{key}")))
        .flex_1()
        .min_w_0()
        .child(who(shown, lot.ink(t), cx))
        .when_some(
            shown.no_limits_reason().filter(|_| !shown.signed_out),
            |name, reason| name.tooltip(ui::tooltip(reason)),
        );
    one_line(group.to_string())
        .aria_label(format!("{}, {why}", shown.who.label()))
        .test_support()
        .group(group.clone())
        .hover(|row| row.bg(t.surface_hover))
        .child(mark(agent, shown, MARK, None, cx))
        .child(name)
        .when(shown.signed_out, |row| {
            row.role(Role::Button)
                .clicks(sign_in(view, agent.provider, shown))
                .child(
                    state(t!("Sign in").into(), FontWeight::NORMAL, t.text_secondary).underline(),
                )
        })
        .child(corner(
            view,
            agent,
            shown,
            lot,
            group,
            Some(state(why, weight, ink).into_any_element()),
        ))
        .into_any_element()
}

/// Opens the settings that add an account.
fn add_account<E>(view: &View) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    view.leaving(|bench, window, cx| {
        bench.open_settings(crate::settings::Page::Agents, window, cx);
    })
}

fn add_row(view: &View, cx: &App) -> Stateful<Div> {
    let t = Tokens::get(cx);
    one_line("plan-limits-add".into())
        .text_color(t.text_tertiary)
        .hover(|row| row.bg(t.surface_hover).text_color(t.text_primary))
        .clicks(add_account(view))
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

/// The hour a limit refills by the person's clock.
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
        .px(px(SIDE))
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

/// A reset kind as the person says it: Weekly or Fable. None for Codex's, which has no kinds.
fn short_kind(kind: &ResetKind) -> Option<&str> {
    match kind.label.strip_suffix(" reset") {
        Some("5-hour") => Some(t!("Session")),
        Some(short) => Some(short),
        None => (kind.label != "Reset").then_some(&kind.label),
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
    let after = match (kind.left, short_kind(kind)) {
        (1, Some(kind)) => t!("No {kind} resets will be left.", kind = kind.to_lowercase()),
        (1, None) => t!("No resets will be left.").to_owned(),
        (left, _) => t!("{count} will be left.", count = left - 1),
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

fn reset_frame(cx: &App) -> Div {
    div()
        .h(px(scaled(32., cx)))
        .flex()
        .items_center()
        .gap(SPACE_2)
}

fn reset_row(view: &View, agent: &Agent, shown: &Shown, kind: &ResetKind, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let key = reset_key(shown, kind);
    let reveal = view.reveal;
    let pending = (reveal.pending.as_ref()).filter(|pending| pending.reset.key == key);
    let busy = (reveal.resetting.as_ref()).filter(|reset| reset.key == key);
    let taken = reveal.pending.is_some() || reveal.resetting.is_some();
    let title = match short_kind(kind) {
        Some(kind) => t!("{kind} reset", kind = kind),
        None => t!("Limit reset").to_owned(),
    };
    let quiet = |text: String| {
        ui::text(text, TEXT_3XS_H, FontWeight::NORMAL)
            .flex_none()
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
                done: match &what {
                    Some(what) => t!("{what} is back to 0%", what = capitalized(what)),
                    None => t!("Every used-up limit is back to 0%").to_owned(),
                },
            };
            let spend = Spend {
                launcher: (shown.usage).map_or_else(String::new, |usage| usage.launcher.clone()),
                kind: kind.id.clone(),
                account: shown.who.label(),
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
    reset_frame(cx)
        .child(
            ui::text(title, TEXT_2XS_H, FontWeight::MEDIUM)
                .flex_none()
                .text_color(t.text_primary),
        )
        .child(about.flex_1().min_w_0().overflow_hidden())
        .child(div().flex_none().child(action))
}

fn done_row(done: &Resetting, cx: &App) -> Div {
    let t = Tokens::get(cx);
    reset_frame(cx)
        .child(ui::icon(Icon::Check, 12.).text_color(t.live))
        .child(
            ui::text(done.done.clone(), TEXT_2XS_H, FontWeight::NORMAL)
                .text_color(t.text_secondary),
        )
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
        *self.button_drawn.get_mut() = false;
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
    /// Whether the rail is up and its last draw held the button. On an SSH host the rail draws
    /// something else, and a peeking rail draws it with the rail kept closed.
    pub(crate) fn limits_shown(&self) -> bool {
        (self.rails.tab_open || self.rails.peeking == Some(Rail::Agents))
            && self.accounts.limits.button_drawn.get()
    }

    /// Notes that the popover went with its button, which it never hears itself.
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
        let button = bounds_of("plan-limits-button", window)
            .expect("button drawn")
            .center();
        let outside = [point(px(600.), px(300.)), point(px(100.), px(100.)), button];
        for at in outside {
            click(button, window);
            assert!(shown(window), "opens before {at:?}");
            click(button - point(px(20.), px(60.)), window);
            assert!(shown(window), "stays open on a press inside");
            click(at, window);
            assert!(!shown(window), "closes on {at:?}");
        }
        click(button, window);
        window.simulate_keystrokes("escape");
        settle(window);
        assert!(!shown(window), "closes on Escape");
    }
}
