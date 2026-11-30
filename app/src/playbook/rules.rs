//! The Rules page: the rules kept from the person's own words, and apart from them what agents
//! noted while working.

use std::collections::HashSet;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, AnyElement, Context, Entity, FontWeight, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, SharedString, Styled,
};
use sikemux_calls::call;
use sikemux_calls::memory::{
    DreamChangeParams, DreamNowParams, MemoryAddParams, MemoryCheckStaleParams, MemoryParams,
    MemoryUpdateParams, NewMemory,
};
use sikemux_view::chat::{KeptRule, RuleChange};
use sikemux_view::memory::{MoveOffer, Store};
use sikemux_view::playbook::{
    DreamChangeKind, DreamChangeView, DreamRunView, DreamState, DreamStatus, Entry, Playbook,
};

use super::said::{self, Action, Moment};
use crate::core::Target;
use crate::icons::Icon;
use crate::motion;
use crate::settings::rows;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, TEXT_2XS,
    TEXT_2XS_H, TEXT_3XS_H, TEXT_LG, TEXT_XS, TEXT_XS_H,
};
use crate::toast;
use crate::ui::{self, Button, Clicks, Variant};
use crate::workbench::Workbench;

const RECENT_MS: u64 = 24 * 60 * 60 * 1000;

/// Option A · Quiet strip pinned at the top of Playbook → Rules.
pub(super) fn dream_strip(
    playbook: Option<&Playbook>,
    folder: &str,
    open: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let playbook = playbook?;
    let t = Tokens::get(cx).clone();
    let dream = playbook.dreaming.as_ref();
    let running = dream.is_some_and(|d| d.status == DreamStatus::Running);
    let last = dream.and_then(|d| d.runs.first());
    let can_expand = last.is_some() || running;

    let dot = || div().text_color(t.text_tertiary.opacity(0.6)).child("·");

    let lead: Vec<AnyElement> = if running {
        let (progress, total) = dream.map_or((0, 0), |d| (d.progress, d.total));
        let mut items = vec![
            ui::icon(Icon::Moon, 12.)
                .text_color(t.accent)
                .into_any_element(),
            div()
                .text_color(t.text_primary)
                .child(t!("Dreaming"))
                .into_any_element(),
            dot().into_any_element(),
            div()
                .text_color(t.text_tertiary)
                .child(t!("checking notes against the code"))
                .into_any_element(),
        ];
        if total > 0 {
            items.push(dot().into_any_element());
            items.push(
                div()
                    .text_color(t.text_tertiary)
                    .child(format!("{progress} of {total}"))
                    .into_any_element(),
            );
        }
        items
    } else if let Some(run) = last {
        vec![
            ui::icon(Icon::Moon, 12.)
                .text_color(t.text_tertiary)
                .into_any_element(),
            div()
                .text_color(t.text_secondary)
                .child(t!("Dreamed {ago}", ago = when(run.ran_at)))
                .into_any_element(),
            dot().into_any_element(),
            div()
                .min_w_0()
                .truncate()
                .text_color(t.text_tertiary)
                .child(dream_summary(run))
                .into_any_element(),
        ]
    } else {
        vec![
            ui::icon(Icon::Moon, 12.)
                .text_color(t.text_tertiary)
                .into_any_element(),
            div()
                .text_color(t.text_secondary)
                .child(t!("Dreaming"))
                .into_any_element(),
            dot().into_any_element(),
            div()
                .text_color(t.text_tertiary)
                .child(t!("Not run yet"))
                .into_any_element(),
        ]
    };

    let action = if running {
        let (this, folder) = (this.clone(), folder.to_owned());
        Button::new(
            SharedString::from(format!("playbook-dream-stop-{folder}")),
            t!("Stop"),
            Variant::Ghost,
        )
        .icon(Icon::Stop)
        .sized(20., 7., TEXT_2XS_H)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            this.update(cx, |bench, cx| stop_dream(bench, &folder, cx));
        })
        .into_any_element()
    } else {
        let (this, folder) = (this.clone(), folder.to_owned());
        Button::new(
            SharedString::from(format!("playbook-dream-now-{folder}")),
            t!("Dream now"),
            Variant::Ghost,
        )
        .icon(Icon::Moon)
        .sized(20., 7., TEXT_2XS_H)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            this.update(cx, |bench, cx| start_dream(bench, &folder, cx));
        })
        .into_any_element()
    };

    let progress_bar = running.then(|| {
        let share = dream.filter(|d| d.total > 0).map_or(0.35, |d| {
            (d.progress as f32 / d.total as f32).clamp(0.08, 1.0)
        });
        div()
            .absolute()
            .left_0()
            .bottom(px(-1.))
            .h(px(1.))
            .w(relative(share))
            .bg(t.accent.opacity(0.75))
    });

    let toggle = (this.clone(), folder.to_owned());
    let line = div()
        .id(SharedString::from(format!("playbook-dream-strip-{folder}")))
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_2)
        .h(px(34.))
        .pl(px(28.))
        .pr(px(20.))
        .border_b(theme::border())
        .border_color(t.line_soft)
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_tertiary)
        .whitespace_nowrap()
        .when(can_expand, |row| {
            row.cursor_pointer()
                .hover(|style| style.bg(t.surface_hover))
                .clicks(move |_, _, cx| {
                    toggle
                        .0
                        .update(cx, |bench, cx| bench.toggle_dream_log(&toggle.1, cx));
                })
        })
        .children(lead)
        .child(div().flex_1())
        .child(
            div()
                .flex_none()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(action),
        )
        .when(can_expand, |row| {
            row.child(motion::turn(
                SharedString::from(format!("playbook-dream-chevron-{folder}")),
                motion::fold_angle(open),
                motion::DETAIL_FOLD,
                ui::icon(Icon::Chevron, 11.).text_color(t.text_tertiary),
            ))
        })
        .children(progress_bar);

    Some(line.into_any_element())
}

