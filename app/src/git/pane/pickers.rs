use std::ops::Range;
use std::path::Path;

use gpui_kit::base::{Popover, Scrollbar, Selectable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, uniform_list, Anchor, AnyElement, App, Context, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyBinding, ParentElement, Render, ScrollHandle,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Subscription,
    UniformListScrollHandle, WeakEntity, Window,
};

use sikemux_view::git::DiscoveredRepo;

use super::{decoration, GitPane};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_2, TEXT_2XS, TEXT_3XS, TEXT_XS, TEXT_XS_H};
use crate::ui::list_picker::{self, Choose, Close, Dismiss, Next, PageDown, PageUp, Previous};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

const CONTEXT: &str = "GitBarPicker";
const PAGE_STEP: isize = 10;

pub fn install(cx: &mut App) {
    list_picker::bind(CONTEXT, list_picker::Tab::Steps, cx);
    cx.bind_keys([
        KeyBinding::new("pageup", PageUp, Some(CONTEXT)),
        KeyBinding::new("pagedown", PageDown, Some(CONTEXT)),
    ]);
}

pub(super) fn file_jump_popover(
    id: &'static str,
    trigger: impl Selectable + IntoElement + 'static,
    pane: WeakEntity<GitPane>,
) -> Popover {
    let key = SharedString::from(format!("{id}-menu"));
    Popover::new(key.clone())
        .anchor(Anchor::TopLeft)
        .offset(px(6.))
        .trigger(trigger)
        .content(move |_, window, cx| {
            let close = list_picker::dismiss(cx.entity());
            let pane = pane.clone();
            list_picker::view(key.clone(), window, cx, |window, cx| {
                FileJumpPicker::new(pane, close, window, cx)
            })
        })
}

pub(super) fn checkout_popover(
    trigger: impl Selectable + IntoElement + 'static,
    pane: WeakEntity<GitPane>,
    bench: WeakEntity<Workbench>,
    multi_repos: bool,
) -> Popover {
    let key = SharedString::from("git-branch-menu");
    Popover::new(key.clone())
        .anchor(Anchor::TopLeft)
        .offset(px(6.))
        .trigger(trigger)
        .content(move |_, window, cx| {
            let close = list_picker::dismiss(cx.entity());
            let (pane, bench) = (pane.clone(), bench.clone());
            list_picker::view(key.clone(), window, cx, |window, cx| {
                CheckoutPicker::new(pane, bench, multi_repos, close, window, cx)
            })
        })
}

struct FileJumpPicker {
    pane: WeakEntity<GitPane>,
    chosen: usize,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    close: Dismiss,
    _pane_sub: Option<Subscription>,
}

impl Focusable for FileJumpPicker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FileJumpPicker {
    fn new(
        pane: WeakEntity<GitPane>,
        close: Dismiss,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let pane_sub = pane
            .upgrade()
            .map(|entity| cx.observe(&entity, |_, _, cx| cx.notify()));
        Self {
            pane,
            chosen: 0,
            scroll: UniformListScrollHandle::new(),
            focus,
            close,
            _pane_sub: pane_sub,
        }
    }

    fn file_count(&self, cx: &App) -> usize {
        self.pane
            .upgrade()
            .map_or(0, |pane| pane.read(cx).review.file_count())
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.file_count(cx);
        if count > 0 {
            self.chosen = list_picker::stepped(self.chosen.min(count - 1), by, count);
            self.scroll
                .scroll_to_item(self.chosen, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        (self.close)(window, cx);
        let _ = self.pane.update(cx, |pane, cx| pane.jump_to(index, cx));
    }
}

impl Render for FileJumpPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 32.).clamp(260., 400.);
        let max_list_h = (f32::from(viewport.height) - 160.).clamp(140., 420.);
        let count = self.file_count(cx);
        if count > 0 && self.chosen >= count {
            self.chosen = count - 1;
        }
        let content_h = (count.max(1) as f32) * list_picker::ROW_HEIGHT;
        let list_h = content_h.min(max_list_h);
        let overflows = content_h > max_list_h;

