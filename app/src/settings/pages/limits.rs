//! When Sikemux and its agents may reach the person, how much agents may use, and what they may
//! send on the person's behalf. One policy for every project on this host.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, IntoElement, ParentElement, Styled, Window,
};
use sikemux_calls::call;
use sikemux_view::attention::{AttentionPolicy, OutboundBudgetRule, OutboundScope, OverflowMode};
use sikemux_view::prefs::PreferenceChange;

use crate::core::Target;
use crate::icons::Icon;
use crate::playbook::{clickable_pill, quiet_word_pill};
use crate::settings::index::Page::Notifications;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows::{self, Choice};
use crate::theme::{self, Tokens, SPACE_1, TEXT_XS};
use crate::toast;
use crate::ui;
use crate::ui::numbers::{dollars, money};
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        Notifications,
        "Notifications",
        "notification notify alert badge dock permission finished",
    ),
    row(
        Notifications,
        "Notifications",
        "An agent needs you",
        "notify when an agent needs you notification alert badge dock question permission finished turn",
    ),
    row(
        Notifications,
        "Notifications",
        "A goal makes progress",
        "notify when a goal moves notification goal steps slice landed finished eta slipped progress",
    ),
    row(
        Notifications,
        "Notifications",
        "Test notification",
        "notification sound permission send try",
    ),
    section(
        Notifications,
        "Reaching you",
        "attention quiet hours question batches decks daily cap small choices always ring",
    ),
    row(
        Notifications,
        "Reaching you",
        "Quiet hours",
        "quiet hours night asks wait until morning do not disturb",
    ),
    row(
        Notifications,
        "Reaching you",
        "Question batches",
        "decision decks batches small choices wait times",
    ),
    row(
        Notifications,
        "Reaching you",
        "Small choices a day",
        "daily cap taste asks roll over limit",
    ),
    row(
        Notifications,
        "Reaching you",
        "Always ring for",
        "always rings access actions money over limit immediate",
    ),
    section(
        Notifications,
        "What agents may use",
        "agent limits workers spending budget cost freeze pause stop",
    ),
    row(
        Notifications,
        "What agents may use",
        "Workers at once",
        "workers at once parallel agents running cap wait in line swarm",
    ),
    row(
        Notifications,
        "What agents may use",
        "Pause at",
        "pause at spend limit dollars budget cost money freeze stop swarm",
    ),
    section(
        Notifications,
        "What agents may send",
        "outbound limits email slack discord stable releases digest reject plan limits",
    ),
    row(
        Notifications,
        "What agents may send",
        "Limit what agents send",
        "outbound limits enabled host-wide external sends caps",
    ),
];

/// How many agents may work at once; 0 lets the host size it.
const WORKERS: [u32; 11] = [0, 1, 2, 3, 4, 6, 8, 12, 16, 24, 32];

/// What agents may spend before every one of them stops.
const PAUSE_AT: [f64; 7] = [25., 50., 100., 200., 500., 1000., 2000.];

/// What agents may use, as the page offers it.
pub struct Fields {
    workers: Choice,
    pause: Choice,
    /// The limits the dropdowns show, which another window or an agent may change.
    shown: (u32, Option<f64>),
}

fn chosen(bench: &Workbench) -> (u32, Option<f64>) {
    let preferences = bench.preferences();
    (
        preferences.swarm_max_workers,
        preferences.swarm_spend_limit_usd,
    )
}

pub fn stale(fields: &Fields, bench: &Workbench) -> bool {
    fields.shown != chosen(bench)
}

/// The place of `current` in `offered`, which gains it in order when it is none of them.
fn place<T: Copy + PartialOrd>(offered: &mut Vec<T>, current: T) -> usize {
    let at = offered.partition_point(|value| *value < current);
    if offered.get(at) != Some(&current) {
        offered.insert(at, current);
    }
    at
}

