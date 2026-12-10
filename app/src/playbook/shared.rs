use std::time::Duration;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnimationExt, AnyElement, App, AppContext, Context, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window,
};
use sikemux_calls::call;
use sikemux_calls::space_context::{SetProjectCardParams, SpaceContextParams};
use sikemux_view::space_context::{ProjectCardView, SpaceContextView};

use super::section_head;
use crate::icons::Icon;
use crate::theme::{self, Tokens, TEXT_2XS, TEXT_2XS_H, TEXT_3XS_H, TEXT_SM, TEXT_XS};
use crate::ui::{self, Clicks, IconButton};
use crate::workbench::Workbench;

const MISSION_MAX: usize = 72;
const OWNED_MAX: usize = 5;
const NAME_WIDTH: f32 = 112.;
const GUTTER: f32 = 35.5;
const TICK: Duration = Duration::from_millis(1400);
const FLASH: Duration = Duration::from_millis(1100);
const CARD_ROW: &str = "shared-card-chip";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Mission,
    Owned,
}

pub(super) struct Editing {
    project: String,
    part: Part,
    input: Entity<InputState>,
    _changes: Subscription,
}

#[derive(Default)]
pub(super) struct Shared {
    pub(super) context: Option<SpaceContextView>,
    preview_open: bool,
    editing: Option<Editing>,
    ticks: u32,
    flashed: Option<(String, Part, u32)>,
}

impl Shared {
    fn take(&mut self, next: Option<SpaceContextView>) {
        let before = self.context.as_ref().map(|c| c.preview_tokens);
        let after = next.as_ref().map(|c| c.preview_tokens);
        if before.is_some() && after.is_some() && before != after {
            self.ticks += 1;
        }
        self.context = next;
    }
}

fn card_matches(card: &ProjectCardView, query: &str) -> bool {
    query.is_empty()
        || card.name.to_lowercase().contains(query)
        || card.slug.to_lowercase().contains(query)
        || card.mission.to_lowercase().contains(query)
        || card
            .owned_names
            .iter()
            .any(|name| name.to_lowercase().contains(query))
}

pub(super) fn filter_count(context: Option<&SpaceContextView>, query: &str) -> usize {
    match (context, query.is_empty()) {
        (Some(context), false) => context
            .projects
            .iter()
            .filter(|card| card_matches(card, query))
            .count(),
        _ => 0,
    }
}

impl Workbench {
    pub(super) fn reload_shared(&self, folder: &str, cx: &mut Context<Self>) {
        let asked = self
            .target()
            .request_typed::<call::SpaceContext>(SpaceContextParams {
                space_id: None,
                project: Some(folder.to_owned()),
            });
        let folder = folder.to_owned();
        cx.spawn(async move |bench, cx| {
            let Ok(context) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                if let Some(tab) = bench.settings_of(&folder) {
                    tab.shared.take(context);
                }
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
    }

    fn toggle_preview(&mut self, folder: &str, cx: &mut Context<Self>) {
        if let Some(tab) = self.settings_of(folder) {
            tab.shared.preview_open = !tab.shared.preview_open;
        }
        self.parts.redraw_stage(cx);
    }

    fn begin_card_edit(
        &mut self,
        folder: &str,
        card: &ProjectCardView,
        part: Part,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_card_edit(folder, cx);
        let input = cx.new(|cx| match part {
            Part::Mission => InputState::new(window, cx)
                .placeholder(t!("One line on what this project is"))
                .validate(|text, _| text.chars().count() <= MISSION_MAX),
            Part::Owned => InputState::new(window, cx).placeholder(t!("domain, repo or package")),
        });
        if part == Part::Mission {
            let mission = card.mission.clone();
            input.update(cx, |input, cx| {
                input.set_value(mission, window, cx);
                input.select_all(window, cx);
            });
        }
        input.update(cx, |input, cx| input.focus(window, cx));
        let folder_owned = folder.to_owned();
        let changes = cx.subscribe(&input, move |bench, _, event, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                bench.finish_card_edit(&folder_owned, cx)
            }
            InputEvent::Change => bench.parts.redraw_stage(cx),
            _ => {}
        });
        if let Some(tab) = self.settings_of(folder) {
            tab.shared.editing = Some(Editing {
                project: card.project_id.clone(),
                part,
                input,
                _changes: changes,
            });
        }
        self.parts.redraw_stage(cx);
    }

