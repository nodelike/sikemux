//! What tells the person where something is live when several windows are open, and which part of
//! the workspace a window keeps to.

use gpui_kit::{
    div, px, AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, WindowId,
};

use crate::icons::Icon;
use crate::store::WindowScope;
use crate::theme::{radius_2, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, TEXT_XS};
use crate::ui::{self, IconButton, Variant};
use crate::workbench::Workbench;

/// What the stage draws for a tab that is live in the window `holder`.
pub(crate) fn card(bench: &Workbench, holder: WindowId, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let name = (bench.tab()).map(|tab| crate::tabs::label(bench, tab));
    let bring = ui::Button::new("bring-here", t!("Bring here"), Variant::Outline)
        .sized(28., 12., 12.5)
        .on_click(cx.listener(|bench, _, window, cx| bench.bring_here(window, cx)));
    let focus = ui::Button::new("focus-holder", t!("Focus window"), Variant::Ghost)
        .sized(28., 12., 12.5)
        .on_click(cx.listener(move |bench, _, _, cx| bench.focus_window(holder, cx)));
    ui::pane(cx)
        .child(
            div()
                .size_full()
                .px(px(24.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(SPACE_2)
                .child(ui::icon(Icon::Window, 18.).text_color(t.text_tertiary))
                .child(
                    ui::text(t!("Open in another window"), 13.5, FontWeight::MEDIUM)
                        .text_color(t.text_primary),
                )
                .children(name.map(|name| {
                    ui::text(name, TEXT_XS, FontWeight::NORMAL)
                        .max_w(px(420.))
                        .truncate()
                        .text_color(t.text_tertiary)
                }))
                .child(
                    div()
                        .pt(SPACE_1H)
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .child(bring)
                        .child(focus),
                ),
        )
        .into_any_element()
}

/// The menu row that opens something in its own window, or goes to the one it has.
pub(crate) fn window_choice(open: bool) -> &'static str {
    match open {
        true => t!("Focus Window"),
        false => t!("Open in New Window"),
    }
}

/// The mark on a rail row whose chat or project is live in another window.
pub(crate) fn in_another_window(id: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .id(id.into())
        .flex_none()
        .pl(SPACE_1)
        .tooltip(ui::tooltip(t!("Open in another window")))
        .child(ui::icon(Icon::Window, 11.).text_color(Tokens::get(cx).text_tertiary))
        .into_any_element()
}

/// The top bar's note of the project or workspace this window keeps to, and the way out of it.
pub(crate) fn scope_pill(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let (icon, name) = match &bench.scope {
        WindowScope::All => return None,
        WindowScope::Project(_) => (Icon::Folder, bench.scope_name()?),
        WindowScope::Space(_) => (Icon::Stack, bench.scope_name()?),
    };
    let t = Tokens::get(cx).clone();
    Some(
        div()
            .occlude()
            .flex_none()
            .ml(SPACE_2)
            .h(px(24.))
            .pl(SPACE_2)
            .pr(px(2.))
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .rounded(radius_2())
            .bg(t.surface_hover)
            .text_color(t.text_secondary)
            .child(ui::icon(icon, 12.).text_color(t.text_tertiary))
            .child(
                ui::text(name, TEXT_XS, FontWeight::MEDIUM)
                    .max_w(px(220.))
                    .truncate(),
            )
            .child(
                IconButton::new(
                    "unpin-window",
                    Icon::Close,
                    t!("Show all projects in this window"),
                )
                .small()
                .on_click(cx.listener(|bench, _, _, cx| bench.set_scope(WindowScope::All, cx))),
            )
            .mr(SPACE_3)
            .into_any_element(),
    )
}