pub fn make(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let shown @ (workers, limit) = chosen(bench);
    let mut offered = WORKERS.to_vec();
    let at = place(&mut offered, workers);
    let labels = (offered.iter())
        .map(|workers| match workers {
            0 => t!("Automatic").to_owned(),
            workers => workers.to_string(),
        })
        .collect();
    let workers = Choice::new(
        labels,
        at,
        move |bench, at, _| {
            if let Some(&workers) = offered.get(at) {
                crate::settings::set(bench, PreferenceChange::SwarmMaxWorkers(workers));
            }
        },
        window,
        cx,
    );

    let mut offered = PAUSE_AT.to_vec();
    let at = limit.map_or(0, |limit| place(&mut offered, limit) + 1);
    let labels = std::iter::once(t!("Off").to_owned())
        .chain(offered.iter().map(|limit| dollars(*limit)))
        .collect();
    let pause = Choice::new(
        labels,
        at,
        move |bench, at, _| {
            let limit = at.checked_sub(1).and_then(|at| offered.get(at)).copied();
            crate::settings::set(bench, PreferenceChange::SwarmSpendLimitUsd(limit));
        },
        window,
        cx,
    );
    super::change_pages(bench, cx, |pages, _| {
        pages.limits = Some(Fields {
            workers,
            pause,
            shown,
        })
    });
}

fn policy(bench: &Workbench) -> AttentionPolicy {
    bench
        .this_view()
        .and_then(|view| view.attention.as_ref())
        .map(|snap| snap.policy.clone())
        .unwrap_or_default()
}

/// Saves `policy` on this host, and says `saved` once the core keeps it.
fn save(this: &Entity<Workbench>, policy: AttentionPolicy, saved: String, cx: &mut App) {
    this.update(cx, |bench, cx: &mut Context<Workbench>| {
        let asked = Target::here(&bench.asks).request_typed::<call::SetAttentionPolicy>(policy);
        bench.report(
            asked,
            t!("Notification limits were not saved"),
            move |bench, _, cx| {
                bench.notify(toast::success(saved), cx);
                bench.parts.redraw_stage(cx);
            },
            cx,
        );
    });
}

fn clock(mins: u16) -> String {
    let mins = mins % (24 * 60);
    format!("{:02}:{:02}", mins / 60, mins % 60)
}

/// The choice after `current` in `choices`, wrapping around; the first when it is none of them.
fn next<T: Copy + PartialEq>(current: T, choices: &[T]) -> T {
    let at = choices.iter().position(|choice| *choice == current);
    let next = at.map_or(0, |at| (at + 1) % choices.len());
    choices.get(next).copied().unwrap_or(current)
}

fn controls(parts: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .children(parts)
        .into_any_element()
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let policy = policy(bench);
    vec![
        notifications(bench, lit, this, cx),
        reaching_you(&policy, lit, this, cx),
        agent_use(bench, pages.limits.as_ref(), lit, cx),
        outbound(&policy, lit, this, cx),
    ]
}

/// Whether Sikemux says when an agent needs the person, and a test of it.
fn notifications(
    bench: &Workbench,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let preferences = bench.preferences();
    let mac = cfg!(target_os = "macos");
    let body = div()
        .child(rows::row(
            t!("An agent needs you"),
            Some(t!("A question, a permission or a finished turn.")),
            rows::switch(
                "agent-notifications",
                PreferenceChange::AgentNotifications,
                preferences.agent_notifications,
                this,
            ),
            cx,
        ))
        .child(rows::row(
            t!("A goal makes progress"),
            Some(t!(
                "Updates from a longer job your agents work through in steps."
            )),
            rows::switch(
                "goal-notifications",
                PreferenceChange::GoalNotifications,
                preferences.goal_notifications,
                this,
            ),
            cx,
        ))
        .children(mac.then(|| super::agents::notch_sound(bench, this, cx)))
        .children(mac.then(|| super::agents::notch_nav(bench, this, cx)))
        .child(rows::row(
            t!("Test notification"),
            None,
            {
                let this = this.clone();
                ui::Button::new("notification-test", t!("Send"), ui::Variant::Outline).on_click(
                    move |_, _, cx| this.update(cx, |_, cx| crate::notifications::test(cx)),
                )
            },
            cx,
        ));
    rows::section(
        n!("Notifications"),
        None,
        None,
        lit("Notifications"),
        body,
        cx,
    )
}