    fn cancel_card_edit(&mut self, folder: &str, cx: &mut Context<Self>) {
        if let Some(tab) = self.settings_of(folder) {
            tab.shared.editing = None;
        }
        self.parts.redraw_stage(cx);
    }

    fn finish_card_edit(&mut self, folder: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.settings_of(folder) else {
            return;
        };
        let Some(editing) = tab.shared.editing.take() else {
            return;
        };
        let card = tab
            .shared
            .context
            .as_ref()
            .and_then(|c| c.projects.iter().find(|p| p.project_id == editing.project))
            .cloned();
        let typed = editing
            .input
            .read(cx)
            .value()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        self.parts.redraw_stage(cx);
        let Some(card) = card else {
            return;
        };
        match editing.part {
            Part::Mission if typed == card.mission => {}
            Part::Mission if typed.is_empty() => {
                self.set_card(folder, &card, Part::Mission, Some(None), None, cx)
            }
            Part::Mission => {
                let pinned: String = typed.chars().take(MISSION_MAX).collect();
                self.set_card(folder, &card, Part::Mission, Some(Some(pinned)), None, cx)
            }
            Part::Owned => {
                if typed.is_empty()
                    || card.owned_names.len() >= OWNED_MAX
                    || card.owned_names.contains(&typed)
                {
                    return;
                }
                let mut names = card.owned_names.clone();
                names.push(typed);
                self.set_card(folder, &card, Part::Owned, None, Some(Some(names)), cx)
            }
        }
    }

    fn remove_owned(
        &mut self,
        folder: &str,
        card: &ProjectCardView,
        at: usize,
        cx: &mut Context<Self>,
    ) {
        let mut names = card.owned_names.clone();
        if at >= names.len() {
            return;
        }
        names.remove(at);
        self.set_card(folder, card, Part::Owned, None, Some(Some(names)), cx);
    }

    fn reset_card(
        &mut self,
        folder: &str,
        card: &ProjectCardView,
        part: Part,
        cx: &mut Context<Self>,
    ) {
        match part {
            Part::Mission => self.set_card(folder, card, part, Some(None), None, cx),
            Part::Owned => self.set_card(folder, card, part, None, Some(None), cx),
        }
    }

    fn set_card(
        &mut self,
        folder: &str,
        card: &ProjectCardView,
        part: Part,
        mission: Option<Option<String>>,
        owned_names: Option<Option<Vec<String>>>,
        cx: &mut Context<Self>,
    ) {
        let asked = self
            .target()
            .request_typed::<call::SetProjectCard>(SetProjectCardParams {
                project: card.project_id.clone(),
                space_id: None,
                preview_project: Some(folder.to_owned()),
                mission,
                owned_names,
            });
        let (folder, project) = (folder.to_owned(), card.project_id.clone());
        self.report(
            asked,
            t!("The project card was not saved"),
            move |bench, answer, cx| {
                if let Some(tab) = bench.settings_of(&folder) {
                    let shared = &mut tab.shared;
                    let flash = shared.flashed.as_ref().map_or(0, |(_, _, n)| n + 1);
                    shared.flashed = Some((project, part, flash));
                    match answer.space_context {
                        Some(context) => shared.take(Some(context)),
                        None => {
                            if let Some(slot) = shared.context.as_mut().and_then(|c| {
                                c.projects
                                    .iter_mut()
                                    .find(|p| p.project_id == answer.card.project_id)
                            }) {
                                *slot = answer.card;
                            }
                        }
                    }
                }
                bench.parts.redraw_stage(cx);
            },
            cx,
        );
    }
}