/// Inline reversible dream log revealed directly beneath the quiet strip.
pub(super) fn dream_log(
    playbook: Option<&Playbook>,
    folder: &str,
    changes_open: &HashSet<String>,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let dream = playbook?.dreaming.as_ref()?;
    let last = dream.runs.first()?;
    let t = Tokens::get(cx).clone();

    let last_rows: Vec<AnyElement> = if last.changes.is_empty() {
        vec![rows::note(t!("Nothing to tidy this time."), cx)]
    } else {
        last.changes
            .iter()
            .map(|change| {
                dream_change_row(
                    folder,
                    &last.id,
                    change,
                    None,
                    changes_open.contains(&change.id),
                    this,
                    cx,
                )
            })
            .collect()
    };

    let earlier_rows: Vec<AnyElement> = dream
        .runs
        .iter()
        .skip(1)
        .flat_map(|run| {
            let ago = when(run.ran_at);
            run.changes
                .iter()
                .map(move |change| (run.id.as_str(), change, ago.clone()))
        })
        .map(|(run_id, change, ago)| {
            dream_change_row(
                folder,
                run_id,
                change,
                Some(ago),
                changes_open.contains(&change.id),
                this,
                cx,
            )
        })
        .collect();

    let log = div()
        .px(SPACE_3)
        .pb(SPACE_1H)
        .border_b(theme::border())
        .border_color(t.line_soft)
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(SPACE_2)
                .px(SPACE_4)
                .pt(SPACE_3)
                .pb(px(5.))
                .child(ui::caps(t!("Last dream"), cx))
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(format!("{} · {}", when(last.ran_at), last.how)),
                ),
        )
        .children(last_rows)
        .when(!earlier_rows.is_empty(), |log| {
            log.child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(SPACE_2)
                    .px(SPACE_4)
                    .pt(SPACE_3)
                    .pb(px(5.))
                    .child(ui::caps(t!("Earlier"), cx)),
            )
            .children(earlier_rows)
        })
        .child(
            div()
                .px(SPACE_4)
                .pt(px(9.))
                .pb(SPACE_1H)
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(t!(
                    "A dream never changes your rules. Undo puts a change back at once."
                )),
        );

    Some(log.into_any_element())
}

fn dream_change_row(
    folder: &str,
    run_id: &str,
    change: &DreamChangeView,
    run_ago: Option<String>,
    open: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (kind_icon, kind_tint, lead) = match change.kind {
        DreamChangeKind::Merge => (
            Icon::Merge,
            t.text_tertiary,
            t!("Merged {n} notes into", n = change.before.len()),
        ),
        DreamChangeKind::Retire => (Icon::Stash, t.text_tertiary, t!("Retired").to_owned()),
        DreamChangeKind::Pin => (Icon::Pin, t.text_tertiary, t!("Pinned").to_owned()),
        DreamChangeKind::Contradiction => (Icon::Warning, t.warn, t!("Needs a look").to_owned()),
    };
    let primary_text = match change.kind {
        DreamChangeKind::Merge => change
            .after
            .as_deref()
            .or_else(|| change.before.first().map(|b| b.text.as_str()))
            .unwrap_or_default(),
        _ => change
            .before
            .first()
            .map(|b| b.text.as_str())
            .unwrap_or_default(),
    };
    let aside = if change.undone {
        Some(t!("Undone").to_owned())
    } else {
        run_ago.or_else(|| change.short.clone())
    };
    let undoable = !matches!(change.kind, DreamChangeKind::Contradiction);

    let toggle_this = this.clone();
    let toggle_folder = folder.to_owned();
    let toggle_id = change.id.clone();

    let undo_control = undoable.then(|| {
        let undo_this = this.clone();
        let undo_folder = folder.to_owned();
        let undo_run = run_id.to_owned();
        let undo_change = change.id.clone();
        let kind = change.kind;
        let before_count = change.before.len();
        let redo = change.undone;
        let btn = if redo {
            Button::new(
                SharedString::from(format!("playbook-dream-redo-{}", change.id)),
                t!("Redo"),
                Variant::Ghost,
            )
            .sized(20., 7., TEXT_2XS_H)
        } else {
            Button::new(
                SharedString::from(format!("playbook-dream-undo-{}", change.id)),
                t!("Undo"),
                Variant::Ghost,
            )
            .icon(Icon::Undo)
            .sized(20., 7., TEXT_2XS_H)
        };
        div()
            .flex_none()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(btn.on_click(move |_, _, cx| {
                cx.stop_propagation();
                undo_this.update(cx, |bench, cx| {
                    undo_or_redo_dream(
                        bench,
                        &undo_folder,
                        &undo_run,
                        &undo_change,
                        redo,
                        kind,
                        before_count,
                        cx,
                    );
                });
            }))
    });

    let header = div()
        .id(SharedString::from(format!(
            "playbook-dream-chg-{}",
            change.id
        )))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .min_h(px(32.))
        .pl(SPACE_4)
        .pr(SPACE_2H)
        .rounded(theme::radius_2())
        .text_size(theme::ui_text(TEXT_XS_H))
        .text_color(if change.undone {
            t.text_tertiary
        } else {
            t.text_secondary
        })
        .cursor_pointer()
        .hover(|style| style.bg(t.surface_hover))
        .clicks(move |_, _, cx| {
            toggle_this.update(cx, |bench, cx| {
                bench.toggle_dream_change(&toggle_folder, toggle_id.clone(), cx)
            });
        })
        .child(motion::turn(
            SharedString::from(format!("playbook-dream-chg-chev-{}", change.id)),
            motion::fold_angle(open),
            motion::DETAIL_FOLD,
            ui::icon(Icon::Chevron, 10.).text_color(t.text_tertiary),
        ))
        .child(ui::icon(kind_icon, 13.).text_color(kind_tint))
        .child(div().flex_none().child(lead))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(if change.undone {
                    t.text_tertiary
                } else {
                    t.text_primary
                })
                .when(change.undone, |el| el.line_through())
                .child(format!("“{primary_text}”")),
        )
        .children(aside.map(|aside| {
            div()
                .flex_none()
                .text_size(theme::ui_text(TEXT_2XS))
                .text_color(t.text_tertiary)
                .child(aside)
        }))
        .children(undo_control);

    div()
        .flex()
        .flex_col()
        .child(header)
        .when(open, |wrap| wrap.child(dream_change_diff(change, &t)))
        .into_any_element()
}