        let list = if count == 0 {
            let t = Tokens::get(cx);
            div()
                .w_full()
                .h(px(list_picker::ROW_HEIGHT))
                .px(SPACE_2)
                .flex()
                .items_center()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(t!("No files"))
                .into_any_element()
        } else {
            let rows = uniform_list(
                "git-jump-files",
                count,
                cx.processor(|picker: &mut Self, range: Range<usize>, _, cx| {
                    let Some(pane) = picker.pane.upgrade() else {
                        return Vec::new();
                    };
                    let this = cx.entity();
                    let t = Tokens::get(cx).clone();
                    let pane = pane.read(cx);
                    range
                        .filter_map(|index| {
                            let file = pane.review.file_at(index)?;
                            let (dir, base) = match file.path.rsplit_once('/') {
                                Some((dir, base)) => (Some(dir.to_owned()), base.to_owned()),
                                None => (None, file.path.to_owned()),
                            };
                            let adds = file.adds;
                            let dels = file.dels;
                            let st = decoration(file.status, &t);
                            let picking = this.clone();
                            Some(
                                list_picker::row(
                                    ("git-jump-file", index),
                                    index,
                                    index == picker.chosen,
                                    &this,
                                    |list, at| list.chosen = at,
                                    cx,
                                )
                                .clicks(move |_, window, cx| {
                                    picking.update(cx, |picker, cx| picker.pick(index, window, cx));
                                })
                                .child(crate::file_icons::glyph(&base, 14., cx))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .items_center()
                                        .gap(SPACE_2)
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_shrink(1.)
                                                .truncate()
                                                .text_size(theme::ui_text(TEXT_XS_H))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.text_primary)
                                                .child(base),
                                        )
                                        .when_some(dir, |group, dir| {
                                            group.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(theme::ui_text(TEXT_2XS))
                                                    .text_color(t.text_tertiary)
                                                    .child(dir),
                                            )
                                        }),
                                )
                                .when(adds > 0 || dels > 0, |row| {
                                    row.child(
                                        div()
                                            .flex_none()
                                            .whitespace_nowrap()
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
                                            .whitespace_nowrap()
                                            .w(px(12.))
                                            .text_center()
                                            .text_size(theme::ui_text(TEXT_2XS))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(colour)
                                            .child(letter),
                                    )
                                })
                                .into_any_element(),
                            )
                        })
                        .collect::<Vec<AnyElement>>()
                }),
            )
            .size_full()
            .track_scroll(&self.scroll);

            div()
                .relative()
                .w_full()
                .min_w_0()
                .h(px(list_h))
                .overflow_hidden()
                .child(rows)
                .when(overflows, |wrap| {
                    wrap.child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .child(Scrollbar::vertical(&self.scroll)),
                    )
                })
                .into_any_element()
        };

        list_picker::popup(width, cx)
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|picker, _: &Previous, _, cx| picker.step(-1, cx)))
            .on_action(cx.listener(|picker, _: &Next, _, cx| picker.step(1, cx)))
            .on_action(cx.listener(|picker, _: &PageUp, _, cx| picker.step(-PAGE_STEP, cx)))
            .on_action(cx.listener(|picker, _: &PageDown, _, cx| picker.step(PAGE_STEP, cx)))
            .on_action(cx.listener(|picker, _: &Choose, window, cx| {
                if picker.file_count(cx) > 0 {
                    picker.pick(picker.chosen, window, cx);
                }
            }))
            .on_action(cx.listener(|picker, _: &Close, window, cx| (picker.close)(window, cx)))
            .child(list)
    }
}

/// How tall the repositories under the worktrees grow before they scroll.
const REPOS_HEIGHT: f32 = 5.5 * list_picker::ROW_HEIGHT;

struct CheckoutPicker {
    pane: WeakEntity<GitPane>,
    bench: WeakEntity<Workbench>,
    multi_repos: bool,
    chosen: usize,
    scroll: UniformListScrollHandle,
    repos_scroll: ScrollHandle,
    focus: FocusHandle,
    close: Dismiss,
    _pane_sub: Option<Subscription>,
}