pub(super) fn sections(
    shared: &Shared,
    folder: &str,
    query: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> (Vec<AnyElement>, usize) {
    let Some(context) = shared.context.as_ref() else {
        return (Vec::new(), 0);
    };
    let mut out = vec![fence(shared, context, folder, this, cx)];
    if shared.preview_open {
        out.push(preview(context, cx));
    }
    let cards: Vec<&ProjectCardView> = context
        .projects
        .iter()
        .filter(|card| card_matches(card, query))
        .collect();
    if cards.is_empty() {
        return (out, 0);
    }
    let rows = cards
        .iter()
        .enumerate()
        .map(|(at, card)| card_row(shared, card, at == 0, folder, this, cx))
        .collect::<Vec<_>>();
    out.push(
        div()
            .mt(px(18.))
            .flex()
            .flex_col()
            .child(section_head(
                t!("Projects"),
                Some(SharedString::from(cards.len().to_string())),
                Some(t!("What each one owns").into()),
                None,
                cx,
            ))
            .children(rows)
            .into_any_element(),
    );
    (out, cards.len())
}

fn and_list(names: &[String]) -> Vec<String> {
    match names {
        [] => Vec::new(),
        [one] => vec![one.clone()],
        [rest @ .., last] => {
            let mut parts: Vec<String> = Vec::with_capacity(names.len() * 2);
            for (at, name) in rest.iter().enumerate() {
                if at > 0 {
                    parts.push(", ".into());
                }
                parts.push(name.clone());
            }
            parts.push(t!(" and ").into());
            parts.push(last.clone());
            parts
        }
    }
}

fn fence(
    shared: &Shared,
    context: &SpaceContextView,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let names: Vec<String> = context.projects.iter().map(|p| p.name.clone()).collect();
    let shared_by = if names.is_empty() {
        div()
            .child(t!("No projects share it yet."))
            .into_any_element()
    } else {
        let parts = and_list(&names);
        div()
            .flex()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .child(t!("Shared by "))
            .children(parts.into_iter().enumerate().map(|(at, part)| {
                let el = div().child(part);
                if at % 2 == 0 {
                    el.font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_secondary)
                } else {
                    el
                }
            }))
            .child(".")
            .into_any_element()
    };
    let fenced = (!context.fenced_spaces.is_empty()).then(|| {
        let who = and_list(&context.fenced_spaces).concat();
        let line = if context.fenced_spaces.len() == 1 {
            t!("{who} never reads it.", who = who)
        } else {
            t!("{who} never read it.", who = who)
        };
        div()
            .ml(px(8.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(ui::icon(Icon::Lock, 12.).text_color(t.icon_quiet))
            .child(line)
    });
    let sees = {
        let (this, folder) = (this.clone(), folder.to_owned());
        let tokens = format!("~{} {}", context.preview_tokens, t!("tokens"));
        let count = div().text_color(t.text_tertiary).child(tokens);
        let count = if shared.ticks == 0 {
            count.into_any_element()
        } else {
            let (accent, rest) = (t.accent, t.text_tertiary);
            count
                .with_animation(
                    SharedString::from(format!("shared-tick-{}", shared.ticks)),
                    gpui_kit::Animation::new(TICK),
                    move |el, delta| el.text_color(fade(accent, rest, delta, 0.35)),
                )
                .into_any_element()
        };
        BaseButton::new("shared-chief-sees")
            .h(px(24.))
            .px(px(7.))
            .mr(px(-7.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(theme::radius_2())
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_secondary)
            .hover({
                let (hover, ink) = (t.surface_hover, t.text_primary);
                move |s| s.bg(hover).text_color(ink)
            })
            .on_click(move |_, _, cx| {
                let folder = folder.clone();
                this.update(cx, |bench, cx| bench.toggle_preview(&folder, cx));
            })
            .child(ui::icon(Icon::Eye, 13.).text_color(t.text_tertiary))
            .child(t!("@Chief sees"))
            .child(count)
            .child(
                ui::icon(Icon::ChevronDown, 12.)
                    .text_color(t.text_tertiary)
                    .when(shared.preview_open, |icon| {
                        icon.with_transformation(gpui_kit::Transformation::rotate(
                            gpui_kit::radians(std::f32::consts::PI),
                        ))
                    }),
            )
    };
    div()
        .mt(px(13.))
        .h(px(24.))
        .flex()
        .items_center()
        .gap(px(7.))
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_tertiary)
        .child(ui::icon(Icon::Home, 13.).text_color(t.icon_quiet))
        .child(shared_by)
        .children(fenced)
        .child(div().flex_1().min_w(px(8.)))
        .child(sees)
        .into_any_element()
}

fn fade(from: Hsla, to: Hsla, delta: f32, hold: f32) -> Hsla {
    if delta <= hold {
        return from;
    }
    let k = (delta - hold) / (1. - hold);
    Hsla {
        h: from.h + (to.h - from.h) * k,
        s: from.s + (to.s - from.s) * k,
        l: from.l + (to.l - from.l) * k,
        a: from.a + (to.a - from.a) * k,
    }
}

fn preview(context: &SpaceContextView, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let mut foot = match context.preview_for_project.as_deref() {
        Some(project) => t!(
            "Sent to @Chief in {project}. Its own card is left out",
            project = project
        ),
        None => t!("Sent to this workspace's @Chief").to_owned(),
    };
    if !context.fenced_spaces.is_empty() {
        let who = and_list(&context.fenced_spaces).concat();
        foot.push_str(&t!(", and nothing from {who} is ever added.", who = who));
    } else {
        foot.push('.');
    }
    let text = if context.chief_preview.is_empty() {
        t!("Nothing yet.").to_owned()
    } else {
        context.chief_preview.clone()
    };
    div()
        .mt(px(8.))
        .px(px(12.))
        .py(px(10.))
        .rounded(theme::radius_2())
        .border(theme::border())
        .border_color(t.line_soft)
        .bg(t.surface_sunken)
        .child(
            div()
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_3XS_H))
                .line_height(px(17.))
                .text_color(t.text_secondary)
                .child(text),
        )
        .child(
            div()
                .mt(px(8.))
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(foot),
        )
        .into_any_element()
}

