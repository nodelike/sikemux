//! How see-through the window is, as the person set it. Below full opacity the window
//! lets the desktop through, blurred by the radius they chose, and surfaces follow a
//! shared four-tier opacity ladder: window ground at `t`, primary panes slightly deeper
//! (`pane_alpha`), lifted in-pane controls and bubbles one step denser (`lifted_alpha`),
//! and floating overlays kept dense (`overlay_alpha`) for legibility. Over a backdrop, the
//! chat's own boxes (bubbles, the message box, one-line notices) fade further on their own.

use std::cell::Cell;

use gpui::{App, Global, Hsla, Window, WindowBackgroundAppearance};
use sikemux_view::prefs::{PaneBackdrop, Preferences};

use crate::theme::Tokens;

#[derive(Clone, Copy, PartialEq)]
pub struct SeeThrough {
    opacity: f32,
    blur: i32,
    chat_boxes: f32,
}

impl Global for SeeThrough {}

thread_local! {
    /// What the window was last given, so it changes only when the preferences do.
    static SHOWN: Cell<Option<SeeThrough>> = const { Cell::new(None) };
}

/// Takes how see-through the window and the chat's boxes are from the preferences, redrawing
/// when they change.
pub fn set(preferences: &Preferences, cx: &mut App) {
    let next = SeeThrough {
        opacity: preferences.window_opacity.clamp(0., 1.) as f32,
        blur: preferences.window_blur.round() as i32,
        chat_boxes: match preferences.pane_backdrop {
            PaneBackdrop::None => 1.,
            _ => preferences.chat_box_opacity.clamp(0.5, 1.) as f32,
        },
    };
    let prev = cx.try_global::<SeeThrough>().copied();
    if prev != Some(next) {
        let surfaces = |shown: SeeThrough| (shown.opacity, shown.chat_boxes);
        let surfaces_changed = prev.map_or((1., 1.), surfaces) != surfaces(next);
        cx.set_global(next);
        if surfaces_changed {
            crate::theme::refresh_see_through(cx);
        }
        cx.refresh_windows();
    }
}

fn opacity(cx: &App) -> f32 {
    cx.try_global::<SeeThrough>()
        .map_or(1., |shown| shown.opacity)
}

/// Whether the window lets the desktop through.
pub fn clear(cx: &App) -> bool {
    opacity(cx) < 1.
}

/// Tier 0: the shell's window ground at the window's opacity.
pub fn ground(color: Hsla, cx: &App) -> Hsla {
    Hsla {
        a: opacity(cx),
        ..color
    }
}

/// Tier 1: primary panes (rails, center panes, Settings, Playbook, Desk) and inactive tabs.
pub fn pane_alpha(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * t
}

/// Tier 2: lifted and inset in-pane surfaces (composer, bubbles, cards, inputs, wells).
pub fn lifted_alpha(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t.powf(1.5)
}

/// Tier 3: floating overlays (menus, popovers, dialogs, tooltips, sticky headers).
pub fn overlay_alpha(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t >= 1. {
        1.
    } else {
        0.90 + 0.10 * t
    }
}

/// Scales the surface tokens along the see-through opacity ladder when `window_opacity < 1.0`.
pub fn apply(tokens: &mut Tokens, cx: &App) {
    tokens.chat_boxes = cx
        .try_global::<SeeThrough>()
        .map_or(1., |shown| shown.chat_boxes);
    let t = opacity(cx);
    if t >= 1. {
        return;
    }
    let pane = pane_alpha(t);
    let lifted = lifted_alpha(t);
    let overlay = overlay_alpha(t);
    tokens.surface.a *= pane;
    tokens.surface_sunken.a *= lifted;
    tokens.surface_raised.a *= lifted;
    tokens.surface_card.a *= lifted;
    tokens.surface_composer.a *= lifted;
    tokens.surface_overlay.a *= overlay;
    tokens.surface_tooltip.a *= overlay;
}

/// `fill` as a chat box over a backdrop: as solid as the person set the chat's boxes.
pub fn chat_box(fill: Hsla, t: &Tokens) -> Hsla {
    Hsla {
        a: fill.a * t.chat_boxes,
        ..fill
    }
}

/// Whether the chat's boxes are thin enough to need an outline and stronger grey text.
pub fn chat_boxes_thin(t: &Tokens) -> bool {
    t.chat_boxes < 1.
}

/// How much ink outlines a chat box, growing as the box thins.
fn chat_box_ink(t: &Tokens) -> f32 {
    (1. - t.chat_boxes) * 0.24
}

/// The outline of a chat box that has none while it is solid.
pub fn chat_box_outline(t: &Tokens) -> Hsla {
    Hsla {
        a: chat_box_ink(t),
        ..t.text_primary
    }
}