impl Focusable for CheckoutPicker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl CheckoutPicker {
    fn new(
        pane: WeakEntity<GitPane>,
        bench: WeakEntity<Workbench>,
        multi_repos: bool,
        close: Dismiss,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let scroll = UniformListScrollHandle::new();
        let (chosen, pane_sub) = match pane.upgrade() {
            Some(entity) => {
                let current_index = {
                    let pane = entity.read(cx);
                    pane.worktrees
                        .iter()
                        .position(|wt| Path::new(&wt.path) == Path::new(&pane.repo))
                        .unwrap_or(0)
                };
                scroll.scroll_to_item(current_index, ScrollStrategy::Nearest);
                let sub = cx.observe(&entity, |_, _, cx| cx.notify());
                (current_index, Some(sub))
            }
            None => (0, None),
        };
        Self {
            pane,
            bench,
            multi_repos,
            chosen,
            scroll,
            repos_scroll: ScrollHandle::new(),
            focus,
            close,
            _pane_sub: pane_sub,
        }
    }

    fn worktree_count(&self, cx: &App) -> usize {
        self.pane
            .upgrade()
            .map_or(0, |pane| pane.read(cx).worktrees.len())
    }

    /// The project's repositories, listed under the worktrees when there is more than one.
    fn repos(&self, cx: &App) -> Vec<DiscoveredRepo> {
        (self.bench.upgrade().filter(|_| self.multi_repos))
            .and_then(|bench| bench.read(cx).git_repos().cloned())
            .unwrap_or_default()
    }

    fn total_count(&self, cx: &App) -> usize {
        self.worktree_count(cx) + self.repos(cx).len() + usize::from(self.multi_repos)
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let total = self.total_count(cx);
        if total > 0 {
            self.chosen = list_picker::stepped(self.chosen.min(total - 1), by, total);
            let worktrees = self.worktree_count(cx);
            if self.chosen < worktrees {
                self.scroll
                    .scroll_to_item(self.chosen, ScrollStrategy::Nearest);
            } else {
                self.repos_scroll.scroll_to_item(self.chosen - worktrees);
            }
        }
        cx.notify();
    }

    fn pick_worktree(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        (self.close)(window, cx);
        let _ = self
            .pane
            .update(cx, |pane, cx| pane.switch_checkout(path, cx));
    }

    fn pick_repo(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        (self.close)(window, cx);
        let _ = (self.bench).update(cx, |bench, cx| bench.pick_git_repo(path, cx));
    }

    fn pick_all_repos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.close)(window, cx);
        let _ = self.bench.update(cx, |bench, cx| bench.list_git_repos(cx));
    }
}

