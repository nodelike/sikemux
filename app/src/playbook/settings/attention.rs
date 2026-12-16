use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, Context, Entity, IntoElement, ParentElement, SharedString, Styled,
};
use sikemux_calls::call;
use sikemux_view::attention::{AttentionPolicy, OutboundBudgetRule, OutboundScope, OverflowMode};

use super::layout::{clickable_pill, match_row, quiet_word_pill, setting_row};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_2H, TEXT_2XS_H, TEXT_SM, TEXT_XS};
use crate::toast;
use crate::ui::{self, Button, Variant};
use crate::workbench::Workbench;

pub(super) fn current_attention_policy(bench: &Workbench) -> AttentionPolicy {
    bench
        .shown()
        .and_then(|view| view.attention.as_ref())
        .map(|snap| snap.policy.clone())
        .unwrap_or_default()
}

pub(super) fn save_attention_policy(
    bench: &mut Workbench,
    policy: AttentionPolicy,
    saved_toast: String,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::SetAttentionPolicy>(policy);
    bench.report(
        asked,
        t!("Attention settings were not saved"),
        move |bench, _, cx| {
            bench.notify(toast::success(saved_toast.clone()), cx);
            bench.parts.redraw_stage(cx);
        },
        cx,
    );
}

fn fmt_minutes(mins: u16) -> String {
    let clamped = mins % (24 * 60);
    format!("{:02}:{:02}", clamped / 60, clamped % 60)
}

fn cycle_u16(current: u16, choices: &[u16]) -> u16 {
    if choices.is_empty() {
        return current;
    }
    let pos = choices.iter().position(|&c| c == current);
    match pos {
        Some(ix) => choices
            .get((ix + 1) % choices.len())
            .copied()
            .unwrap_or(current),
        None => choices.first().copied().unwrap_or(current),
    }
}

pub(super) fn cycle_u32(current: u32, choices: &[u32]) -> u32 {
    if choices.is_empty() {
        return current;
    }
    let pos = choices.iter().position(|&c| c == current);
    match pos {
        Some(ix) => choices
            .get((ix + 1) % choices.len())
            .copied()
            .unwrap_or(current),
        None => choices.first().copied().unwrap_or(current),
    }
}

