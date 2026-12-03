//! What every list that picks with the keys shares: its actions and how they are bound, stepping
//! round its ends, a row chosen by hovering, and how a picker in a popover closes.

use std::rc::Rc;

use gpui_kit::component::popover::PopoverState;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, div, px, App, AppContext, Context, Div, ElementId, Entity, Hsla, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Stateful, StatefulInteractiveElement, Styled, Window,
};

use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_2, TEXT_2XS_H, TEXT_XS_H};

actions!(
    list_picker,
    [Next, Previous, PageDown, PageUp, Choose, Close]
);

/// What Tab does in a list.
pub enum Tab {
    Steps,
    Chooses,
    Nothing,
}

/// Binds a list's keys while `context` has them, with Tab doing what `tab` says.
pub fn bind(context: &'static str, tab: Tab, cx: &mut App) {
    let context = Some(context);
    cx.bind_keys([
        KeyBinding::new("down", Next, context),
        KeyBinding::new("up", Previous, context),
        KeyBinding::new("enter", Choose, context),
        KeyBinding::new("escape", Close, context),
    ]);
    match tab {
        Tab::Steps => cx.bind_keys([
            KeyBinding::new("tab", Next, context),
            KeyBinding::new("shift-tab", Previous, context),
        ]),
        Tab::Chooses => cx.bind_keys([KeyBinding::new("tab", Choose, context)]),
        Tab::Nothing => {}
    }
}

/// The row `by` on from `at` in a list of `count`, round its ends.
pub fn stepped(at: usize, by: isize, count: usize) -> usize {
    (at as isize + by).rem_euclid(count as isize) as usize
}

/// Has `row`, at `at` in its list, become the chosen one when the pointer comes over it.
pub fn hover_chooses<V: 'static>(
    row: Stateful<Div>,
    at: usize,
    list: &Entity<V>,
    choose: fn(&mut V, usize),
) -> Stateful<Div> {
    let list = list.clone();
    row.on_hover(move |over: &bool, _, cx| {
        if *over {
            list.update(cx, |list, cx| {
                choose(list, at);
                cx.notify();
            });
        }
    })
}

/// Closes the popover a picker is in.
pub type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

/// How a popover's content closes it.
pub fn dismiss(popover: Entity<PopoverState>) -> Dismiss {
    Rc::new(move |window, cx| {
        popover.update(cx, |popover, cx| popover.dismiss(window, cx));
    })
}

/// Keeps a popover's picker view alive across renders without notifying the enclosing view on
/// picker updates, which would cycle when the picker observes its owner.
pub fn view<V: 'static>(
    key: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
    init: impl FnOnce(&mut Window, &mut Context<V>) -> V,
) -> Entity<V> {
    window.with_global_id(key.into(), |global_id, window| {
        window.with_element_state(global_id, |state: Option<Entity<V>>, window| {
            if let Some(state) = state {
                (state.clone(), state)
            } else {
                let state = cx.new(|cx| init(window, cx));
                (state.clone(), state)
            }
        })
    })
}

/// How dark the window goes under a picker over it.
pub const BACKDROP: f32 = 0.68;
/// How far down the window a picker over it opens, as a share of its height.
pub const BACKDROP_TOP: f32 = 0.13;

/// The ground under a picker over the window.
pub fn backdrop_color(t: &Tokens) -> Hsla {
    Hsla {
        a: BACKDROP,
        ..t.surface_sunken
    }
}

/// Row height shared by [`row`] and virtualized pickers.
pub const ROW_HEIGHT: f32 = 28.;

/// The floating panel a picker in a popover is drawn on, `width` wide.
pub fn popup(width: f32, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .w(px(width))
        .max_w(px(width))
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .p(px(crate::ui::PANEL_INSET))
        .bg(t.surface_overlay)
        .backdrop_blur(px(20.))
        .border(crate::theme::border())
        .border_color(t.border)
        .rounded(theme::radius_3())
        .shadow(t.shadow_float())
}

