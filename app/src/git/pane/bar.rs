//! The single borderless top bar of Option B · Stream: checkout switcher, Changes N ⌄
//! file-jump popover, ↑M to-push tab, Unified/Split icon toggles, fold all, Fetch,
//! conditional Pull/Push/In sync state, and Create PR / PR #N.

use std::path::Path;

use gpui_kit::base::{Button as BaseButton, Selectable};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, Anchor, AnyElement, App, Context, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled,
    Window,
};
use sikemux_agents::git::status::GitChange;

use super::{decoration, is_default_branch, plural, BusyOp, DiffMode, GitPane, Scope};
use crate::icons::Icon;
use crate::theme::{
    self, radius_2, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_3XS, TEXT_XS,
    TEXT_XS_H,
};
use crate::ui::{self, Clicks};

const BAR_HEIGHT: f32 = 44.;

type PaneAction = Box<dyn Fn(&mut GitPane, &mut Context<GitPane>)>;

impl GitPane {
    pub(super) fn top_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = Tokens::get(cx).clone();
        let view = cx.entity();
        let status = self.status_ok();
        let branch = status
            .map(|s| s.branch.clone())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| t!("HEAD").to_owned());
        let ahead = status.map_or(0, |s| s.ahead.max(0) as usize);
        let behind = status.map_or(0, |s| s.behind.max(0) as usize);
        let has_upstream = status.is_some_and(|s| s.upstream.is_some());
        let work_count = self.changed_files().len();
        let stream_count = self.review.file_count();
        let (adds, dels) = self.review.totals();
        let narrow_900 = self.narrow_900();
        let narrow_760 = self.narrow_760();
        let narrow_660 = self.narrow_660();
        let all_folded = self.review.all_folded();

        let width_watch = {
            let view = view.clone();
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    let w = f32::from(bounds.size.width);
                    let changed = view.update(cx, |pane, _| pane.set_width(w));
                    if changed {
                        ui::redraw_after_paint(window, cx);
                    }
                },
            )
            .absolute()
            .inset_0()
        };

        let branch_chip = self.branch_switcher(&branch, narrow_760, cx);
        let scope_tabs = self.scope_tabs(work_count, ahead, narrow_760, cx);
        let totals = (!narrow_900 && stream_count > 0 && (adds > 0 || dels > 0)).then(|| {
            div()
                .flex_none()
                .ml(px(10.))
                .flex()
                .items_center()
                .gap(px(6.))
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS))
                .when(adds > 0, |pm| {
                    pm.child(div().text_color(t.git_added).child(format!("+{adds}")))
                })
                .when(dels > 0, |pm| {
                    pm.child(div().text_color(t.git_deleted).child(format!("−{dels}")))
                })
        });

        let view_controls = (stream_count > 0).then(|| {
            let mode = self.review.mode();
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(
                    ui::IconButton::new("git-mode-unified", Icon::Rows2, t!("Unified diff"))
                        .glyph(14.)
                        .quiet(false)
                        .pressed(mode == DiffMode::Unified)
                        .on_click(cx.listener(|pane, _, _, cx| {
                            pane.review.set_mode(DiffMode::Unified);
                            cx.notify();
                        })),
                )
                .child(
                    ui::IconButton::new("git-mode-split", Icon::Columns2, t!("Split diff"))
                        .glyph(14.)
                        .quiet(false)
                        .pressed(mode == DiffMode::Split)
                        .on_click(cx.listener(|pane, _, _, cx| {
                            pane.review.set_mode(DiffMode::Split);
                            cx.notify();
                        })),
                )
                .child(
                    ui::IconButton::new(
                        "git-fold-all",
                        if all_folded {
                            Icon::ExpandAll
                        } else {
                            Icon::CollapseAll
                        },
                        if all_folded {
                            t!("Unfold all")
                        } else {
                            t!("Fold all")
                        },
                    )
                    .glyph(14.)
                    .quiet(false)
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        pane.review.fold_all(!all_folded);
                        cx.notify();
                    })),
                )
                .child(
                    div()
                        .flex_none()
                        .w(crate::theme::border())
                        .h(px(14.))
                        .mx(if narrow_760 { SPACE_1 } else { SPACE_2 })
                        .bg(t.border),
                )
        });

        let sync = self.sync_controls(
            &branch,
            ahead,
            behind,
            has_upstream,
            narrow_760,
            narrow_660,
            cx,
        );

        div()
            .relative()
            .flex_none()
            .h(px(BAR_HEIGHT))
            .px(if narrow_660 { SPACE_2 } else { SPACE_2H })
            .border_b(crate::theme::border())
            .border_color(t.border)
            .flex()
            .items_center()
            .gap(if narrow_660 { px(2.) } else { SPACE_1 })
            .font_family(theme::ui_font())
            .child(width_watch)
            .child(branch_chip)
            .children(scope_tabs)
            .children(totals)
            .child(div().flex_1())
            .children(view_controls)
            .child(sync)
            .into_any_element()
    }

    fn branch_switcher(
        &self,
        branch: &str,
        narrow_760: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = Tokens::get(cx).clone();
        let is_wt = self.is_worktree();
        let where_label = (!narrow_760)
            .then(|| self.current_worktree_where(cx))
            .flatten();
        let multi_repos = self
            .bench
            .upgrade()
            .is_some_and(|bench| bench.read(cx).git_repos().is_some());
        let has_menu = self.worktrees.len() > 1 || multi_repos;
        let glyph = if is_wt { Icon::Checkout } else { Icon::Git };
        let trigger = BarChip {
            id: "git-branch-chip".into(),
            selected: false,
            active: false,
            next: false,
            disabled: false,
            tip: if has_menu {
                Some(
                    if is_wt {
                        t!("Agent worktree · switch checkout")
                    } else {
                        t!("Project folder · switch checkout")
                    }
                    .into(),
                )
            } else {
                None
            },
            body: div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(ui::icon(glyph, 13.).text_color(t.text_tertiary))
                .child(
                    div()
                        .max_w(px(180.))
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(theme::ui_text(13.))
                        .text_color(t.text_primary)
                        .child(branch.to_owned()),
                )
                .when_some(where_label, |chip, label| {
                    chip.child(
                        div()
                            .text_size(theme::ui_text(TEXT_2XS))
                            .text_color(t.text_tertiary)
                            .child(label),
                    )
                })
                .when(has_menu, |chip| {
                    chip.child(ui::icon(Icon::ChevronDown, 11.).text_color(t.text_tertiary))
                })
                .into_any_element(),
        };
        if !has_menu {
            return trigger.into_any_element();
        }
        let view = cx.entity().downgrade();
        let bench = self.bench.clone();
        let worktrees = self.worktrees.clone();
        let current = self.repo.clone();
        let labels: Vec<(String, String, SharedString, bool)> = worktrees
            .iter()
            .map(|wt| {
                let name = wt
                    .branch
                    .clone()
                    .unwrap_or_else(|| t!("detached").to_owned());
                let where_text = self.worktree_label(wt, cx);
                let is_main = wt.is_main || Path::new(&wt.path) == Path::new(&self.project_repo);
                (wt.path.clone(), name, where_text, is_main)
            })
            .collect();
        ui::menu_button(
            "git-branch-menu",
            Anchor::TopLeft,
            trigger,
            move |mut popup: PopupMenu, _, cx| {
                for (path, name, where_text, is_main) in &labels {
                    let chosen = Path::new(path) == Path::new(&current);
                    let switching = view.clone();
                    let next_path = path.clone();
                    popup = popup.item(
                        ui::MenuRow::new(name.clone())
                            .icon(if *is_main { Icon::Git } else { Icon::Checkout })
                            .hint(where_text.clone())
                            .chosen(chosen)
                            .item(cx)
                            .on_click(move |_, _, cx| {
                                let next = next_path.clone();
                                let _ =
                                    switching.update(cx, |pane, cx| pane.switch_checkout(next, cx));
                            }),
                    );
                }
                if multi_repos {
                    let bench = bench.clone();
                    popup = popup.separator().item(
                        ui::MenuRow::new(t!("All repositories…"))
                            .icon(Icon::Folder)
                            .item(cx)
                            .on_click(move |_, _, cx| {
                                let _ = bench.update(cx, |bench, cx| bench.list_git_repos(cx));
                            }),
                    );
                }
                popup
            },
        )
        .into_any_element()
    }

    fn scope_tabs(
        &self,
        work_count: usize,
        ahead: usize,
        narrow_760: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let is_commit = matches!(self.scope, Scope::Commit(_));
        if work_count == 0 && ahead == 0 && !is_commit {
            return None;
        }
        let t = Tokens::get(cx).clone();
        let view = cx.entity().downgrade();
        let active_is_work = self.scope == Scope::Changes;
        let active_is_push = self.scope == Scope::ToPush;

        let make_jump_tab = |id: &'static str,
                             body: AnyElement,
                             active: bool,
                             can_jump: bool,
                             tip: Option<SharedString>,
                             on_switch: PaneAction|
         -> AnyElement {
            let chip = BarChip {
                id: id.into(),
                selected: false,
                active,
                next: false,
                disabled: false,
                tip,
                body,
            };
            if active && can_jump {
                let items_data: Vec<(usize, String, GitChange, usize, usize)> = self
                    .review
                    .files()
                    .map(|f| (f.index, f.path.to_owned(), f.status, f.adds, f.dels))
                    .collect();
                let jumping = view.clone();
                ui::menu_button(
                    SharedString::from(format!("{id}-menu")),
                    Anchor::TopLeft,
                    chip,
                    move |mut popup: PopupMenu, _, _| {
                        popup = popup.min_w(px(320.));
                        for (index, path, status, adds, dels) in &items_data {
                            let (dir, base) = match path.rsplit_once('/') {
                                Some((d, b)) => (Some(d.to_owned()), b.to_owned()),
                                None => (None, path.clone()),
                            };
                            let (idx, status, adds, dels) = (*index, *status, *adds, *dels);
                            let jumping = jumping.clone();
                            let file_icon = base.clone();
                            popup = popup.item(
                                PopupMenuItem::element(move |_, cx| {
                                    let t = Tokens::get(cx);
                                    let st = decoration(status, t);
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .gap(SPACE_2)
                                        .child(crate::file_icons::glyph(&file_icon, 14., cx))
                                        .child(
                                            div()
                                                .flex_none()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.text_primary)
                                                .child(base.clone()),
                                        )
                                        .when_some(dir.clone(), |row, dir| {
                                            row.child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(theme::ui_text(TEXT_2XS))
                                                    .text_color(t.text_tertiary)
                                                    .child(dir),
                                            )
                                        })
                                        .child(div().flex_1())
                                        .when(adds > 0 || dels > 0, |row| {
                                            row.child(
                                                div()
                                                    .flex_none()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.))
                                                    .font_family(theme::mono_font())
                                                    .text_size(theme::ui_text(TEXT_3XS))
                                                    .when(adds > 0, |pm| {
                                                        pm.child(
                                                            div()
                                                                .text_color(t.git_added)
                                                                .child(format!("+{adds}")),
                                                        )
                                                    })
                                                    .when(dels > 0, |pm| {
                                                        pm.child(
                                                            div()
                                                                .text_color(t.git_deleted)
                                                                .child(format!("−{dels}")),
                                                        )
                                                    }),
                                            )
                                        })
                                        .when_some(st, |row, (letter, colour, _)| {
                                            row.child(
                                                div()
                                                    .flex_none()
                                                    .w(px(12.))
                                                    .text_center()
                                                    .text_size(theme::ui_text(TEXT_2XS))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(colour)
                                                    .child(letter),
                                            )
                                        })
                                })
                                .on_click(move |_, _, cx| {
                                    let _ = jumping.update(cx, |pane, cx| pane.jump_to(idx, cx));
                                }),
                            );
                        }
                        popup
                    },
                )
                .into_any_element()
            } else {
                let switching = view.clone();
                div()
                    .id(SharedString::from(format!("{id}-wrap")))
                    .clicks(move |_, _, cx| {
                        let _ = switching.update(cx, |pane, cx| on_switch(pane, cx));
                    })
                    .child(chip)
                    .into_any_element()
            }
        };

        let work_can_jump = active_is_work && self.review.file_count() > 0;
        let work_body = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(theme::ui_text(TEXT_XS_H))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if active_is_work {
                        t.text_primary
                    } else {
                        t.text_tertiary
                    })
                    .child(t!("Changes")),
            )
            .when(work_count > 0, |tab| {
                tab.child(
                    div()
                        .font_family(theme::mono_font())
                        .text_size(theme::ui_text(TEXT_2XS))
                        .text_color(if active_is_work {
                            t.text_secondary
                        } else {
                            t.text_tertiary
                        })
                        .child(work_count.to_string()),
                )
            })
            .when(work_can_jump, |tab| {
                tab.child(ui::icon(Icon::ChevronDown, 11.).text_color(t.text_tertiary))
            })
            .into_any_element();
        let work_tab = make_jump_tab(
            "git-tab-work",
            work_body,
            active_is_work,
            work_can_jump,
            if work_can_jump {
                Some(t!("Jump to a file").into())
            } else if !active_is_work {
                Some(t!("Uncommitted changes").into())
            } else {
                None
            },
            Box::new(|pane, cx| pane.set_scope(Scope::Changes, cx)),
        );

        let push_tab = (ahead > 0).then(|| {
            let push_can_jump = active_is_push && self.review.file_count() > 0;
            let push_body = div()
                .flex()
                .items_center()
                .gap(px(3.))
                .when(!active_is_push, |tab| tab.opacity(0.8))
                .child(ui::icon(Icon::ArrowUp, 11.).text_color(t.live))
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_XS))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.live)
                        .child(ahead.to_string()),
                )
                .when(push_can_jump, |tab| {
                    tab.child(ui::icon(Icon::ChevronDown, 11.).text_color(t.text_tertiary))
                })
                .into_any_element();
            make_jump_tab(
                "git-tab-push",
                push_body,
                active_is_push,
                push_can_jump,
                Some(if push_can_jump {
                    t!("Jump to a file").into()
                } else {
                    t!("{n} to push", n = plural(ahead, "commit")).into()
                }),
                Box::new(|pane, cx| pane.set_scope(Scope::ToPush, cx)),
            )
        });

        let commit_tab = match &self.scope {
            Scope::Commit(hash) => {
                let short: String = hash.chars().take(7).collect();
                let can_jump = self.review.file_count() > 0;
                let commit_body = div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(ui::icon(Icon::Commit, 12.).text_color(t.text_tertiary))
                    .child(
                        div()
                            .font_family(theme::mono_font())
                            .text_size(theme::ui_text(TEXT_2XS))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .child(short),
                    )
                    .when(can_jump, |tab| {
                        tab.child(ui::icon(Icon::ChevronDown, 11.).text_color(t.text_tertiary))
                    })
                    .into_any_element();
                Some(make_jump_tab(
                    "git-tab-commit",
                    commit_body,
                    true,
                    can_jump,
                    can_jump.then(|| t!("Jump to a file").into()),
                    Box::new(|_, _| {}),
                ))
            }
            _ => None,
        };

        Some(
            div()
                .flex_none()
                .ml(if narrow_760 { SPACE_1 } else { SPACE_2 })
                .flex()
                .items_center()
                .gap(px(2.))
                .child(work_tab)
                .children(push_tab)
                .children(commit_tab)
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_controls(
        &self,
        branch: &str,
        ahead: usize,
        behind: usize,
        has_upstream: bool,
        narrow_760: bool,
        narrow_660: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = Tokens::get(cx).clone();
        let busy = self.busy;
        let open_pr = self.open_pull(cx);
        let default_branch = is_default_branch(branch);
        let can_push = ahead > 0 || (!has_upstream && !branch.is_empty());
        let remote = self
            .status_ok()
            .and_then(|s| s.upstream.clone())
            .unwrap_or_else(|| format!("origin/{branch}"));

        let next_step = if behind > 0 {
            Some(BusyOp::Pull)
        } else if can_push {
            Some(BusyOp::Push)
        } else if open_pr.is_none() && !default_branch && !branch.is_empty() {
            Some(BusyOp::Pr)
        } else {
            None
        };

        let fetch_btn: AnyElement = if busy == Some(BusyOp::Fetch) {
            div()
                .size(px(26.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(ui::working(13., t.warn))
                .into_any_element()
        } else {
            let tip = t!("Fetched {ago} · fetch now", ago = self.fetched_label());
            ui::IconButton::new("git-fetch", Icon::Fetch, tip)
                .glyph(13.)
                .quiet(false)
                .disabled(busy.is_some())
                .on_click(cx.listener(|pane, _, _, cx| pane.fetch(cx)))
                .into_any_element()
        };

        let sync_badge: Option<AnyElement> = if busy == Some(BusyOp::Sync) {
            Some(
                div()
                    .h(px(26.))
                    .px(SPACE_2)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .text_size(theme::ui_text(TEXT_XS))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.warn)
                    .child(ui::working(12., t.warn))
                    .child(t!("Syncing…"))
                    .into_any_element(),
            )
        } else if ahead == 0 && behind == 0 && has_upstream {
            Some(
                div()
                    .id("git-in-sync")
                    .h(px(26.))
                    .pl(SPACE_1)
                    .pr(SPACE_2)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .text_size(theme::ui_text(TEXT_XS))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_tertiary)
                    .tooltip(ui::tooltip(t!("Up to date with {remote}", remote = remote)))
                    .child(ui::icon(Icon::Check, 12.).text_color(t.live))
                    .child(t!("In sync"))
                    .into_any_element(),
            )
        } else {
            None
        };

        let pull_btn = (behind > 0).then(|| {
            let is_busy = busy == Some(BusyOp::Pull);
            let is_next = next_step == Some(BusyOp::Pull);
            let body = if is_busy {
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .text_size(theme::ui_text(TEXT_XS_H))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.warn)
                    .child(ui::working(12., t.warn))
                    .child(t!("Pulling…"))
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(ui::icon(Icon::Pull, 13.).text_color(if is_next {
                        t.text_primary
                    } else {
                        t.text_tertiary
                    }))
                    .when(!narrow_660, |btn| {
                        btn.child(
                            div()
                                .text_size(theme::ui_text(TEXT_XS_H))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_next {
                                    t.text_primary
                                } else {
                                    t.text_secondary
                                })
                                .child(t!("Pull")),
                        )
                    })
                    .child(
                        div()
                            .text_size(theme::ui_text(TEXT_2XS))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.warn)
                            .child(behind.to_string()),
                    )
                    .into_any_element()
            };
            div()
                .id("git-pull-wrap")
                .when(busy.is_none(), |el| {
                    el.clicks(cx.listener(|pane, _, _, cx| pane.pull(cx)))
                })
                .child(BarChip {
                    id: "git-pull".into(),
                    selected: false,
                    active: false,
                    next: is_next && !is_busy,
                    disabled: busy.is_some() && !is_busy,
                    tip: Some(
                        t!(
                            "{n} on {remote} to pull",
                            n = plural(behind, "commit"),
                            remote = remote
                        )
                        .into(),
                    ),
                    body,
                })
        });

        let push_btn = can_push.then(|| {
            let is_busy = busy == Some(BusyOp::Push);
            let is_next = next_step == Some(BusyOp::Push);
            let tip: SharedString = if behind > 0 {
                t!(
                    "Pull first, then push {n}",
                    n = plural(ahead.max(1), "commit")
                )
                .into()
            } else if !has_upstream {
                t!("Publish {branch} to origin", branch = branch).into()
            } else {
                t!(
                    "Push {n} to {remote}",
                    n = plural(ahead, "commit"),
                    remote = remote
                )
                .into()
            };
            let body = if is_busy {
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .text_size(theme::ui_text(TEXT_XS_H))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.warn)
                    .child(ui::working(12., t.warn))
                    .child(t!("Pushing…"))
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(ui::icon(Icon::Push, 13.).text_color(if is_next {
                        t.text_primary
                    } else {
                        t.text_tertiary
                    }))
                    .when(!narrow_660, |btn| {
                        btn.child(
                            div()
                                .text_size(theme::ui_text(TEXT_XS_H))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_next {
                                    t.text_primary
                                } else {
                                    t.text_secondary
                                })
                                .child(if has_upstream {
                                    t!("Push")
                                } else {
                                    t!("Publish")
                                }),
                        )
                    })
                    .when(ahead > 0, |btn| {
                        btn.child(
                            div()
                                .text_size(theme::ui_text(TEXT_2XS))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.live)
                                .child(ahead.to_string()),
                        )
                    })
                    .into_any_element()
            };
            div()
                .id("git-push-wrap")
                .when(busy.is_none(), |el| {
                    el.clicks(cx.listener(|pane, _, _, cx| pane.push(cx)))
                })
                .child(BarChip {
                    id: "git-push".into(),
                    selected: false,
                    active: false,
                    next: is_next && !is_busy,
                    disabled: busy.is_some() && !is_busy,
                    tip: Some(tip),
                    body,
                })
        });

        let pr_btn = (open_pr.is_some() || (!default_branch && !branch.is_empty())).then(|| {
            let is_busy = busy == Some(BusyOp::Pr);
            let is_next = next_step == Some(BusyOp::Pr);
            let tip: SharedString = match &open_pr {
                Some(pull) => t!("#{n} · {title}", n = pull.number, title = pull.title).into(),
                None => t!("Open a pull request").into(),
            };
            let body = if is_busy {
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .text_size(theme::ui_text(TEXT_XS_H))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.warn)
                    .child(ui::working(12., t.warn))
                    .child(t!("Opening…"))
                    .into_any_element()
            } else if let Some(pull) = &open_pr {
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(ui::icon(Icon::PullRequest, 13.).text_color(t.live))
                    .child(
                        div()
                            .text_size(theme::ui_text(TEXT_XS_H))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_secondary)
                            .child(format!("PR #{}", pull.number)),
                    )
                    .child(ui::icon(Icon::ExternalLink, 11.).text_color(t.text_tertiary))
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(ui::icon(Icon::PullRequest, 13.).text_color(if is_next {
                        t.text_primary
                    } else {
                        t.text_tertiary
                    }))
                    .child(
                        div()
                            .text_size(theme::ui_text(TEXT_XS_H))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_next {
                                t.text_primary
                            } else {
                                t.text_secondary
                            })
                            .child(if narrow_760 {
                                t!("PR")
                            } else {
                                t!("Create PR")
                            }),
                    )
                    .into_any_element()
            };
            div()
                .id("git-pr-wrap")
                .when(busy.is_none(), |el| {
                    el.clicks(cx.listener(|pane, _, _, cx| pane.pull_request(cx)))
                })
                .child(BarChip {
                    id: "git-pr".into(),
                    selected: false,
                    active: false,
                    next: is_next && !is_busy,
                    disabled: busy.is_some() && !is_busy,
                    tip: Some(tip),
                    body,
                })
        });

        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(if narrow_660 { px(2.) } else { SPACE_1 })
            .child(fetch_btn)
            .children(sync_badge)
            .children(pull_btn)
            .children(push_btn)
            .children(pr_btn)
            .into_any_element()
    }
}

/// A borderless top-bar button/tab that doubles as a `ui::menu_button` trigger.
#[derive(IntoElement)]
struct BarChip {
    id: SharedString,
    selected: bool,
    active: bool,
    next: bool,
    disabled: bool,
    tip: Option<SharedString>,
    body: AnyElement,
}

impl Selectable for BarChip {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl RenderOnce for BarChip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let bg = if self.active || self.selected {
            t.surface_chosen
        } else if self.next {
            t.surface_hover
        } else {
            Hsla::transparent_black()
        };
        let hover_bg = if self.active || self.selected || self.next {
            t.surface_active
        } else {
            t.surface_hover
        };
        BaseButton::new(self.id)
            .selected(self.selected)
            .disabled(self.disabled)
            .flex_none()
            .h(px(26.))
            .px(px(9.))
            .rounded(radius_2())
            .bg(bg)
            .flex()
            .items_center()
            .whitespace_nowrap()
            .when(self.disabled, |btn| btn.opacity(0.4))
            .when(!self.disabled, |btn| {
                btn.cursor_pointer().hover(move |style| style.bg(hover_bg))
            })
            .when_some(self.tip, |btn, tip| btn.tooltip(ui::tooltip(tip)))
            .child(self.body)
    }
}