fn source_label(source: &str) -> String {
    match source {
        "" | "none found" => t!("none found").to_owned(),
        other => other.to_owned(),
    }
}

fn pinned_tag(
    id: String,
    folder: &str,
    card: &ProjectCardView,
    part: Part,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (this, folder, card) = (this.clone(), folder.to_owned(), card.clone());
    div()
        .ml_auto()
        .pl(px(10.))
        .h(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_secondary)
        .child(ui::icon(Icon::Pin, 11.).text_color(t.accent))
        .child(t!("Pinned"))
        .child(
            IconButton::new(SharedString::from(id), Icon::Discard, t!("Back to auto"))
                .small()
                .on_click(move |_, _, cx| {
                    let (folder, card) = (folder.clone(), card.clone());
                    this.update(cx, |bench, cx| bench.reset_card(&folder, &card, part, cx));
                }),
        )
        .into_any_element()
}

fn source_tag(text: String, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .ml_auto()
        .pl(px(10.))
        .h(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .font_family(theme::mono_font())
        .text_size(theme::ui_text(TEXT_3XS_H))
        .text_color(t.text_tertiary)
        .whitespace_nowrap()
        .child(text)
        .into_any_element()
}

fn flashing(
    el: gpui_kit::Div,
    shared: &Shared,
    card: &ProjectCardView,
    part: Part,
    cx: &App,
) -> AnyElement {
    let Some((_, _, n)) = shared
        .flashed
        .as_ref()
        .filter(|(project, at, _)| *project == card.project_id && *at == part)
    else {
        return el.into_any_element();
    };
    let accent = Tokens::get(cx).accent;
    el.with_animation(
        SharedString::from(format!("shared-flash-{}-{part:?}-{n}", card.project_id)),
        gpui_kit::Animation::new(FLASH),
        move |el, delta| {
            let k = if delta < 0.2 {
                1.
            } else {
                1. - (delta - 0.2) / 0.8
            };
            el.bg(accent.opacity(0.2 * k))
        },
    )
    .into_any_element()
}

fn edit_box(
    input: &Entity<InputState>,
    width: Option<f32>,
    mono: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> gpui_kit::Div {
    let t = Tokens::get(cx).clone();
    let (this, folder) = (this.clone(), folder.to_owned());
    div()
        .h(px(if mono { 20. } else { 22. }))
        .px(px(5.))
        .rounded(theme::radius_2())
        .border(theme::border())
        .border_color(t.accent.opacity(0.42))
        .bg(t.surface_sunken)
        .flex()
        .items_center()
        .map(|el| match width {
            Some(w) => el.w(px(w)).flex_none(),
            None => el.flex_1().min_w_0(),
        })
        .when(mono, |el| el.font_family(theme::mono_font()))
        .text_size(theme::ui_text(if mono { TEXT_2XS } else { TEXT_SM }))
        .text_color(t.text_primary)
        .capture_key_down(move |event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                let folder = folder.clone();
                this.update(cx, |bench, cx| bench.cancel_card_edit(&folder, cx));
            }
        })
        .child(Input::new(input).appearance(false).p_0().w_full())
}

