use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, FontWeight, Hsla, IntoElement, ParentElement,
    SharedString, Styled,
};
use sikemux_calls::call;
use sikemux_calls::playbook::{DismissGraduationParams, GraduateRuleParams};
use sikemux_view::attention::AttentionPolicy;
use sikemux_view::playbook::{GraduationCandidate, Playbook};

use super::super::memory::all_entries;
use super::layout::{clickable_pill, match_row, setting_row};
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, TEXT_2XS_H, TEXT_SM};
use crate::toast;
use crate::ui::{Button, Variant};
use crate::workbench::Workbench;

pub(super) fn trust_group(
    bench: &Workbench,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<Vec<AnyElement>> {
    let mut rows = Vec::new();
    let policy = current_attention_policy(bench);

    if let Some(playbook) = playbook {
        for candidate in &playbook.graduation_candidates {
            let hay = format!(
                "trust graduate {} {} {}",
                candidate.proposed_rule, candidate.sample_question, candidate.picked_label
            );
            if !match_row(query, &hay) {
                continue;
            }
            rows.push(graduation_offer_row(candidate, folder, this, cx));
        }

        let delegated: Vec<&sikemux_view::playbook::Entry> = all_entries(playbook)
            .filter(|entry| !entry.knowledge && !entry.stale)
            .take(5)
            .collect();
        for (ix, entry) in delegated.into_iter().enumerate() {
            if !match_row(query, &format!("trust rule {}", entry.text)) {
                continue;
            }
            let this_open = this.clone();
            let folder_open = folder.to_owned();
            let entry_id = entry.id;
            let open_btn = Button::new(
                SharedString::from(format!("home-trust-rule-{ix}")),
                t!("View rule"),
                Variant::Ghost,
            )
            .sized(24., 8., 11.5)
            .on_click(move |_, window, cx| {
                let folder = folder_open.clone();
                this_open.update(cx, |bench, cx| {
                    bench.set_playbook_tab(&folder, crate::playbook::Tab::Memory, cx);
                    bench.open_memory_entry(&folder, entry_id, false, window, cx);
                });
            })
            .into_any_element();
            rows.push(setting_row(
                entry.text.clone(),
                None,
                false,
                narrow,
                open_btn,
                cx,
            ));
        }
    }

    if match_row(query, "trust auto graduate picks match threshold decide") {
        let min_picks = policy.auto_graduate_min_picks;
        let match_pct = policy.auto_graduate_min_match_pct;
        let (this_thr, pol_thr) = (this.clone(), policy.clone());
        let pill = clickable_pill(
            "home-trust-min-picks",
            t!("{count} picks", count = min_picks),
            true,
            move |_, cx| {
                let mut next = pol_thr.clone();
                next.auto_graduate_min_picks = cycle_u32(min_picks, &[8, 5, 12, 16]);
                let n = next.auto_graduate_min_picks;
                this_thr.update(cx, |bench, cx| {
                    save_attention_policy(
                        bench,
                        next,
                        t!("Auto-rule threshold set to {count} picks", count = n),
                        cx,
                    );
                });
            },
            cx,
        );
        rows.push(setting_row(
            t!("Offer to stop asking"),
            Some(
                t!(
                    "When {pct}% of your picks match the agent's",
                    pct = match_pct
                )
                .into(),
            ),
            false,
            narrow,
            pill,
            cx,
        ));
    }

    (!rows.is_empty()).then_some(rows)
}

fn graduation_offer_row(
    candidate: &GraduationCandidate,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let sub = t!(
        "Your last {matches} of {total} picks matched ({pct}%), {overrules} overruled.",
        matches = candidate.matches,
        total = candidate.total,
        pct = candidate.match_pct,
        overrules = candidate.overrules
    );
    let (this_no, folder_no, id_no) = (this.clone(), folder.to_owned(), candidate.id.clone());
    let keep_btn = Button::new(
        SharedString::from(format!("home-grad-no-{}", candidate.id)),
        t!("Keep asking"),
        Variant::Ghost,
    )
    .sized(26., 10., 12.)
    .on_click(move |_, _, cx| {
        let (folder, id) = (folder_no.clone(), id_no.clone());
        this_no.update(cx, |bench, cx| {
            let asked = bench
                .target()
                .request_typed::<call::DismissGraduationCandidate>(DismissGraduationParams {
                    project: folder.clone(),
                    candidate_id: id,
                });
            bench.report(
                asked,
                t!("Could not dismiss rule suggestion"),
                move |bench, playbook, cx| {
                    bench.apply_playbook(&folder, playbook, cx);
                    bench.notify(toast::info(t!("Kept with you")), cx);
                },
                cx,
            );
        });
    });

    let (this_yes, folder_yes, id_yes) = (this.clone(), folder.to_owned(), candidate.id.clone());
    let yes_btn = Button::new(
        SharedString::from(format!("home-grad-yes-{}", candidate.id)),
        t!("Let @Chief decide"),
        Variant::Primary,
    )
    .sized(26., 10., 12.)
    .on_click(move |_, _, cx| {
        let (folder, id) = (folder_yes.clone(), id_yes.clone());
        this_yes.update(cx, |bench, cx| {
            let asked =
                bench
                    .target()
                    .request_typed::<call::GraduatePlaybookRule>(GraduateRuleParams {
                        project: folder.clone(),
                        candidate_id: id,
                        rule_text: None,
                    });
            bench.report(
                asked,
                t!("Could not add rule"),
                move |bench, playbook, cx| {
                    bench.apply_playbook(&folder, playbook, cx);
                    bench.notify(toast::success(t!("Added to the Playbook")), cx);
                },
                cx,
            );
        });
    });

    div()
        .mx(px(10.))
        .my(px(8.))
        .p(px(12.))
        .rounded(theme::radius_3())
        .border(theme::border())
        .border_color(Hsla {
            a: 0.35,
            ..t.accent
        })
        .bg(Hsla {
            a: 0.08,
            ..t.accent
        })
        .flex()
        .flex_wrap()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .flex_1()
                .min_w(px(200.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(candidate.proposed_rule.clone()),
                )
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(sub),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(keep_btn)
                .child(yes_btn),
        )
        .into_any_element()
}

fn current_attention_policy(bench: &Workbench) -> AttentionPolicy {
    bench
        .shown()
        .and_then(|view| view.attention.as_ref())
        .map(|snap| snap.policy.clone())
        .unwrap_or_default()
}

fn save_attention_policy(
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

fn cycle_u32(current: u32, choices: &[u32]) -> u32 {
    let at = choices.iter().position(|&choice| choice == current);
    let next = at.map_or(0, |at| (at + 1) % choices.len());
    choices.get(next).copied().unwrap_or(current)
}