/// Quiet hours, the times small choices wait for, how many a day, and what always rings.
fn reaching_you(
    policy: &AttentionPolicy,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let time_pill =
        |id: &'static str, at: u16, choices: &'static [u16], said: fn(String) -> String| {
            let (this, policy) = (this.clone(), policy.clone());
            let set: fn(&mut AttentionPolicy, u16) = match id {
                "limits-quiet-start" => |policy, at| policy.quiet_hours_start_min = at,
                "limits-quiet-end" => |policy, at| policy.quiet_hours_end_min = at,
                "limits-batch-morning" => |policy, at| set_batch(policy, 0, at),
                _ => |policy, at| set_batch(policy, 1, at),
            };
            clickable_pill(
                id,
                clock(at),
                true,
                move |_, cx| {
                    let mut changed = policy.clone();
                    let at = next(at, choices);
                    set(&mut changed, at);
                    save(&this, changed, said(clock(at)), cx);
                },
                cx,
            )
        };

    let quiet_switch = {
        let (this, policy) = (this.clone(), policy.clone());
        gpui_kit::component::switch::Switch::new("limits-quiet-on")
            .checked(policy.quiet_hours_enabled)
            .on_change(move |on, _, cx| {
                let mut changed = policy.clone();
                changed.quiet_hours_enabled = *on;
                let said = match *on {
                    true => t!("Quiet hours on"),
                    false => t!("Quiet hours paused"),
                };
                save(&this, changed, said.to_owned(), cx);
            })
    };
    let quiet = rows::row(
        t!("Quiet hours"),
        Some(t!("Asks wait until morning.")),
        controls([
            time_pill(
                "limits-quiet-start",
                policy.quiet_hours_start_min,
                &[1380, 1320, 0],
                |time| t!("Quiet hours start at {time}", time = time),
            ),
            quiet_word_pill(t!("to"), cx),
            time_pill(
                "limits-quiet-end",
                policy.quiet_hours_end_min,
                &[510, 450, 570, 360],
                |time| t!("Quiet hours end at {time}", time = time),
            ),
            div().pl(SPACE_1).child(quiet_switch).into_any_element(),
        ]),
        cx,
    );

    let batches = &policy.deck_windows_min;
    let morning = batches.first().copied().unwrap_or(630);
    let evening = batches.get(1).copied().unwrap_or(1050);
    let batches = rows::row(
        t!("Question batches"),
        Some(t!("Small choices wait for these times.")),
        controls([
            time_pill("limits-batch-morning", morning, &[630, 570, 690], |time| {
                t!("Morning batch at {time}", time = time)
            }),
            time_pill(
                "limits-batch-evening",
                evening,
                &[1050, 990, 1110],
                |time| t!("Evening batch at {time}", time = time),
            ),
        ]),
        cx,
    );

    let cap = policy.daily_taste_cap;
    let daily = rows::row(
        t!("Small choices a day"),
        Some(t!("The rest roll over.")),
        {
            let (this, policy) = (this.clone(), policy.clone());
            clickable_pill(
                "limits-daily",
                cap.to_string(),
                true,
                move |_, cx| {
                    let mut changed = policy.clone();
                    changed.daily_taste_cap = next(cap, &[12, 8, 16, 20]);
                    let count = changed.daily_taste_cap;
                    save(
                        &this,
                        changed,
                        t!("{count} small choices a day", count = count),
                        cx,
                    );
                },
                cx,
            )
        },
        cx,
    );

    let t = Tokens::get(cx);
    let chips = [t!("Access"), t!("Actions"), t!("Money"), t!("Over limit")].map(|label| {
        div()
            .h(px(24.))
            .px(px(8.))
            .flex()
            .flex_none()
            .items_center()
            .rounded(theme::radius_2())
            .bg(t.surface_hover.opacity(0.75))
            .border(theme::border())
            .border_color(t.line_soft)
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_secondary)
            .child(label)
            .into_any_element()
    });
    let always = rows::row(
        t!("Always ring for"),
        Some(t!("These never wait for a batch or quiet hours.")),
        controls(chips),
        cx,
    );

    rows::section(
        n!("Reaching you"),
        None,
        None,
        lit("Reaching you"),
        div().child(quiet).child(batches).child(daily).child(always),
        cx,
    )
}

/// How many agents may work at once, and what they may spend before they all stop.
fn agent_use(
    bench: &Workbench,
    fields: Option<&Fields>,
    lit: &dyn Fn(&str) -> bool,
    cx: &App,
) -> AnyElement {
    let spent = (bench.this_view())
        .and_then(|view| view.swarm_safety.as_ref())
        .map_or(0., |safety| safety.session_spend_usd);
    let pause = t!(
        "Once agents here spend this much, every agent on every host stops. {spent} since Sikemux last started.",
        spent = money(spent)
    );
    rows::section(
        n!("What agents may use"),
        None,
        None,
        lit("What agents may use"),
        div()
            .child(rows::row(
                t!("Workers at once"),
                Some(t!("The rest wait in line.")),
                div().children(fields.map(|fields| fields.workers.view())),
                cx,
            ))
            .child(rows::row_with(
                None,
                t!("Pause at"),
                Some(pause.into()),
                div().children(fields.map(|fields| fields.pause.view())),
                cx,
            )),
        cx,
    )
}