fn dream_change_diff(change: &DreamChangeView, t: &Tokens) -> AnyElement {
    let diff_line = |bg: Hsla,
                     mark: &'static str,
                     mark_color: Hsla,
                     text: String,
                     text_color: Hsla,
                     meta: Option<String>| {
        div()
            .flex()
            .items_baseline()
            .gap(SPACE_2)
            .px(SPACE_2)
            .py(SPACE_0)
            .rounded(theme::radius_1())
            .bg(bg)
            .text_size(theme::ui_text(TEXT_XS_H))
            .line_height(theme::ui_text(18.))
            .child(
                div()
                    .flex_none()
                    .w(px(8.))
                    .font(theme::mono())
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(mark_color)
                    .child(mark),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .text_color(text_color)
                    .child(text),
            )
            .children(meta.map(|meta| {
                div()
                    .flex_none()
                    .pl(SPACE_2)
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_tertiary)
                    .whitespace_nowrap()
                    .child(meta)
            }))
    };

    let (before_bg, before_mark, before_mark_color, before_text_color) = match change.kind {
        DreamChangeKind::Pin | DreamChangeKind::Contradiction => (
            t.surface_hover.opacity(0.6),
            "·",
            t.text_tertiary,
            t.text_primary,
        ),
        DreamChangeKind::Merge | DreamChangeKind::Retire => {
            (t.danger.opacity(0.06), "−", t.danger, t.text_secondary)
        }
    };

    let before_lines: Vec<AnyElement> = change
        .before
        .iter()
        .map(|note| {
            let meta = format!("{} · {}", note.who, said::day(note.at));
            diff_line(
                before_bg,
                before_mark,
                before_mark_color,
                note.text.clone(),
                before_text_color,
                Some(meta),
            )
            .into_any_element()
        })
        .collect();

    let after_line = (change.kind == DreamChangeKind::Merge)
        .then_some(change.after.as_ref())
        .flatten()
        .map(|after| {
            diff_line(
                t.live.opacity(0.06),
                "+",
                t.live,
                after.clone(),
                t.text_primary,
                None,
            )
            .into_any_element()
        });

    let why = if change.undone {
        Some(match change.kind {
            DreamChangeKind::Merge => {
                t!("Undone. The notes above are back as they were, and the merged one is gone.")
                    .to_owned()
            }
            DreamChangeKind::Retire => t!("Undone. It is back in Noted by agents.").to_owned(),
            DreamChangeKind::Pin => t!("Undone. Agents find it by search again.").to_owned(),
            DreamChangeKind::Contradiction => t!("Dismissed.").to_owned(),
        })
    } else {
        change.why.clone()
    };

    div()
        .flex()
        .flex_col()
        .gap(SPACE_0)
        .pl(px(47.))
        .pr(SPACE_4)
        .pt(SPACE_1)
        .pb(SPACE_2)
        .children(before_lines)
        .children(after_line)
        .children(why.map(|why| {
            div()
                .px(SPACE_2)
                .pt(px(5.))
                .text_size(theme::ui_text(TEXT_2XS_H))
                .line_height(theme::ui_text(16.))
                .text_color(t.text_tertiary)
                .whitespace_normal()
                .child(why)
        }))
        .into_any_element()
}

fn dream_summary(run: &DreamRunView) -> String {
    let mut parts = Vec::new();
    if run.counts.merged > 0 {
        parts.push(t!("{n} merged", n = run.counts.merged));
    }
    if run.counts.retired > 0 {
        parts.push(t!("{n} retired", n = run.counts.retired));
    }
    if run.counts.pinned > 0 {
        parts.push(t!("{n} pinned", n = run.counts.pinned));
    }
    if run.counts.needs_check > 0 {
        parts.push(t!("{n} needs check", n = run.counts.needs_check));
    }
    if parts.is_empty() {
        if run.changes.is_empty() {
            t!("nothing to tidy").to_owned()
        } else {
            t!("all undone").to_owned()
        }
    } else {
        parts.join(" · ")
    }
}