pub(super) fn attention_group(
    bench: &Workbench,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<Vec<AnyElement>> {
    let policy = current_attention_policy(bench);
    let mut rows = Vec::new();

    if match_row(query, "attention decision decks taste asks wait for a deck") {
        let d1 = policy.deck_windows_min.first().copied().unwrap_or(630);
        let d2 = policy.deck_windows_min.get(1).copied().unwrap_or(1050);
        let (this_1, pol_1) = (this.clone(), policy.clone());
        let p1 = clickable_pill(
            "home-att-deck-1",
            fmt_minutes(d1),
            true,
            move |_, cx| {
                let mut next = pol_1.clone();
                let next_d1 = cycle_u16(d1, &[630, 570, 690]);
                if let Some(slot) = next.deck_windows_min.first_mut() {
                    *slot = next_d1;
                } else {
                    next.deck_windows_min = vec![next_d1, d2];
                }
                let label = fmt_minutes(next_d1);
                this_1.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Morning deck set to {time}", time = label),
                        cx,
                    );
                });
            },
            cx,
        );
        let (this_2, pol_2) = (this.clone(), policy.clone());
        let p2 = clickable_pill(
            "home-att-deck-2",
            fmt_minutes(d2),
            true,
            move |_, cx| {
                let mut next = pol_2.clone();
                let next_d2 = cycle_u16(d2, &[1050, 990, 1110]);
                if let Some(slot) = next.deck_windows_min.get_mut(1) {
                    *slot = next_d2;
                } else {
                    next.deck_windows_min = vec![d1, next_d2];
                }
                let label = fmt_minutes(next_d2);
                this_2.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Evening deck set to {time}", time = label),
                        cx,
                    );
                });
            },
            cx,
        );
        rows.push(setting_row(
            t!("Decision decks"),
            Some(t!("Taste asks wait for a deck once daily cap is hit").into()),
            false,
            narrow,
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .child(p1)
                .child(p2)
                .into_any_element(),
            cx,
        ));
    }

    if match_row(query, "attention quiet hours held asks wait until morning") {
        let (this_sw, pol_sw) = (this.clone(), policy.clone());
        let sw = Switch::new("home-att-quiet-sw")
            .checked(policy.quiet_hours_enabled)
            .on_change(move |checked, _, cx| {
                let mut next = pol_sw.clone();
                next.quiet_hours_enabled = *checked;
                let msg = if *checked {
                    t!("Quiet hours enabled").to_owned()
                } else {
                    t!("Quiet hours paused").to_owned()
                };
                this_sw.update(cx, |bench, cx| save_attention_policy(bench, next, msg, cx));
            });
        let q1 = policy.quiet_hours_start_min;
        let q2 = policy.quiet_hours_end_min;
        let (this_q1, pol_q1) = (this.clone(), policy.clone());
        let p_start = clickable_pill(
            "home-att-q1",
            fmt_minutes(q1),
            true,
            move |_, cx| {
                let mut next = pol_q1.clone();
                next.quiet_hours_start_min = cycle_u16(q1, &[1380, 1320, 0]);
                let label = fmt_minutes(next.quiet_hours_start_min);
                this_q1.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Quiet hours start at {time}", time = label),
                        cx,
                    );
                });
            },
            cx,
        );
        let (this_q2, pol_q2) = (this.clone(), policy.clone());
        let p_end = clickable_pill(
            "home-att-q2",
            fmt_minutes(q2),
            true,
            move |_, cx| {
                let mut next = pol_q2.clone();
                next.quiet_hours_end_min = cycle_u16(q2, &[510, 450, 570, 360]);
                let label = fmt_minutes(next.quiet_hours_end_min);
                this_q2.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Quiet hours end at {time}", time = label),
                        cx,
                    );
                });
            },
            cx,
        );
        rows.push(setting_row(
            t!("Quiet hours"),
            Some(t!("Held asks wait until morning").into()),
            false,
            narrow,
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .child(p_start)
                .child(quiet_word_pill(t!("to"), cx))
                .child(p_end)
                .child(div().pl(SPACE_1).child(sw))
                .into_any_element(),
            cx,
        ));
    }

    if match_row(
        query,
        "attention always rings access do money over limit immediate",
    ) {
        let t = Tokens::get(cx);
        let chips = [t!("Access"), t!("Do"), t!("Money"), t!("Over limit")].map(|label| {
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
                .child(label.to_owned())
        });
        rows.push(setting_row(
            t!("Always rings"),
            None,
            false,
            narrow,
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(SPACE_1)
                .children(chips)
                .into_any_element(),
            cx,
        ));
    }

    if match_row(query, "attention daily cap taste asks roll over") {
        let cap = policy.daily_taste_cap;
        let (this_cap, pol_cap) = (this.clone(), policy.clone());
        let pill = clickable_pill(
            "home-att-cap",
            cap.to_string(),
            true,
            move |_, cx| {
                let mut next = pol_cap.clone();
                next.daily_taste_cap = cycle_u32(cap, &[12, 8, 16, 20]);
                let v = next.daily_taste_cap;
                this_cap.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Daily cap set to {count}", count = v),
                        cx,
                    );
                });
            },
            cx,
        );
        rows.push(setting_row(
            t!("Daily cap"),
            Some(t!("Taste asks a day, the rest roll over").into()),
            false,
            narrow,
            pill,
            cx,
        ));
    }

    (!rows.is_empty()).then_some(rows)
}

struct OutboundChannelSpec {
    id: &'static str,
    fallback_id: &'static str,
    scope: OutboundScope,
    target_pattern: &'static str,
    icon: Icon,
    name: &'static str,
    hint: &'static str,
    presets: &'static [(u32, u64)],
}

const OUTBOUND_CHANNELS: [OutboundChannelSpec; 4] = [
    OutboundChannelSpec {
        id: "channel:email",
        fallback_id: "default:recipient",
        scope: OutboundScope::Recipient,
        target_pattern: "email:*",
        icon: Icon::Gmail,
        name: n!("Email"),
        hint: n!("to one contact"),
        presets: &[(5, 86_400), (2, 86_400), (10, 86_400), (1, 86_400)],
    },
    OutboundChannelSpec {
        id: "channel:slack",
        fallback_id: "default:channel",
        scope: OutboundScope::Channel,
        target_pattern: "slack:*",
        icon: Icon::Slack,
        name: n!("Slack"),
        hint: n!("in one channel"),
        presets: &[(20, 86_400), (5, 3600), (10, 3600), (50, 86_400)],
    },
    OutboundChannelSpec {
        id: "channel:discord",
        fallback_id: "default:channel",
        scope: OutboundScope::Channel,
        target_pattern: "discord:*",
        icon: Icon::Discord,
        name: n!("Discord"),
        hint: n!("in one channel"),
        presets: &[(20, 86_400), (5, 3600), (10, 3600), (50, 86_400)],
    },
    OutboundChannelSpec {
        id: "default:release",
        fallback_id: "default:release",
        scope: OutboundScope::Release,
        target_pattern: "*",
        icon: Icon::Shield,
        name: n!("Stable releases"),
        hint: "",
        presets: &[(1, 72 * 3600), (1, 48 * 3600), (1, 24 * 3600)],
    },
];