fn set_batch(policy: &mut AttentionPolicy, at: usize, minutes: u16) {
    let windows = &mut policy.deck_windows_min;
    if windows.len() < 2 {
        let morning = windows.first().copied().unwrap_or(630);
        *windows = vec![morning, windows.get(1).copied().unwrap_or(1050)];
    }
    if let Some(slot) = windows.get_mut(at) {
        *slot = minutes;
    }
}

struct Channel {
    id: &'static str,
    fallback_id: &'static str,
    scope: OutboundScope,
    target_pattern: &'static str,
    icon: Icon,
    name: &'static str,
    hint: Option<&'static str>,
    presets: &'static [(u32, u64)],
}

const CHANNELS: [Channel; 4] = [
    Channel {
        id: "channel:email",
        fallback_id: "default:recipient",
        scope: OutboundScope::Recipient,
        target_pattern: "email:*",
        icon: Icon::Gmail,
        name: n!("Email"),
        hint: Some(n!("To one contact.")),
        presets: &[(5, 86_400), (2, 86_400), (10, 86_400), (1, 86_400)],
    },
    Channel {
        id: "channel:slack",
        fallback_id: "default:channel",
        scope: OutboundScope::Channel,
        target_pattern: "slack:*",
        icon: Icon::Slack,
        name: n!("Slack"),
        hint: Some(n!("In one channel.")),
        presets: &[(20, 86_400), (5, 3600), (10, 3600), (50, 86_400)],
    },
    Channel {
        id: "channel:discord",
        fallback_id: "default:channel",
        scope: OutboundScope::Channel,
        target_pattern: "discord:*",
        icon: Icon::Discord,
        name: n!("Discord"),
        hint: Some(n!("In one channel.")),
        presets: &[(20, 86_400), (5, 3600), (10, 3600), (50, 86_400)],
    },
    Channel {
        id: "default:release",
        fallback_id: "default:release",
        scope: OutboundScope::Release,
        target_pattern: "*",
        icon: Icon::Shield,
        name: n!("Stable releases"),
        hint: None,
        presets: &[(1, 72 * 3600), (1, 48 * 3600), (1, 24 * 3600)],
    },
];

fn rate(max_sends: u32, window_secs: u64) -> String {
    match window_secs {
        3600 => t!("{count} an hour", count = max_sends),
        86_400 => t!("{count} a day", count = max_sends),
        secs if secs.is_multiple_of(3600) => {
            t!(
                "{count} in {hours} h",
                count = max_sends,
                hours = secs / 3600
            )
        }
        secs => t!("{count} / {secs} s", count = max_sends, secs = secs),
    }
}

fn overflow(mode: OverflowMode) -> &'static str {
    match mode {
        OverflowMode::BundleIntoDigest => t!("digest"),
        OverflowMode::RejectWithBackoff => t!("reject"),
        OverflowMode::HoldForPersonCall | OverflowMode::Unknown => t!("ask me"),
    }
}

/// The channel's own rule, else the rule its kind falls back to, else its first preset.
fn rule_of(policy: &AttentionPolicy, channel: &Channel) -> OutboundBudgetRule {
    let rules = &policy.outbound_rules;
    if let Some(rule) = rules.iter().find(|rule| rule.id == channel.id) {
        return rule.clone();
    }
    if let Some(rule) = rules.iter().find(|rule| rule.id == channel.fallback_id) {
        return OutboundBudgetRule {
            id: channel.id.to_owned(),
            scope: channel.scope,
            target_pattern: channel.target_pattern.to_owned(),
            ..rule.clone()
        };
    }
    let (max_sends, window_secs) = channel.presets.first().copied().unwrap_or((1, 86_400));
    OutboundBudgetRule {
        id: channel.id.to_owned(),
        scope: channel.scope,
        target_pattern: channel.target_pattern.to_owned(),
        max_sends,
        window_secs,
        bundle_window_secs: (channel.scope == OutboundScope::Channel).then_some(30 * 60),
        release_cooldown_secs: (channel.scope == OutboundScope::Release).then_some(window_secs),
        overflow: OverflowMode::HoldForPersonCall,
    }
}