fn start_dream(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::DreamNow>(DreamNowParams {
            project: folder.to_owned(),
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("Dream could not run"),
        move |bench, state: DreamState, cx| {
            let msg = match state.runs.first() {
                Some(run)
                    if run.counts.merged > 0
                        || run.counts.retired > 0
                        || run.counts.pinned > 0
                        || run.counts.needs_check > 0 =>
                {
                    t!("Dream finished: {summary}.", summary = dream_summary(run))
                }
                _ => t!("Dream finished. Nothing new to tidy.").to_owned(),
            };
            bench.apply_dream_state(&folder, state, cx);
            bench.notify(toast::success(msg), cx);
        },
        cx,
    );
}

fn stop_dream(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::DreamStop>(MemoryParams {
            project: folder.to_owned(),
        });
    let folder = folder.to_owned();
    bench.report(
        asked,
        t!("Dream could not be stopped"),
        move |bench, state: DreamState, cx| {
            bench.apply_dream_state(&folder, state, cx);
            bench.notify(toast::info(t!("Dream stopped. Nothing was changed.")), cx);
        },
        cx,
    );
}

#[allow(clippy::too_many_arguments)]
fn undo_or_redo_dream(
    bench: &mut Workbench,
    folder: &str,
    run_id: &str,
    change_id: &str,
    redo: bool,
    kind: DreamChangeKind,
    before_count: usize,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::DreamUndo>(DreamChangeParams {
            project: folder.to_owned(),
            run_id: run_id.to_owned(),
            change_id: change_id.to_owned(),
            redo,
        });
    let folder = folder.to_owned();
    let msg = if redo {
        match kind {
            DreamChangeKind::Merge => t!("Merged again.").to_owned(),
            DreamChangeKind::Retire => t!("Retired again.").to_owned(),
            DreamChangeKind::Pin => t!("Pinned again.").to_owned(),
            DreamChangeKind::Contradiction => t!("Restored.").to_owned(),
        }
    } else {
        match kind {
            DreamChangeKind::Merge => {
                t!("Merge undone. The {n} notes are back.", n = before_count)
            }
            DreamChangeKind::Retire => t!("Put back in Noted by agents.").to_owned(),
            DreamChangeKind::Pin => t!("Unpinned. Agents find it by search again.").to_owned(),
            DreamChangeKind::Contradiction => t!("Dismissed.").to_owned(),
        }
    };
    bench.report(
        asked,
        if redo {
            t!("Could not redo change")
        } else {
            t!("Could not undo change")
        },
        move |bench, state: DreamState, cx| {
            bench.apply_dream_state(&folder, state, cx);
            bench.notify(toast::success(msg), cx);
        },
        cx,
    );
}

fn check_stale_entry(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    verify: bool,
    cx: &mut Context<Workbench>,
) {
    bench.set_checking_stale(folder, id, true, cx);
    let asked = bench
        .target()
        .request_typed::<call::MemoryCheckStale>(MemoryCheckStaleParams {
            project: folder.to_owned(),
            id,
            verify,
        });
    let folder = folder.to_owned();
    cx.spawn(async move |bench, cx| {
        let result = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            bench.set_checking_stale(&folder, id, false, cx);
            match result {
                Ok(playbook) => {
                    let still_stale = playbook
                        .notes
                        .iter()
                        .chain(playbook.rules.iter())
                        .find(|e| e.id == id)
                        .is_some_and(|e| e.stale);
                    bench.apply_playbook(&folder, playbook, cx);
                    let msg = if verify {
                        t!("Marked as still standing.")
                    } else if still_stale {
                        t!("Still stale — anchored file missing or check failed.")
                    } else {
                        t!("Checked just now — still valid.")
                    };
                    bench.notify(toast::success(msg), cx);
                }
                Err(error) => {
                    bench.notify(toast::error(format!("{}: {error}", t!("Check failed"))), cx);
                }
            }
        });
    })
    .detach();
}

fn pill(label: &'static str, ink: Hsla, bg: Hsla) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(15.))
        .px(px(5.))
        .rounded(theme::radius_1())
        .bg(bg)
        .text_size(theme::ui_text(TEXT_3XS_H))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .child(label)
        .into_any_element()
}

