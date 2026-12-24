//! Swarm, Devices, the Library and Thoughts take the stage's place while the rails and the tab bar
//! stay, as Settings do: neither adds a tab, and closing one shows the tab that was in front again.

use std::cell::Cell;

use gpui_kit::{div, AnyElement, Context, FocusHandle, IntoElement, ParentElement, Styled, Window};

use crate::workbench::{PartSet, Workbench};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Swarm,
    Devices,
    Library,
    Thoughts,
}

/// The screen over the stage, and what was in front behind it when it opened.
pub struct Shown {
    screen: Screen,
    behind: crate::settings::Behind,
    /// Set until the screen has drawn once and taken the keys, so Escape reaches it.
    wants_keys: Cell<bool>,
}

impl Workbench {
    pub fn screen(&self) -> Option<Screen> {
        self.screen.as_ref().map(|shown| shown.screen)
    }

    /// Whether Settings or a screen covers the tab in front.
    pub fn stage_covered(&self, cx: &gpui_kit::App) -> bool {
        self.screen.is_some() || self.settings.read(cx).is_open()
    }

    /// Shows `screen` in the stage's place, closing Settings or another screen first.
    pub(crate) fn show_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        if self.settings.read(cx).is_open() {
            crate::settings::leave(self, cx);
        }
        self.screen = Some(Shown {
            screen,
            behind: crate::settings::behind(self),
            wants_keys: Cell::new(true),
        });
        self.screen_changed(cx);
    }

    /// Closes the screen, leaving the keyboard to whatever the stage gives it next.
    pub(crate) fn close_screen(&mut self, cx: &mut Context<Self>) {
        if self.screen.take().is_some() {
            self.screen_changed(cx);
        }
    }

    /// Closes the screen and hands the keys back to the tab in front.
    pub(crate) fn leave_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_screen(cx);
        self.keys.focus.focus(window, cx);
    }

    /// A screen stands in for the place in front, so it closes once that changes behind it.
    pub(crate) fn screen_front_moved(&mut self, cx: &mut Context<Self>) {
        let behind_now = crate::settings::behind(self);
        if (self.screen.as_ref()).is_some_and(|shown| shown.behind != behind_now) {
            self.close_screen(cx);
        }
    }

    /// What holds the keys while the screen is shown.
    pub(crate) fn screen_focus(&self, cx: &gpui_kit::App) -> Option<FocusHandle> {
        Some(match self.screen()? {
            Screen::Swarm => self.swarm.focus.clone(),
            Screen::Devices => self.hosts_page.focus.clone(),
            Screen::Library => self.library.focus.clone(),
            Screen::Thoughts => self.thoughts_focus(cx),
        })
    }

    fn screen_changed(&mut self, cx: &mut Context<Self>) {
        self.watch_swarm();
        self.watch_hosts_page();
        self.watch_thoughts(cx);
        if self.screen() != Some(Screen::Library) {
            self.library.put_down();
        }
        self.redraw(PartSet::BAR | PartSet::SIDE | PartSet::STAGE, cx);
    }
}

/// The screen in the stage's place.
pub fn view(bench: &Workbench, window: &Window, cx: &mut Context<Workbench>) -> AnyElement {
    let Some(shown) = &bench.screen else {
        return div().into_any_element();
    };
    if shown.wants_keys.take() {
        cx.defer_in(window, |bench, window, cx| {
            if let Some(focus) = bench.screen_focus(cx) {
                focus.focus(window, cx);
            }
        });
    }
    let page = match shown.screen {
        Screen::Swarm => crate::swarm::pane(bench, cx),
        Screen::Devices => crate::hosts::page::pane(bench, cx),
        Screen::Library => crate::pages::library::pane(bench, window, cx),
        Screen::Thoughts => crate::thoughts::pane(bench, cx),
    };
    div().flex_1().min_w_0().child(page).into_any_element()
}