fn with_rule(policy: &AttentionPolicy, rule: OutboundBudgetRule) -> AttentionPolicy {
    let mut changed = policy.clone();
    match changed
        .outbound_rules
        .iter_mut()
        .find(|kept| kept.id == rule.id)
    {
        Some(kept) => *kept = rule,
        None => changed.outbound_rules.push(rule),
    }
    changed
}

/// Whether agents' sends are limited, and how much each channel may take before it asks.
fn outbound(
    policy: &AttentionPolicy,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let on = policy.outbound_budget_enabled;
    let limited = {
        let (this, policy) = (this.clone(), policy.clone());
        gpui_kit::component::switch::Switch::new("limits-outbound-on")
            .checked(on)
            .on_change(move |on, _, cx| {
                let mut changed = policy.clone();
                changed.outbound_budget_enabled = *on;
                let said = match *on {
                    true => t!("Send limits on"),
                    false => t!("Send limits paused"),
                };
                save(&this, changed, said.to_owned(), cx);
            })
    };
    let master = rows::row(
        t!("Limit what agents send"),
        Some(t!("Applies to every project on this host.")),
        limited,
        cx,
    );
    let t = Tokens::get(cx);
    let channels = CHANNELS.iter().enumerate().map(|(at, channel)| {
        let rule = rule_of(policy, channel);
        let rate_pill = {
            let (this, policy, rule) = (this.clone(), policy.clone(), rule.clone());
            let presets = channel.presets;
            clickable_pill(
                gpui_kit::SharedString::from(format!("limits-rate-{at}")),
                rate(rule.max_sends, rule.window_secs),
                false,
                move |_, cx| {
                    let (max_sends, window_secs) =
                        next((rule.max_sends, rule.window_secs), presets);
                    let changed = OutboundBudgetRule {
                        max_sends,
                        window_secs,
                        release_cooldown_secs: match rule.scope {
                            OutboundScope::Release => Some(window_secs),
                            _ => rule.release_cooldown_secs,
                        },
                        ..rule.clone()
                    };
                    let said = t!("Set to {rate}", rate = rate(max_sends, window_secs));
                    save(&this, with_rule(&policy, changed), said, cx);
                },
                cx,
            )
        };
        let over_pill = {
            let (this, policy, rule) = (this.clone(), policy.clone(), rule.clone());
            clickable_pill(
                gpui_kit::SharedString::from(format!("limits-over-{at}")),
                overflow(rule.overflow),
                false,
                move |_, cx| {
                    let mode = match rule.overflow {
                        OverflowMode::HoldForPersonCall | OverflowMode::Unknown => {
                            OverflowMode::BundleIntoDigest
                        }
                        OverflowMode::BundleIntoDigest => OverflowMode::RejectWithBackoff,
                        OverflowMode::RejectWithBackoff => OverflowMode::HoldForPersonCall,
                    };
                    let changed = OutboundBudgetRule {
                        overflow: mode,
                        ..rule.clone()
                    };
                    let said = t!("Then {mode}", mode = overflow(mode));
                    save(&this, with_rule(&policy, changed), said, cx);
                },
                cx,
            )
        };
        let mark = ui::picture(channel.icon, 15., t.text_secondary).into_any_element();
        rows::row_with(
            Some(mark),
            crate::i18n::tr(channel.name),
            channel.hint.map(|hint| crate::i18n::tr(hint).into()),
            controls([rate_pill, quiet_word_pill(t!("then"), cx), over_pill]),
            cx,
        )
        .when(!on, |row| row.opacity(0.5))
    });
    let defaults = sikemux_view::attention::default_outbound_rules();
    let reset = (policy.outbound_rules != defaults).then(|| {
        let (this, policy) = (this.clone(), policy.clone());
        ui::Button::new("limits-reset", t!("Reset defaults"), ui::Variant::Ghost)
            .sized(24., 8., 11.5)
            .on_click(move |_, _, cx| {
                let mut changed = policy.clone();
                changed.outbound_rules = sikemux_view::attention::default_outbound_rules();
                save(
                    &this,
                    changed,
                    t!("Send limits back to defaults").to_owned(),
                    cx,
                );
            })
            .into_any_element()
    });
    rows::section_with(
        n!("What agents may send"),
        None,
        reset,
        None,
        lit("What agents may send"),
        div().child(master).children(channels),
        cx,
    )
}