pub(super) fn page(
    playbook: Option<&Playbook>,
    folder: &str,
    revealed: &HashSet<u64>,
    checking_stale: &HashSet<u64>,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let Some(playbook) = playbook else {
        return vec![rows::section(
            t!("Yours"),
            None,
            None,
            false,
            rows::note(t!("Reading…"), cx),
            cx,
        )];
    };
    let name = crate::ui::path::file_name(std::path::Path::new(folder));
    let count = |n: usize| (n > 0).then(|| SharedString::from(n.to_string()));
    let group =
        |rules: Vec<&Entry>, empty: &str, cx: &mut Context<Workbench>| match rules.is_empty() {
            true => vec![rows::note(empty, cx)],
            false => (rules.into_iter())
                .map(|rule| {
                    row(
                        rule,
                        n!("Undo"),
                        folder,
                        &name,
                        revealed,
                        checking_stale,
                        this,
                        cx,
                    )
                })
                .collect::<Vec<_>>(),
        };
    let (project, yours): (Vec<&Entry>, Vec<&Entry>) =
        (playbook.rules.iter()).partition(|rule| rule.store != Store::Personal);
    let (yours_count, project_count) = (count(yours.len()), count(project.len()));
    let org = (project.iter())
        .find(|rule| !rule.shut)
        .and_then(|rule| rule.org.clone());
    let project_about = match &org {
        Some(org) => t!(
            "Every agent on {project} follows these. Teammates at {org} get them too, except the ones marked Only you.",
            project = name,
            org = org
        ),
        None => t!(
            "Every agent on {project} follows these. Kept by Sikemux, never in the repository.",
            project = name
        ),
    };
    let has_project_rules = !project.is_empty();
    let yours = group(
        yours,
        t!("None yet. Tell any agent how you like to work everywhere, and it keeps it as yours."),
        cx,
    );
    let project = group(
        project,
        t!(
            "None yet. Tell any agent how you want things done here, and it keeps it for this project."
        ),
        cx,
    );
    let noted = match playbook.notes.is_empty() {
        true => vec![rows::note(t!("Nothing yet."), cx)],
        false => (playbook.notes.iter())
            .map(|note| {
                row(
                    note,
                    n!("Remove"),
                    folder,
                    &name,
                    revealed,
                    checking_stale,
                    this,
                    cx,
                )
            })
            .collect(),
    };
    vec![
        rows::section(
            t!("Yours"),
            yours_count,
            Some(t!("Kept from your own words. They follow you to every project.").into()),
            false,
            gpui_kit::div().children(yours),
            cx,
        ),
        rows::section_with(
            name.clone(),
            project_count,
            has_project_rules.then(|| project_menu(folder, this, cx)),
            Some(project_about.into()),
            false,
            gpui_kit::div().children(project),
            cx,
        ),
        rows::section(
            t!("Noted by agents"),
            count(playbook.notes.len()),
            Some(
                t!("What agents noticed while working. It guides them, and never widens what they may do.")
                    .into(),
            ),
            false,
            gpui_kit::div().children(noted),
            cx,
        ),
    ]
}

fn project_menu(folder: &str, this: &Entity<Workbench>, cx: &mut Context<Workbench>) -> AnyElement {
    use gpui_kit::component::button::ButtonVariants;
    use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
    let t = Tokens::get(cx).clone();
    let (this, folder) = (this.downgrade(), folder.to_owned());
    gpui_kit::component::button::Button::new("playbook-rules-more")
        .child(ui::icon(Icon::More, 13.).text_color(t.text_secondary))
        .ghost()
        .compact()
        .rounded(crate::theme::radius_2())
        .dropdown_menu_with_anchor(
            gpui_kit::Anchor::TopRight,
            ui::menu(move |popup, _, _| {
                let (this, folder) = (this.clone(), folder.clone());
                popup.item(
                    PopupMenuItem::new(t!("Write into AGENTS.md"))
                        .icon(Icon::File)
                        .on_click(move |_, _, cx| {
                            let _ =
                                this.update(cx, |bench, cx| write_agents_file(bench, &folder, cx));
                        }),
                )
            }),
        )
        .into_any_element()
}

fn write_agents_file(bench: &mut Workbench, folder: &str, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::PromoteRules>(MemoryParams {
            project: folder.to_owned(),
        });
    bench.report(
        asked,
        t!("AGENTS.md was not written"),
        |bench, _, cx| {
            bench.notify(
                toast::success(t!("Written into AGENTS.md, uncommitted for you to review")),
                cx,
            )
        },
        cx,
    );
}

/// "just now", "2 min ago" or "3 h ago" for the last day, else the day.
fn when(at: u64) -> String {
    let minutes = crate::ui::time::now_ms().saturating_sub(at) / 60_000;
    match minutes {
        0 => t!("just now").to_owned(),
        1..60 => t!("{minutes} min ago", minutes = minutes),
        60..1440 => t!("{hours} h ago", hours = minutes / 60),
        _ => said::day(at),
    }
}

fn recent(at: u64) -> bool {
    crate::ui::time::now_ms().saturating_sub(at) < RECENT_MS
}