impl Render for CheckoutPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 32.).clamp(240., 340.);
        let repos = self.repos(cx);
        let repos_h = (repos.len() as f32 * list_picker::ROW_HEIGHT).min(REPOS_HEIGHT);
        let footer_h = if self.multi_repos { 40. + repos_h } else { 0. };
        let max_list_h = (f32::from(viewport.height) - 160. - footer_h).clamp(112., 360.);
        let worktrees = self.worktree_count(cx);
        let all_repos = worktrees + repos.len();
        let total = self.total_count(cx);
        if total > 0 && self.chosen >= total {
            self.chosen = total - 1;
        }
        let content_h = (worktrees as f32) * list_picker::ROW_HEIGHT;
        let list_h = content_h.min(max_list_h);
        let overflows = content_h > max_list_h;

        let t = Tokens::get(cx).clone();
        let this = cx.entity();

        let list = (worktrees > 0).then(|| {
            let rows = uniform_list(
                "git-branch-items",
                worktrees,
                cx.processor(|picker: &mut Self, range: Range<usize>, _, cx| {
                    let Some(pane) = picker.pane.upgrade() else {
                        return Vec::new();
                    };
                    let this = cx.entity();
                    let t = Tokens::get(cx).clone();
                    let pane = pane.read(cx);
                    range
                        .filter_map(|index| {
                            let wt = pane.worktrees.get(index)?;
                            let name = wt
                                .branch
                                .clone()
                                .unwrap_or_else(|| t!("detached").to_owned());
                            let where_text = pane.worktree_label(wt, cx);
                            let is_main =
                                wt.is_main || Path::new(&wt.path) == Path::new(&pane.project_repo);
                            let current = Path::new(&wt.path) == Path::new(&pane.repo);
                            let next_path = wt.path.clone();
                            let picking = this.clone();
                            Some(
                                list_picker::row(
                                    ("git-branch-item", index),
                                    index,
                                    index == picker.chosen,
                                    &this,
                                    |list, at| list.chosen = at,
                                    cx,
                                )
                                .clicks(move |_, window, cx| {
                                    let next = next_path.clone();
                                    picking.update(cx, |picker, cx| {
                                        picker.pick_worktree(next, window, cx)
                                    });
                                })
                                .child(
                                    ui::icon(if is_main { Icon::Git } else { Icon::Checkout }, 13.)
                                        .flex_none()
                                        .text_color(t.text_tertiary),
                                )
                                .child(list_picker::label(name, current, cx))
                                .child(list_picker::detail(where_text, cx))
                                .when(current, |row| row.child(list_picker::check(cx)))
                                .into_any_element(),
                            )
                        })
                        .collect::<Vec<AnyElement>>()
                }),
            )
            .size_full()
            .track_scroll(&self.scroll);

            div()
                .relative()
                .w_full()
                .min_w_0()
                .h(px(list_h))
                .overflow_hidden()
                .child(rows)
                .when(overflows, |wrap| {
                    wrap.child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .child(Scrollbar::vertical(&self.scroll)),
                    )
                })
        });

        let footer = self.multi_repos.then(|| {
            let picking = this.clone();
            let opened = self
                .pane
                .upgrade()
                .map(|pane| pane.read(cx).project_repo.clone());
            let rows = repos.into_iter().enumerate().map(|(index, repo)| {
                let current = opened.as_deref() == Some(repo.path.as_str());
                let picking = this.clone();
                let path = repo.path;
                list_picker::row(
                    ("git-branch-repo", index),
                    worktrees + index,
                    self.chosen == worktrees + index,
                    &this,
                    |list, at| list.chosen = at,
                    cx,
                )
                .clicks(move |_, window, cx| {
                    let path = path.clone();
                    picking.update(cx, |picker, cx| picker.pick_repo(path, window, cx));
                })
                .child(
                    ui::icon(Icon::Git, 13.)
                        .flex_none()
                        .text_color(t.text_tertiary),
                )
                .child(list_picker::label(repo.name, current, cx))
                .child(list_picker::detail(repo.branch, cx))
                .when(current, |row| row.child(list_picker::check(cx)))
            });
            let rows = div()
                .id("git-branch-repos")
                .w_full()
                .min_w_0()
                .max_h(px(REPOS_HEIGHT))
                .overflow_y_scroll()
                .track_scroll(&self.repos_scroll)
                .children(rows);
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(crate::theme::SPACE_1)
                .when(worktrees > 0, |col| {
                    col.child(div().w_full().h(crate::theme::border()).bg(t.border))
                })
                .child(rows)
                .child(
                    list_picker::row(
                        "git-branch-all-repos",
                        all_repos,
                        self.chosen == all_repos,
                        &this,
                        |list, at| list.chosen = at,
                        cx,
                    )
                    .clicks(move |_, window, cx| {
                        picking.update(cx, |picker, cx| picker.pick_all_repos(window, cx));
                    })
                    .child(
                        ui::icon(Icon::Folder, 13.)
                            .flex_none()
                            .text_color(t.text_tertiary),
                    )
                    .child(list_picker::label(
                        t!("All repositories…"),
                        false,
                        cx,
                    )),
                )
        });

        list_picker::popup(width, cx)
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|picker, _: &Previous, _, cx| picker.step(-1, cx)))
            .on_action(cx.listener(|picker, _: &Next, _, cx| picker.step(1, cx)))
            .on_action(cx.listener(|picker, _: &PageUp, _, cx| picker.step(-PAGE_STEP, cx)))
            .on_action(cx.listener(|picker, _: &PageDown, _, cx| picker.step(PAGE_STEP, cx)))
            .on_action(cx.listener(|picker, _: &Choose, window, cx| {
                let worktrees = picker.worktree_count(cx);
                if picker.chosen < worktrees {
                    let path = picker.pane.upgrade().and_then(|pane| {
                        pane.read(cx)
                            .worktrees
                            .get(picker.chosen)
                            .map(|wt| wt.path.clone())
                    });
                    if let Some(path) = path {
                        picker.pick_worktree(path, window, cx);
                    }
                } else if let Some(repo) = picker.repos(cx).get(picker.chosen - worktrees) {
                    picker.pick_repo(repo.path.clone(), window, cx);
                } else if picker.multi_repos {
                    picker.pick_all_repos(window, cx);
                }
            }))
            .on_action(cx.listener(|picker, _: &Close, window, cx| (picker.close)(window, cx)))
            .children(list)
            .children(footer)
    }
}
