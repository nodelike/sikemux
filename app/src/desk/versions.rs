//! An artifact's version switcher beside its title, and the bar under the header while an older
//! version is on screen.

use gpui_kit::base::Selectable;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
    Window,
};

use super::artifact_bar::{chosen_ground, menu_heading};
use crate::icons::Icon;
use crate::pages::Standing;
use crate::theme::{
    border, dense, radius_2, ui_text, Tokens, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_3XS_H,
    TEXT_XS,
};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

/// The snapshot a tab on an agent's desk shows.
#[derive(Clone)]
pub(super) struct Shown {
    pub(super) agent: String,
    pub(super) id: String,
    pub(super) tab: String,
}

#[derive(IntoElement)]
struct Chip {
    version: u64,
    older: bool,
    opens: bool,
    open: bool,
}

impl Chip {
    fn of(standing: &Standing, opens: bool) -> Self {
        Self {
            version: standing.version,
            older: standing.older,
            opens,
            open: false,
        }
    }
}

impl Selectable for Chip {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for Chip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let (ink, ground, lit) = if self.older {
            let wash = if self.open { 0.22 } else { 0.14 };
            (t.warn, Some(t.warn.opacity(wash)), t.warn.opacity(0.22))
        } else if self.open {
            (t.text_secondary, Some(t.surface_hover), t.surface_hover)
        } else {
            (t.text_tertiary, None, t.surface_hover)
        };
        let lit_ink = if self.older { t.warn } else { t.text_secondary };
        ui::mono(format!("v{}", self.version), TEXT_3XS_H, cx)
            .id("artifact-version")
            .flex_none()
            .h(px(22.))
            .pl(SPACE_1H)
            .pr(px(5.))
            .rounded(radius_2())
            .flex()
            .items_center()
            .gap(px(3.))
            .text_color(ink)
            .when_some(ground, |chip, ground| chip.bg(ground))
            .when(self.opens, |chip| {
                chip.hover(move |chip| chip.bg(lit).text_color(lit_ink))
                    .child(ui::icon(Icon::ChevronDown, 9.).text_color(ink))
            })
            .when(self.opens && !self.open, |chip| {
                chip.tooltip(ui::tooltip(t!("Versions")))
            })
    }
}

/// The chip of a version whose tab is not there to load another into.
pub(super) fn still(standing: &Standing) -> AnyElement {
    Chip::of(standing, false).into_any_element()
}

/// The chip that opens the versions of the artifact `shown` is one of.
pub(super) fn switcher(
    shown: Shown,
    standing: &Standing,
    narrow: bool,
    cx: &Context<Workbench>,
) -> AnyElement {
    let bench = cx.weak_entity();
    let (on_screen, count) = (standing.version, standing.versions);
    let anchor = if narrow {
        Anchor::TopRight
    } else {
        Anchor::TopLeft
    };
    let id = SharedString::from(format!("artifact-versions-{}", shown.agent));
    let face = Chip::of(standing, true);
    div()
        .flex_none()
        .child(ui::menu_button(id, anchor, face, move |popup, _, cx| {
            menu(popup, &bench, &shown, on_screen, count, cx)
        }))
        .into_any_element()
}

fn menu(
    popup: PopupMenu,
    bench: &WeakEntity<Workbench>,
    shown: &Shown,
    on_screen: u64,
    count: u64,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let (reader, read) = (bench.clone(), shown.clone());
    cx.defer(move |cx| {
        let _ = reader.update(cx, |bench, cx| {
            bench.reload_page_versions(&read.agent, &read.id, cx);
        });
    });
    let popup = popup
        .min_w(px(236.))
        .max_w(px(236.))
        .max_h(px(320.))
        .scrollable(true)
        .item(menu_heading(t!("Versions")));
    (1..=count).rev().fold(popup, |popup, number| {
        let (drawn, id) = (bench.clone(), shown.id.clone());
        let (picked, pick) = (bench.clone(), shown.clone());
        popup.item(
            PopupMenuItem::element(move |_, cx| {
                let made = drawn.upgrade().and_then(|bench| {
                    let version = bench.read(cx).pages.version_numbered(&id, number)?;
                    Some(version.created_at)
                });
                row(number, number == count, number == on_screen, made, cx)
            })
            .on_click(move |_, _, cx| {
                if number == on_screen {
                    return;
                }
                let _ = picked.update(cx, |bench, cx| {
                    bench.show_version_numbered(&pick.agent, &pick.tab, &pick.id, number, cx);
                });
            }),
        )
    })
}

fn row(
    number: u64,
    newest: bool,
    on_screen: bool,
    made: Option<u64>,
    cx: &App,
) -> impl IntoElement {
    let t = Tokens::get(cx);
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(dense(28.)))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(on_screen, |row| row.child(chosen_ground(cx)))
        .child(
            ui::mono(format!("v{number}"), TEXT_2XS, cx)
                .flex_none()
                .text_color(t.text_primary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .children(newest.then(|| ui::meta(t!("Latest"), cx))),
        )
        .children(made.map(|at| ui::meta(ui::time::ago(at), cx).flex_none()))
        .child(
            div()
                .flex_none()
                .w(px(12.))
                .flex()
                .children(on_screen.then(|| ui::icon(Icon::Check, 12.).text_color(t.accent))),
        )
}

/// The bar under the header while `shown` is a version a newer one has replaced.
pub(super) fn banner(
    shown: Shown,
    standing: &Standing,
    narrow: bool,
    more: usize,
    cx: &Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let latest = standing.latest_id.clone();
    let back = div()
        .id("artifact-latest")
        .flex_none()
        .h(px(22.))
        .px(SPACE_2)
        .rounded(radius_2())
        .flex()
        .items_center()
        .cursor_pointer()
        .text_size(ui_text(TEXT_XS))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.accent)
        .hover(move |back| back.bg(t.surface_selected))
        .child(t!("Return to latest"))
        .clicks(cx.listener(move |bench, _, _, cx| {
            bench.show_latest_version(&shown.agent, &shown.tab, &latest, cx);
        }));
    let said = |words: String| ui::text(words, TEXT_XS, FontWeight::NORMAL);
    div()
        .flex_none()
        .h(px(28.))
        .pl(SPACE_2H)
        .pr(SPACE_1H)
        .flex()
        .items_center()
        .gap(px(7.))
        .bg(t.surface_composer)
        .border_b(border())
        .border_color(t.border)
        .text_color(t.text_secondary)
        .child(ui::icon(Icon::History, 12.).text_color(t.text_tertiary))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(said(t!("Viewing").to_owned()))
                .child(
                    ui::mono(format!("v{}", standing.version), TEXT_2XS, cx)
                        .text_color(t.text_primary),
                )
                .child(said(t!("of {count}", count = standing.versions))),
        )
        .when(!narrow, |bar| {
            let ago = ui::time::ago(standing.shown_at);
            bar.child(said(t!("· shown {ago}", ago = ago)).text_color(t.text_tertiary))
        })
        .child(div().flex_1())
        .children(super::render::more_notices(more, cx))
        .child(back)
        .into_any_element()
}