fn store_name(store: Store, project: &str, org: Option<&str>) -> String {
    match (store, org) {
        (Store::Personal, _) => t!("yours").to_owned(),
        (Store::Org, Some(org)) => org.to_owned(),
        _ => project.to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
fn row(
    entry: &Entry,
    undo: &'static str,
    folder: &str,
    project: &str,
    revealed: &HashSet<u64>,
    checking_stale: &HashSet<u64>,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (id, store, org) = (entry.id, entry.store, entry.org.as_deref());
    let is_revealed = !entry.sensitive || revealed.contains(&id);
    let is_checking = checking_stale.contains(&id);
    let moved = (entry.moved.as_ref()).filter(|moved| recent(moved.at));
    let new = entry.someone.is_some() && moved.is_none() && recent(entry.learned.at);
    let mut words = Vec::new();
    if entry.sensitive {
        words.push(t!("Sensitive").to_owned());
    }
    if entry.knowledge && entry.learned.agent.is_none() {
        words.push(t!("Note").to_owned());
    }
    if store == Store::Personal && entry.learned.agent.is_some() {
        words.push(t!("Yours").to_owned());
    }
    let refused = entry.refused.as_deref().unwrap_or_default();
    match (&entry.dropped, org) {
        _ if entry.waiting => words.push(t!("Waits for an admin").to_owned()),
        _ if store == Store::Org && entry.refused.is_some() => words.push(t!(
            "Not removed, {why}",
            why = refused.trim_end_matches('.')
        )),
        (_, Some(org)) if entry.refused.is_some() => words.push(t!(
            "Only you, {org} didn't take it: {why}",
            org = org,
            why = refused.trim_end_matches('.')
        )),
        (Some(by), Some(_)) if !by.is_empty() => {
            words.push(t!("Only you, dropped by {by}", by = by))
        }
        (Some(_), Some(_)) => words.push(t!("Only you, dropped by an admin").to_owned()),
        (_, Some(org)) if entry.shut => words.push(t!(
            "Only you, {org}'s vault isn't set up on this computer yet",
            org = org
        )),
        _ if store == Store::Project && org.is_some() => words.push(t!("Only you").to_owned()),
        _ => {}
    }
    let only_you = !entry.waiting && store != Store::Org && org.is_some();
    let writer = |learned: &sikemux_view::memory::Learned| {
        let the_person = learned.agent.is_none() && learned.with.is_none();
        (!(only_you && the_person)).then(|| said::who(learned))
    };
    let who = match &entry.someone {
        Some(someone) => Some(someone.clone()),
        None if entry.left => Some(t!("A former member").to_owned()),
        None if entry.theirs => None,
        None => writer(&entry.learned),
    };
    match moved {
        Some(moved) => {
            words.extend(writer(moved));
            words.push(match (store, org) {
                (Store::Org, Some(org)) => {
                    t!("moved to {org} {when}", org = org, when = when(moved.at))
                }
                _ => t!(
                    "moved from {store} {when}",
                    store = store_name(store.other(), project, org),
                    when = when(moved.at)
                ),
            });
        }
        None if new => {
            words.extend(who);
            words.push(when(entry.learned.at));
            words.push(t!("new").to_owned());
        }
        None => {
            words.extend(who);
            words.push(said::day(entry.learned.at));
        }
    }
    if entry.stale {
        if let Some(reason) = &entry.stale_reason {
            words.push(reason.clone());
        } else {
            words.push(t!("may no longer hold").to_owned());
        }
    }
    let mut inline = Vec::new();
    if moved.is_some() {
        let (folder, org) = (folder.to_owned(), org.map(str::to_owned));
        let to = store.other();
        inline.push(Action::new(t!("Undo"), move |bench, cx| {
            move_entry(bench, &folder, id, to, org.as_deref(), cx)
        }));
    } else if new {
        let folder = folder.to_owned();
        inline.push(Action::new(t!("Undo"), move |bench, cx| {
            retire(bench, &folder, id, cx)
        }));
    }
    let moment = match entry.learned.agent {
        None => Moment::of(&entry.learned),
        Some(_) => None,
    };
    let words = words.join(" · ");
    let decorate = |line: AnyElement| {
        let mut lead: Vec<AnyElement> = Vec::new();
        if is_checking {
            lead.push(pill(t!("Checking"), t.text_secondary, t.surface_hover));
        } else if entry.stale {
            lead.push(pill(t!("Stale"), t.warn, t.warn.opacity(0.12)));
        }
        if entry.pinned && entry.learned.agent.is_some() {
            lead.push(pill(t!("Pinned"), t.text_secondary, t.surface_hover));
        }
        if entry.sensitive {
            lead.push(
                div()
                    .flex()
                    .items_center()
                    .h(theme::ui_text(TEXT_LG))
                    .child(ui::icon(Icon::Lock, 10.).text_color(t.text_tertiary))
                    .into_any_element(),
            );
        }
        if lead.is_empty() {
            line
        } else {
            div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .children(lead)
                .child(div().flex_1().min_w_0().child(line))
                .into_any_element()
        }
    };
    let line = decorate(said::resting(
        format!("playbook-rule-{id}"),
        words.clone(),
        moment.clone(),
        inline.clone(),
        this,
        cx,
    ));
    let line_hovered = decorate(said::one_line(
        format!("playbook-rule-{id}-hovered"),
        words,
        moment,
        inline,
        this,
        cx,
    ));
    let mut hover = Vec::new();
    if entry.stale && !is_checking {
        let (check_folder, check_this) = (folder.to_owned(), this.clone());
        hover.push(
            Button::new(
                SharedString::from(format!("playbook-check-stale-{id}")),
                t!("Check now"),
                Variant::Outline,
            )
            .sized(20., 7., TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                check_this.update(cx, |bench, cx| {
                    check_stale_entry(bench, &check_folder, id, false, cx)
                })
            })
            .into_any_element(),
        );
        let (verify_folder, verify_this) = (folder.to_owned(), this.clone());
        hover.push(
            Button::new(
                SharedString::from(format!("playbook-verify-stale-{id}")),
                t!("Still stands"),
                Variant::Ghost,
            )
            .sized(20., 7., TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                verify_this.update(cx, |bench, cx| {
                    check_stale_entry(bench, &verify_folder, id, true, cx)
                })
            })
            .into_any_element(),
        );
    }
    let mut moves = Vec::new();
    if moved.is_none() && store != Store::Org && !entry.waiting {
        moves.push(store.other());
        if store == Store::Project && org.is_some() && !entry.shut {
            moves.push(Store::Org);
        }
    }
    if entry.waiting {
        let (folder, this) = (folder.to_owned(), this.clone());
        hover.push(
            Button::new(
                SharedString::from(format!("playbook-take-back-{id}")),
                t!("Take back"),
                Variant::Outline,
            )
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| take_back(bench, &folder, id, cx))
            })
            .into_any_element(),
        );
    }
    for to in moves {
        let (folder, this) = (folder.to_owned(), this.clone());
        let org = (org.map(str::to_owned)).filter(|_| !(to == Store::Org && entry.asks));
        let asks = (to == Store::Org && entry.asks)
            .then(|| entry.org.clone())
            .flatten();
        hover.push(
            Button::new(
                SharedString::from(format!("playbook-move-{id}-{to:?}")),
                t!(
                    "Move to {store}",
                    store = store_name(to, project, org.as_deref().or(asks.as_deref()))
                ),
                Variant::Outline,
            )
            .icon(Icon::Move)
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| match &asks {
                    Some(org) => ask_admins(bench, &folder, id, org, cx),
                    None => move_entry(bench, &folder, id, to, org.as_deref(), cx),
                })
            })
            .into_any_element(),
        );
    }
    if entry.sensitive {
        let (folder, this) = (folder.to_owned(), this.clone());
        let label = if is_revealed { t!("Hide") } else { t!("Show") };
        let icon = if is_revealed { Icon::EyeOff } else { Icon::Eye };
        hover.push(
            Button::new(
                SharedString::from(format!("playbook-reveal-{id}")),
                label,
                Variant::Ghost,
            )
            .icon(icon)
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| bench.toggle_reveal(&folder, id, cx))
            })
            .into_any_element(),
        );
    }
    if !new {
        let (folder, this) = (folder.to_owned(), this.clone());
        hover.push(
            Button::new(
                SharedString::from(format!("playbook-undo-{id}")),
                crate::i18n::tr(undo),
                Variant::Ghost,
            )
            .sized(20., 7., theme::TEXT_2XS_H)
            .on_click(move |_, _, cx| this.update(cx, |bench, cx| retire(bench, &folder, id, cx)))
            .into_any_element(),
        );
    }
    let buttons = gpui_kit::div()
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_1)
        .pl(SPACE_2)
        .children(hover);
    let hovered = gpui_kit::div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .flex()
        .items_center()
        .h(theme::ui_text(TEXT_LG))
        .opacity(0.)
        .group_hover(said::ROW, |shown| shown.opacity(1.))
        .child(gpui_kit::div().flex_1().min_w_0().child(line_hovered))
        .child(buttons);
    let about = gpui_kit::div()
        .flex()
        .flex_col()
        .child(
            gpui_kit::div()
                .relative()
                .child(
                    gpui_kit::div()
                        .group_hover(said::ROW, |hidden| hidden.opacity(0.))
                        .child(line),
                )
                .child(hovered),
        )
        .children(
            entry
                .offer
                .as_ref()
                .map(|offer| offer_box(entry, offer, folder, project, this, cx)),
        );
    let body = if is_revealed {
        gpui_kit::div()
            .whitespace_normal()
            .child(entry.text.clone())
            .into_any_element()
    } else {
        let (folder, this) = (folder.to_owned(), this.clone());
        gpui_kit::div()
            .id(SharedString::from(format!("playbook-masked-{id}")))
            .flex()
            .items_center()
            .gap(SPACE_1)
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Eye, 11.).text_color(t.text_tertiary))
            .child(t!("Private entry — click to reveal"))
            .clicks(move |_, _, cx| {
                this.update(cx, |bench, cx| bench.toggle_reveal(&folder, id, cx))
            })
            .into_any_element()
    };
    rows::row_parts(
        None,
        body,
        Some(about.into_any_element()),
        gpui_kit::div(),
        cx,
    )
    .id(SharedString::from(format!("playbook-entry-{id}")))
    .group(said::ROW)
    .into_any_element()
}