/// The quiet name over a group of rows.
pub fn heading(words: &str, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .px(SPACE_2)
        .pt(SPACE_1)
        .child(crate::ui::caps(words, cx).flex_none())
        .child(div().flex_1().h(px(1.)).bg(Tokens::get(cx).border))
}

/// A row of a picker, `id`, at `at` in its `list`, lit while it is the `chosen` one, which the
/// pointer coming over it makes it.
pub fn row<V: 'static>(
    id: impl Into<ElementId>,
    at: usize,
    chosen: bool,
    list: &Entity<V>,
    choose: fn(&mut V, usize),
    cx: &App,
) -> Stateful<Div> {
    let t = Tokens::get(cx);
    let row = div()
        .id(id)
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .h(px(ROW_HEIGHT))
        .px(SPACE_2)
        .rounded(theme::radius_2())
        .cursor_pointer()
        .when(chosen, |row| row.bg(t.surface_hover));
    hover_chooses(row, at, list, choose)
}

/// A row's name, brighter on the one in use now.
pub fn label(name: impl IntoElement, current: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .min_w_0()
        .flex_shrink(1.)
        .truncate()
        .text_size(theme::ui_text(TEXT_XS_H))
        .text_color(if current {
            t.text_primary
        } else {
            t.text_secondary
        })
        .child(name)
}

/// What a row says after its name, such as where it is, cut short to fit.
pub fn detail(words: impl IntoElement, cx: &App) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(Tokens::get(cx).text_tertiary)
        .child(words)
}

/// The tick at the end of the row in use now.
pub fn check(cx: &App) -> impl IntoElement {
    crate::ui::icon(Icon::Check, 12.)
        .flex_none()
        .text_color(Tokens::get(cx).text_secondary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Render, Subscription, TestAppContext, WeakEntity};
    use std::cell::Cell;

    #[gpui::test]
    fn picker_view_observing_owner_does_not_cycle_flush_effects(cx: &mut TestAppContext) {
        struct Picker {
            _sub: Option<Subscription>,
            renders: Rc<Cell<usize>>,
        }

        impl Render for Picker {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                div()
            }
        }

        struct Owner {
            picker_renders: Rc<Cell<usize>>,
            picker: Rc<std::cell::RefCell<Option<WeakEntity<Picker>>>>,
        }

        impl Render for Owner {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let owner = cx.entity();
                let picker_renders = self.picker_renders.clone();
                let picker = view("cycle-test-picker", window, cx, |_, cx| {
                    let sub = cx.observe(&owner, |_, _, cx| cx.notify());
                    Picker {
                        _sub: Some(sub),
                        renders: picker_renders,
                    }
                });
                *self.picker.borrow_mut() = Some(picker.downgrade());
                div().child(picker)
            }
        }

        let owner_notifies = Rc::new(Cell::new(0));
        let picker_renders = Rc::new(Cell::new(0));
        let picker_slot = Rc::new(std::cell::RefCell::new(None));
        let (owner, wcx) = cx.add_window_view({
            let (picker_renders, picker_slot) = (picker_renders.clone(), picker_slot.clone());
            move |_, _| Owner {
                picker_renders,
                picker: picker_slot,
            }
        });
        let _owner_watch = wcx.update({
            let (watched, owner_notifies) = (owner.clone(), owner_notifies.clone());
            move |_, cx| {
                cx.observe(&watched, move |_, _| {
                    owner_notifies.set(owner_notifies.get() + 1);
                })
            }
        });
        wcx.run_until_parked();

        // Notifying the owner triggers the picker's observer without cycling back to the owner.
        owner.update(wcx, |_, cx| cx.notify());
        wcx.run_until_parked();
        assert_eq!(owner_notifies.get(), 1);

        let picker = picker_slot.borrow().as_ref().and_then(WeakEntity::upgrade);
        if let Some(picker) = picker {
            picker.update(wcx, |_, cx| cx.notify());
            wcx.run_until_parked();
        }
        assert_eq!(owner_notifies.get(), 1);
        assert!(picker_renders.get() >= 2);
    }
}