fn fmt_rate(max_sends: u32, window_secs: u64) -> String {
    if window_secs == 3600 {
        t!("{count} an hour", count = max_sends)
    } else if window_secs == 86_400 {
        t!("{count} a day", count = max_sends)
    } else if window_secs.is_multiple_of(3600) {
        t!(
            "{count} in {hours} h",
            count = max_sends,
            hours = window_secs / 3600
        )
    } else {
        t!("{count} / {secs} s", count = max_sends, secs = window_secs)
    }
}

fn find_outbound_rule(policy: &AttentionPolicy, spec: &OutboundChannelSpec) -> OutboundBudgetRule {
    if let Some(rule) = policy.outbound_rules.iter().find(|r| r.id == spec.id) {
        return rule.clone();
    }
    if let Some(rule) = policy
        .outbound_rules
        .iter()
        .find(|r| r.id == spec.fallback_id)
    {
        let mut cloned = rule.clone();
        cloned.id = spec.id.to_owned();
        cloned.scope = spec.scope;
        cloned.target_pattern = spec.target_pattern.to_owned();
        return cloned;
    }
    let (max_sends, window_secs) = spec.presets.first().copied().unwrap_or((1, 86_400));
    OutboundBudgetRule {
        id: spec.id.to_owned(),
        scope: spec.scope,
        target_pattern: spec.target_pattern.to_owned(),
        max_sends,
        window_secs,
        bundle_window_secs: (spec.scope == OutboundScope::Channel).then_some(30 * 60),
        release_cooldown_secs: (spec.scope == OutboundScope::Release).then_some(window_secs),
        overflow: OverflowMode::HoldForPersonCall,
    }
}

fn upsert_outbound_rule(policy: &mut AttentionPolicy, rule: OutboundBudgetRule) {
    if let Some(existing) = policy.outbound_rules.iter_mut().find(|r| r.id == rule.id) {
        *existing = rule;
    } else {
        policy.outbound_rules.push(rule);
    }
}