/// The chief's offer under a rule to move it to the other store, with Not now.
fn offer_box(
    entry: &Entry,
    offer: &MoveOffer,
    folder: &str,
    project: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (id, to) = (entry.id, entry.store.other());
    let said = match offer {
        MoveOffer::AboutHere => t!(
            "Everyone's agents on {project} would follow this too.",
            project = project
        ),
        MoveOffer::SaidElsewhere { elsewhere } => t!(
            "You keep this on {elsewhere} too. As yours, it would follow you to every project.",
            elsewhere = elsewhere
        ),
    };
    let moving = (this.clone(), folder.to_owned());
    let declining = (this.clone(), folder.to_owned());
    gpui_kit::div()
        .mt(SPACE_2)
        .w_full()
        .px(SPACE_2H)
        .py(SPACE_2)
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .rounded(crate::theme::radius_2())
        .border_1()
        .border_color(t.line_soft)
        .bg(t.surface_raised)
        .text_size(crate::theme::ui_text(TEXT_XS))
        .text_color(t.text_secondary)
        .child(
            gpui_kit::div()
                .w_full()
                .child(gpui_kit::div().text_color(t.text_primary).child("@Chief"))
                .child(said),
        )
        .child(
            gpui_kit::div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    Button::new(
                        SharedString::from(format!("playbook-offer-{id}-move")),
                        t!("Move to {store}", store = store_name(to, project, None)),
                        Variant::Outline,
                    )
                    .icon(Icon::Move)
                    .on_click(move |_, _, cx| {
                        let (this, folder) = &moving;
                        this.update(cx, |bench, cx| move_entry(bench, folder, id, to, None, cx))
                    }),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("playbook-offer-{id}-not-now")),
                        t!("Not now"),
                        Variant::Ghost,
                    )
                    .on_click(move |_, _, cx| {
                        let (this, folder) = &declining;
                        this.update(cx, |bench, cx| not_now(bench, folder, id, cx))
                    }),
                ),
        )
        .into_any_element()
}