/// The `border` a chat box always has, firmer as the box thins.
pub fn chat_box_border(border: Hsla, t: &Tokens) -> Hsla {
    match chat_boxes_thin(t) {
        true => mix_on_tier(t.text_primary, border, chat_box_ink(t)),
        false => border,
    }
}

/// Places `color` on Tier 2 (lifted/inset in-pane surface), matching `surface_composer.a`.
pub fn lifted(color: Hsla, t: &Tokens) -> Hsla {
    Hsla {
        a: t.surface_composer.a,
        ..color
    }
}

/// Places `color` on Tier 3 (floating overlay legibility), matching `surface_overlay.a`.
pub fn overlay(color: Hsla, t: &Tokens) -> Hsla {
    Hsla {
        a: t.surface_overlay.a,
        ..color
    }
}

/// Exact source-over of `sheen` atop `base`, preserving `base`'s opacity tier.
pub fn over_tier(sheen: Hsla, base: Hsla) -> Hsla {
    let alpha = sheen.a + base.a * (1. - sheen.a);
    if alpha <= 0. {
        return sheen;
    }
    Hsla {
        a: alpha,
        ..crate::theme::mix(
            Hsla { a: 1., ..sheen },
            Hsla { a: 1., ..base },
            sheen.a / alpha,
        )
    }
}

/// Mixes `tint` into `base` in Oklab while keeping `base`'s opacity tier.
pub fn mix_on_tier(tint: Hsla, base: Hsla, amount: f32) -> Hsla {
    Hsla {
        a: base.a,
        ..crate::theme::mix(tint, base, amount)
    }
}

/// Inset text field fill, scaled to Tier 2 when see-through.
pub fn field_fill(t: &Tokens) -> Hsla {
    Hsla {
        a: 0.62 * t.surface_composer.a,
        ..t.surface_card
    }
}

/// Markdown table ground, scaled to Tier 2 when see-through.
pub fn table_ground(t: &Tokens) -> Hsla {
    Hsla {
        a: 0.72 * t.surface_composer.a,
        ..t.surface_card
    }
}

/// Selected tab or option tile fill: `surface_chosen` when solid, and the exact source-over
/// of `surface_chosen` atop `surface_composer` when see-through so active items read brighter
/// and denser than inactive panes over both bright and dark wallpapers.
pub fn chosen_surface(t: &Tokens) -> Hsla {
    if t.surface_composer.a >= 1. {
        return t.surface_chosen;
    }
    over_tier(t.surface_chosen, t.surface_composer)
}

/// Hovered Tier 2 tile fill: `surface_hover` when solid, and the exact source-over of
/// `surface_hover` atop `surface_composer` when see-through so tiles brighten instead of
/// dropping opacity on hover.
pub fn hovered_surface(t: &Tokens) -> Hsla {
    if t.surface_composer.a >= 1. {
        return t.surface_hover;
    }
    over_tier(t.surface_hover, t.surface_composer)
}

/// Gives the window the look the preferences ask for, when they have changed since.
pub fn follow(window: &mut Window, cx: &App) {
    let Some(&wanted) = cx.try_global::<SeeThrough>() else {
        return;
    };
    if SHOWN.get() == Some(wanted) {
        return;
    }
    SHOWN.set(Some(wanted));
    let clear = wanted.opacity < 1.;
    window.set_background_appearance(match clear {
        true => WindowBackgroundAppearance::Transparent,
        false => WindowBackgroundAppearance::Opaque,
    });
    let radius = if clear { wanted.blur } else { 0 };
    blur(window, radius);
    #[cfg(feature = "drive")]
    crate::drive::trace(format_args!(
        "see-through opacity {} blur {radius}",
        wanted.opacity
    ));
}

/// Blurs the desktop behind the window by `radius`, a plain gaussian as Terminal and
/// Ghostty use rather than AppKit's frosted vibrancy, which GPUI's own blur is.
#[cfg(target_os = "macos")]
fn blur(window: &Window, radius: i32) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGSDefaultConnectionForThread() -> *mut std::ffi::c_void;
        fn CGSSetWindowBackgroundBlurRadius(
            connection: *mut std::ffi::c_void,
            window_number: u32,
            radius: i32,
        ) -> i32;
    }

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: the handle is this window's live content view on the main thread, and the
    // window it answers is live while the view is; the radius call takes plain values.
    unsafe {
        let view = handle.ns_view.as_ptr().cast::<AnyObject>();
        let ns_window: *mut AnyObject = msg_send![&*view, window];
        if ns_window.is_null() {
            return;
        }
        let number: isize = msg_send![&*ns_window, windowNumber];
        CGSSetWindowBackgroundBlurRadius(CGSDefaultConnectionForThread(), number as u32, radius);
    }
}

#[cfg(not(target_os = "macos"))]
fn blur(_: &Window, _: i32) {}