fn card_row(
    shared: &Shared,
    card: &ProjectCardView,
    first: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let editing = shared
        .editing
        .as_ref()
        .filter(|e| e.project == card.project_id);
    let id = &card.project_id;

    let mission_part: Vec<AnyElement> = match editing.filter(|e| e.part == Part::Mission) {
        Some(edit) => {
            let typed = edit.input.read(cx).value().chars().count();
            vec![
                edit_box(&edit.input, None, false, folder, this, cx)
                    .ml(px(-6.))
                    .into_any_element(),
                source_tag(format!("{typed}/{MISSION_MAX}"), cx),
            ]
        }
        None => {
            let empty = card.mission.is_empty();
            let tip = if card.mission_pinned {
                t!("Pinned by you. Click to edit").to_owned()
            } else if empty {
                t!("Nothing found in the README or manifest. Click to edit").to_owned()
            } else {
                t!(
                    "From {source}. Click to edit",
                    source = source_label(&card.mission_source)
                )
            };
            let (this_edit, folder_edit, card_edit) =
                (this.clone(), folder.to_owned(), card.clone());
            let mission = div()
                .id(SharedString::from(format!("shared-mission-{id}")))
                .flex_initial()
                .min_w_0()
                .h(px(20.))
                .px(px(6.))
                .ml(px(-6.))
                .rounded(theme::radius_2())
                .truncate()
                .cursor_text()
                .text_color(if empty {
                    t.text_tertiary
                } else {
                    t.text_secondary
                })
                .hover({
                    let (hover, ink) = (t.surface_hover, t.text_primary);
                    move |s| s.bg(hover).text_color(ink)
                })
                .tooltip(ui::tooltip(tip))
                .clicks_keep_cursor(move |_, window, cx| {
                    let (folder, card) = (folder_edit.clone(), card_edit.clone());
                    this_edit.update(cx, |bench, cx| {
                        bench.begin_card_edit(&folder, &card, Part::Mission, window, cx)
                    });
                })
                .child(if empty {
                    t!("Add a mission").to_owned()
                } else {
                    card.mission.clone()
                })
                .into_any_element();
            let source = if card.mission_pinned {
                pinned_tag(
                    format!("shared-reset-mission-{id}"),
                    folder,
                    card,
                    Part::Mission,
                    this,
                    cx,
                )
            } else {
                source_tag(
                    source_label(if empty { "" } else { &card.mission_source }),
                    cx,
                )
            };
            vec![mission, source]
        }
    };

    let line_one = div()
        .h(px(20.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(theme::radius_2())
        .text_size(theme::ui_text(TEXT_SM))
        .child(
            div()
                .w(px(NAME_WIDTH))
                .flex_none()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(card.name.clone()),
        )
        .children(mission_part);

    let chips = card.owned_names.iter().enumerate().map(|(at, name)| {
        let from = card
            .owned_item_sources
            .get(at)
            .map(String::as_str)
            .unwrap_or_default();
        let tip = if card.owned_pinned || from == "pinned" {
            t!("Pinned by you").to_owned()
        } else {
            t!("From {source}", source = source_label(from))
        };
        let (this_x, folder_x, card_x) = (this.clone(), folder.to_owned(), card.clone());
        let fill = Tokens::get(cx).surface;
        div()
            .id(SharedString::from(format!("shared-chip-{id}-{at}")))
            .group(CARD_ROW)
            .relative()
            .h(px(20.))
            .px(px(7.))
            .flex()
            .items_center()
            .rounded(theme::radius_2())
            .border(theme::border())
            .border_color(t.line)
            .bg(fill)
            .hover({
                let strong = t.border_strong;
                move |s| s.border_color(strong)
            })
            .font_family(theme::mono_font())
            .text_size(theme::ui_text(TEXT_2XS))
            .text_color(t.text_secondary)
            .whitespace_nowrap()
            .tooltip(ui::tooltip(tip))
            .child(name.clone())
            .child(
                BaseButton::new(SharedString::from(format!("shared-chip-x-{id}-{at}")))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(22.))
                    .pr(px(4.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .bg(fill)
                    .rounded_r(theme::radius_2())
                    .text_color(t.text_primary)
                    .opacity(0.)
                    .group_hover(CARD_ROW, |s| s.opacity(1.))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let (folder, card) = (folder_x.clone(), card_x.clone());
                        this_x.update(cx, |bench, cx| bench.remove_owned(&folder, &card, at, cx));
                    })
                    .child(ui::icon(Icon::Close, 11.)),
            )
            .into_any_element()
    });

    let add: AnyElement = match editing.filter(|e| e.part == Part::Owned) {
        Some(edit) => edit_box(&edit.input, Some(176.), true, folder, this, cx).into_any_element(),
        None if card.owned_names.len() < OWNED_MAX => {
            let (this_add, folder_add, card_add) = (this.clone(), folder.to_owned(), card.clone());
            BaseButton::new(SharedString::from(format!("shared-add-{id}")))
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::radius_2())
                .border(theme::border())
                .border_color(t.line)
                .bg(t.surface)
                .text_color(t.text_tertiary)
                .hover({
                    let (hover, ink) = (t.surface_hover, t.text_primary);
                    move |s| s.bg(hover).text_color(ink)
                })
                .tooltip(ui::tooltip(t!("Add a domain, repo or package")))
                .on_click(move |_, window, cx| {
                    let (folder, card) = (folder_add.clone(), card_add.clone());
                    this_add.update(cx, |bench, cx| {
                        bench.begin_card_edit(&folder, &card, Part::Owned, window, cx)
                    });
                })
                .child(ui::icon(Icon::Plus, 11.))
                .into_any_element()
        }
        None => div()
            .ml(px(3.))
            .text_size(theme::ui_text(TEXT_2XS))
            .text_color(t.icon_quiet)
            .child(t!("5 of 5"))
            .into_any_element(),
    };

    let found: Vec<&str> = card
        .owned_sources
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty() && *s != "none found")
        .collect();
    let owned_source = if card.owned_pinned {
        Some(pinned_tag(
            format!("shared-reset-owned-{id}"),
            folder,
            card,
            Part::Owned,
            this,
            cx,
        ))
    } else if found.is_empty() {
        None
    } else {
        Some(source_tag(found.join(" · "), cx))
    };

    let line_two = div()
        .mt(px(5.))
        .min_h(px(20.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(5.))
        .rounded(theme::radius_2())
        .children(chips)
        .child(add)
        .children(owned_source);

    div()
        .flex()
        .pt(px(if first { 6. } else { 9. }))
        .pb(px(10.))
        .when(!first, |row| {
            row.border_t(theme::border()).border_color(t.line_soft)
        })
        .child(
            div()
                .w(px(GUTTER))
                .flex_none()
                .pt(px(3.))
                .child(ui::icon(Icon::Folder, 14.).text_color(t.text_tertiary)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(flashing(line_one, shared, card, Part::Mission, cx))
                .child(flashing(line_two, shared, card, Part::Owned, cx)),
        )
        .into_any_element()
}