fn update(project: &str, id: u64) -> MemoryUpdateParams {
    MemoryUpdateParams {
        project: project.to_owned(),
        id,
        text: None,
        wrong: None,
        retire: false,
        about: None,
        check: None,
        drop_check: false,
        goal: None,
        store: None,
        not_now: false,
        kept: false,
        words: None,
        pinned: None,
        supersedes: None,
    }
}

fn moved_toast(to: Store, folder: &str, org: Option<&str>) -> String {
    let project = crate::ui::path::file_name(std::path::Path::new(folder));
    t!("Moved to {store}", store = store_name(to, &project, org))
}

fn move_entry(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    to: Store,
    org: Option<&str>,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(to),
            ..update(folder, id)
        });
    let said = moved_toast(to, folder, org);
    bench.report(
        asked,
        t!("It was not moved"),
        move |bench, _, cx| bench.notify(toast::success(said), cx),
        cx,
    );
}

/// Moves an entry to the org's store whose owners and admins approve its rules: it waits on
/// their list, still applying here meanwhile.
fn ask_admins(
    bench: &mut Workbench,
    folder: &str,
    id: u64,
    org: &str,
    cx: &mut Context<Workbench>,
) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(Store::Org),
            ..update(folder, id)
        });
    let said = t!("Sent to {org}'s admins", org = org);
    bench.report(
        asked,
        t!("It was not sent"),
        move |bench, _, cx| bench.notify(toast::success(said), cx),
        cx,
    );
}

/// Takes an entry back off the org's waiting list; it stays in the project's own store.
fn take_back(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(Store::Project),
            ..update(folder, id)
        });
    bench.report(
        asked,
        t!("It was not taken back"),
        |bench, _, cx| bench.notify(toast::success(t!("Taken back")), cx),
        cx,
    );
}

fn not_now(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            not_now: true,
            ..update(folder, id)
        });
    bench.report(
        asked,
        t!("It was not changed"),
        |bench, _, cx| bench.notify(toast::success(t!("Kept where it is")), cx),
        cx,
    );
}

fn retire(bench: &mut Workbench, folder: &str, id: u64, cx: &mut Context<Workbench>) {
    retire_as(bench, update(folder, id), cx);
}

/// Flips a rule or fact kept from a chat line between personal ("Yours") and this project.
pub(crate) fn flip_kept_scope(bench: &mut Workbench, rule: &KeptRule, cx: &mut Context<Workbench>) {
    let to = rule.store.other();
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(to),
            kept: true,
            words: (!rule.words.is_empty()).then(|| rule.words.clone()),
            ..update(&rule.project, rule.id)
        });
    let said = moved_toast(to, &rule.project, None);
    bench.report(
        asked,
        t!("It was not moved"),
        move |bench, _, cx| bench.notify(toast::success(said), cx),
        cx,
    );
}

/// Retires the rule or fact a chat line says it kept, under whatever number it has now.
pub(crate) fn undo_kept(bench: &mut Workbench, rule: &KeptRule, cx: &mut Context<Workbench>) {
    let kept = MemoryUpdateParams {
        kept: true,
        words: (!rule.words.is_empty()).then(|| rule.words.clone()),
        ..update(&rule.project, rule.id)
    };
    retire_as(bench, kept, cx);
}

fn retire_as(bench: &mut Workbench, entry: MemoryUpdateParams, cx: &mut Context<Workbench>) {
    let asked = bench
        .target()
        .request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            retire: true,
            ..entry
        });
    bench.report(
        asked,
        t!("It was not removed"),
        |bench, _, cx| bench.notify(toast::success(t!("Removed from the Playbook")), cx),
        cx,
    );
}

/// Brings back a rule of the person's that an agent took off the list or reworded, on the host
/// whose chat said so: kept again in its own words, which brings the set-aside rule back whole,
/// or put back to what it said before.
pub(crate) fn restore(
    bench: &mut Workbench,
    target: &Target,
    line: &RuleChange,
    cx: &mut Context<Workbench>,
) {
    if line.moved {
        let asked = target.request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
            store: Some(line.store.other()),
            kept: true,
            words: Some(line.text.clone()),
            ..update(&line.project, line.rule)
        });
        let back = moved_toast(line.store.other(), &line.project, None);
        bench.report(
            asked,
            t!("It was not moved back"),
            move |bench, _, cx| bench.notify(toast::success(back), cx),
            cx,
        );
        return;
    }
    let failed = t!("It was not brought back");
    let back = |bench: &mut Workbench, _, cx: &mut Context<Workbench>| {
        bench.notify(toast::success(t!("Back in the Playbook")), cx)
    };
    match &line.was {
        Some(was) => {
            let asked = target.request_typed::<call::MemoryUpdate>(MemoryUpdateParams {
                text: Some(was.clone()),
                kept: true,
                words: Some(line.text.clone()),
                ..update(&line.project, line.rule)
            });
            bench.report(asked, failed, back, cx);
        }
        None => {
            let asked = target.request_typed::<call::MemoryAdd>(MemoryAddParams {
                project: line.project.clone(),
                entry: NewMemory::Rule {
                    text: line.text.clone(),
                    goal: None,
                    sensitive: false,
                    store: line.store,
                    pinned: false,
                    supersedes: None,
                },
            });
            bench.report(asked, failed, back, cx);
        }
    }
}
