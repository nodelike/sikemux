//! Finding Work by its words: the search field in the Work header, what a Work answers to, and
//! what the list says when nothing does.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, div, px, App, AppContext, Context, Div, Entity, Focusable, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Render, SharedString, Styled, Subscription, WeakEntity,
    Window,
};

use super::model::WorkItem;
use super::{list, parts, Page, Room};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_4};
use crate::ui;

actions!(work, [FindWork, LeaveSearch]);

/// The Work page's key context, which the field's own sits inside.
pub(super) const CONTEXT: &str = "Work";
/// The widest the field gets in a wide pane, and beside a chat.
const WIDE: f32 = 260.;
const NARROW: f32 = 200.;

pub(super) fn install(cx: &mut App) {
    let find = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    cx.bind_keys([
        KeyBinding::new(find, FindWork, Some(CONTEXT)),
        KeyBinding::new("escape", LeaveSearch, Some("WorkSearch > Input")),
    ]);
}

/// The words typed, each of which a Work must answer to.
pub(super) struct Words(Vec<String>);

impl Words {
    fn of(query: &str) -> Option<Self> {
        let words: Vec<String> = (query.to_lowercase().split_whitespace())
            .map(str::to_owned)
            .collect();
        (!words.is_empty()).then_some(Self(words))
    }

    pub(super) fn find(&self, item: &WorkItem) -> bool {
        let with = item.with().map(|(with, _)| parts::with_words(&with));
        let said = [
            Some(item.title.as_str()),
            Some(parts::state_label(item)),
            with.as_deref(),
            Some(&item.line),
            item.owner_agent.as_deref(),
            item.group.as_deref(),
            item.stage.as_deref(),
        ];
        let said: Vec<&str> = said.into_iter().flatten().collect();
        let said = said.join("\n").to_lowercase();
        self.0.iter().all(|word| said.contains(word.as_str()))
    }
}

/// The search field in the Work header, a view of its own so typing redraws it and the list
/// but not the desk around them.
pub(crate) struct Search {
    page: WeakEntity<Page>,
    /// Made the first time the field is drawn, which is when there is a window to make it in.
    input: Option<Entity<InputState>>,
    _heard: Option<Subscription>,
}

impl Search {
    pub(super) fn new(page: WeakEntity<Page>) -> Self {
        Self {
            page,
            input: None,
            _heard: None,
        }
    }

    fn input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.input {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search work…")));
        self._heard = Some(
            cx.subscribe(&input, |search, _, event: &InputEvent, cx| match event {
                InputEvent::Change => search.changed(cx),
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                InputEvent::PressEnter { .. } => {}
            }),
        );
        self.input = Some(input.clone());
        input
    }

    fn typed(&self, cx: &App) -> SharedString {
        (self.input.as_ref()).map_or_else(SharedString::default, |it| it.read(cx).value())
    }

    pub(super) fn words(&self, cx: &App) -> Option<Words> {
        Words::of(&self.typed(cx))
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        let _ = self.page.update(cx, |page, cx| page.narrowed(cx));
        cx.notify();
    }

    /// Puts the keys in the field, what it holds picked out to type over.
    pub(super) fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input(window, cx).update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input(window, cx)
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.changed(cx);
    }

    /// Escape in the field: empties it, and gives the keys back to the list once it is empty.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.typed(cx).is_empty() {
            return self.clear(window, cx);
        }
        if let Some(page) = self.page.upgrade() {
            super::focus_of(&page, cx).focus(window, cx);
        }
    }
}

impl Render for Search {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = self.input(window, cx);
        let t = Tokens::get(cx).clone();
        let room = (self.page.upgrade()).map_or(Room::Wide, |page| page.read(cx).room());
        let typing = input.focus_handle(cx).is_focused(window);
        let filled = !input.read(cx).value().is_empty();
        if room == Room::Tight && !typing && !filled {
            return div().flex_none().child(
                ui::IconButton::new("work-search-open", Icon::Search, t!("Search work"))
                    .compact()
                    .glyph(13.)
                    .on_click(cx.listener(|search, _, window, cx| search.find(window, cx))),
            );
        }
        let clear = filled.then(|| {
            ui::IconButton::new("work-search-clear", Icon::Close, t!("Clear search"))
                .small()
                .bare()
                .glyph(11.)
                .focusable(false)
                .on_click(cx.listener(|search, _, window, cx| {
                    search.clear(window, cx);
                    search.find(window, cx);
                }))
        });
        let field = div()
            .key_context("WorkSearch")
            .on_action(cx.listener(|search, _: &LeaveSearch, window, cx| search.leave(window, cx)))
            .w_full()
            .h(px(26.))
            .pl(SPACE_2)
            .pr(px(3.))
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .rounded(theme::radius_2())
            .border(theme::border())
            .border_color(match typing {
                true => t.border_selected,
                false => t.line,
            })
            .bg(crate::see_through::field_fill(&t))
            .child(
                ui::icon(Icon::Search, 12.)
                    .flex_none()
                    .text_color(t.text_tertiary),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&input)
                        .appearance(false)
                        .bordered(false)
                        .p_0()
                        .text_size(theme::ui_text(theme::TEXT_XS_H))
                        .text_color(t.text_primary),
                ),
            )
            .children(clear);
        if room == Room::Tight {
            return div()
                .absolute()
                .inset_0()
                .px(SPACE_1H)
                .flex()
                .items_center()
                .bg(t.surface)
                .child(field);
        }
        // Grows ahead of the share button beside it, which shortens its own label to fit.
        div()
            .flex_basis(px(0.))
            .flex_grow(8.)
            .min_w(px(120.))
            .max_w(px(match room {
                Room::Wide => WIDE,
                _ => NARROW,
            }))
            .child(field)
    }
}

/// What the list says when no Work answers to the words typed.
pub(super) fn no_match(search: &Entity<Search>, narrow: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let query = search.read(cx).typed(cx);
    let search = search.clone();
    div()
        .pt(px(56.))
        .when(narrow, |it| it.px(SPACE_4))
        .flex()
        .flex_col()
        .items_center()
        .gap(SPACE_2)
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_color(t.text_secondary)
                .child(t!("No work matching \"{query}\"", query = query.trim())),
        )
        .child(
            list::button("work-search-reset", t!("Clear search"), ui::Variant::Ghost).on_click(
                move |_, window, cx| {
                    search.update(cx, |search, cx| search.clear(window, cx));
                },
            ),
        )
}