pub(super) fn outbound_group(
    bench: &Workbench,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<(Option<AnyElement>, Vec<AnyElement>)> {
    let policy = current_attention_policy(bench);
    let t = Tokens::get(cx).clone();
    let mut rows = Vec::new();

    if match_row(
        query,
        "outbound limits enabled toggle host-wide external sends caps",
    ) {
        let (this_sw, pol_sw) = (this.clone(), policy.clone());
        let sw = Switch::new("home-out-enabled-sw")
            .checked(policy.outbound_budget_enabled)
            .on_change(move |checked, _, cx| {
                let mut next = pol_sw.clone();
                next.outbound_budget_enabled = *checked;
                let msg = if *checked {
                    t!("Outbound limits enabled").to_owned()
                } else {
                    t!("Outbound limits paused").to_owned()
                };
                this_sw.update(cx, |bench, cx| save_attention_policy(bench, next, msg, cx));
            });
        rows.push(setting_row(
            t!("Outbound limits"),
            Some(t!("Applies across all projects on this host").into()),
            false,
            narrow,
            sw.into_any_element(),
            cx,
        ));
    }

    for (ix, spec) in OUTBOUND_CHANNELS.iter().enumerate() {
        let name = crate::i18n::tr(spec.name);
        let hint = if spec.hint.is_empty() {
            None
        } else {
            Some(crate::i18n::tr(spec.hint))
        };
        let hay = format!("outbound limit {} {}", name, hint.unwrap_or(""));
        if !match_row(query, &hay) {
            continue;
        }
        let rule = find_outbound_rule(&policy, spec);
        let rate_label = fmt_rate(rule.max_sends, rule.window_secs);
        let (this_rate, pol_rate, rule_rate) = (this.clone(), policy.clone(), rule.clone());
        let presets = spec.presets;
        let rate_pill = clickable_pill(
            SharedString::from(format!("home-out-rate-{ix}")),
            rate_label,
            false,
            move |_, cx| {
                let mut next = pol_rate.clone();
                let mut updated = rule_rate.clone();
                let pos = presets
                    .iter()
                    .position(|&(m, w)| m == updated.max_sends && w == updated.window_secs);
                let (next_m, next_w) = match pos {
                    Some(i) if !presets.is_empty() => presets
                        .get((i + 1) % presets.len())
                        .copied()
                        .unwrap_or((updated.max_sends, updated.window_secs)),
                    _ => presets
                        .first()
                        .copied()
                        .unwrap_or((updated.max_sends, updated.window_secs)),
                };
                updated.max_sends = next_m;
                updated.window_secs = next_w;
                if updated.scope == OutboundScope::Release {
                    updated.release_cooldown_secs = Some(next_w);
                }
                let text = fmt_rate(next_m, next_w);
                upsert_outbound_rule(&mut next, updated);
                this_rate.update(cx, |bench, cx| {
                    save_attention_policy(bench, next, t!("Set to {rate}", rate = text), cx);
                });
            },
            cx,
        );
        let over_label = match rule.overflow {
            OverflowMode::BundleIntoDigest => t!("digest"),
            OverflowMode::RejectWithBackoff => t!("reject"),
            OverflowMode::HoldForPersonCall | OverflowMode::Unknown => t!("ask me"),
        };
        let (this_over, pol_over, rule_over) = (this.clone(), policy.clone(), rule.clone());
        let over_pill = clickable_pill(
            SharedString::from(format!("home-out-over-{ix}")),
            over_label,
            false,
            move |_, cx| {
                let mut next = pol_over.clone();
                let mut updated = rule_over.clone();
                let next_mode = match updated.overflow {
                    OverflowMode::HoldForPersonCall | OverflowMode::Unknown => {
                        OverflowMode::BundleIntoDigest
                    }
                    OverflowMode::BundleIntoDigest => OverflowMode::RejectWithBackoff,
                    OverflowMode::RejectWithBackoff => OverflowMode::HoldForPersonCall,
                };
                updated.overflow = next_mode;
                let text = match next_mode {
                    OverflowMode::BundleIntoDigest => t!("digest"),
                    OverflowMode::RejectWithBackoff => t!("reject"),
                    OverflowMode::HoldForPersonCall | OverflowMode::Unknown => t!("ask me"),
                };
                upsert_outbound_rule(&mut next, updated);
                this_over.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Overflow set to {mode}", mode = text),
                        cx,
                    );
                });
            },
            cx,
        );
        let controls = div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .child(rate_pill)
            .child(quiet_word_pill(t!("then"), cx))
            .child(over_pill)
            .into_any_element();
        let row = div()
            .w_full()
            .min_w_0()
            .min_h(px(34.))
            .overflow_hidden()
            .px(px(10.))
            .py(px(4.))
            .when(!policy.outbound_budget_enabled, |el| el.opacity(0.5))
            .flex()
            .items_center()
            .gap(SPACE_2H)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .when(hint.is_none() || narrow, |el| el.flex_1())
                    .child(ui::picture(spec.icon, 15., t.text_secondary))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::ui_text(TEXT_SM))
                            .text_color(t.text_primary)
                            .child(name.to_owned()),
                    ),
            )
            .when(!narrow, |el| {
                el.children(hint.map(|h| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(h.to_owned())
                }))
            })
            .child(div().flex_none().child(controls))
            .into_any_element();
        rows.push(row);
    }

    if rows.is_empty() {
        return None;
    }

    let defaults = sikemux_view::attention::default_outbound_rules();
    let reset_btn = (policy.outbound_rules != defaults).then(|| {
        let (this_reset, pol_reset) = (this.clone(), policy.clone());
        Button::new(
            "home-out-reset-limits",
            t!("Reset defaults"),
            Variant::Ghost,
        )
        .sized(24., 8., 11.5)
        .on_click(move |_, _, cx| {
            let mut next = pol_reset.clone();
            next.outbound_rules = sikemux_view::attention::default_outbound_rules();
            this_reset.update(cx, |bench, cx| {
                save_attention_policy(
                    bench,
                    next,
                    t!("Outbound limits reset to defaults").to_owned(),
                    cx,
                );
            });
        })
        .into_any_element()
    });

    Some((reset_btn, rows))
}
