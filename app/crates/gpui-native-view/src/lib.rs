//! Shows a native view, such as a web page or a PDF, in a GPUI element's place.
//!
//! - [`Surface`] is what the element moves: anything that can be shown over a
//!   frame of the window and put out of sight again.
//! - [`NativeSurface`] shares one surface between the frames that draw it.
//! - [`native_view`] is the element. It lays out like any other, hands the
//!   surface its frame whenever that changes, and puts it out of sight once
//!   the element is no longer drawn.
//! - [`document::Document`] is a surface for a file macOS draws itself: PDFs in
//!   PDFKit's view, office and iWork files in Quick Look's.
//!
//! A native view takes its place in paint order, as GPUI's own drawing does: what is
//! painted after it and over it, such as a fade, a popover or a toast, shows above it,
//! and takes the clicks where it sits. On macOS the scene overlay plane is enabled on
//! demand the first time a native view becomes visible in a window.

#[cfg(target_os = "macos")]
pub mod document;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    App, Bounds, Element, ElementId, FocusHandle, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, IntoElement, LayoutId, Pixels, Refineable, Style, StyleRefinement, Styled,
    Window, WindowId,
};

#[cfg(target_os = "linux")]
pub use linux::window_x11;
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub use macos::{
    has_click_monitor, install_key_guards_on_class, keyboard_is_seen_in_window,
    native_holds_keyboard_in_view, reclaim_keyboard_in_host,
};
#[cfg(target_os = "macos")]
pub use macos::{
    install_keyboard_guards, native_view_holds_keyboard, reclaim_keyboard_for_window,
    stand_in_for_offscreen, window_view, OwnedView,
};
#[cfg(target_os = "macos")]
pub use objc2::rc::Retained;
#[cfg(target_os = "macos")]
pub use objc2_app_kit::NSView;
#[cfg(windows)]
pub use windows::window_hwnd;

/// Something native shown in an element's place.
pub trait Surface: 'static {
    /// Shows the surface over `frame`, or puts it out of sight on `None`.
    fn place(&self, frame: Option<Frame>);

    /// The view that holds the keyboard while the element's focus handle is focused.
    #[cfg(target_os = "macos")]
    fn responder(&self) -> Option<Retained<NSView>> {
        None
    }
}

/// Where an element sits, in window points from the top left, with the window's scale factor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub bounds: Bounds<Pixels>,
    /// The part of `bounds` its ancestors let show, as a scrolled list's edge.
    pub visible: Bounds<Pixels>,
    pub scale: f32,
}

/// A surface and which element last placed it.
#[derive(Clone)]
pub struct NativeSurface(Rc<Shared>);

struct Shared {
    surface: Box<dyn Surface>,
    placed_by: Cell<u64>,
    placed: Cell<Option<Frame>>,
}

impl NativeSurface {
    pub fn new(surface: impl Surface) -> Self {
        Self(Rc::new(Shared {
            surface: Box::new(surface),
            placed_by: Cell::new(0),
            placed: Cell::new(None),
        }))
    }

    pub fn surface(&self) -> &dyn Surface {
        &*self.0.surface
    }

    /// Where the surface was last placed, or none while it is hidden.
    pub fn placed(&self) -> Option<Frame> {
        self.0.placed.get()
    }

    fn place(&self, by: u64, frame: Option<Frame>) {
        self.0.placed_by.set(by);
        if self.0.placed.replace(frame) != frame {
            self.0.surface.place(frame);
        }
    }
}

/// Shows `surface` where this element is laid out. Style it as any other element.
pub fn native_view(id: impl Into<ElementId>, surface: &NativeSurface) -> NativeView {
    NativeView {
        id: id.into(),
        surface: surface.clone(),
        focus: None,
        style: StyleRefinement::default(),
    }
}

pub struct NativeView {
    id: ElementId,
    surface: NativeSurface,
    focus: Option<FocusHandle>,
    style: StyleRefinement,
}

impl NativeView {
    /// Keeps the native keyboard focus and `focus` together: focusing either
    /// one focuses the other, and the keyboard returns to GPUI when `focus` loses it.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }
}

impl Styled for NativeView {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl IntoElement for NativeView {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for NativeView {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.refine(&self.style);
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        if let Some(focus) = &self.focus {
            window.set_focus_handle(focus, cx);
        }
        let visible = bounds.intersect(&window.content_mask().bounds);
        // Native views take no drags, so while one is held GPUI's drop targets under the view
        // must still be reached.
        let behavior = if cx.has_active_drag() {
            HitboxBehavior::Normal
        } else {
            HitboxBehavior::BlockMouseExceptScroll
        };
        let hitbox = window.insert_hitbox(visible, behavior);
        let scale = window.scale_factor();
        let frame = (!visible.is_empty()).then_some(Frame {
            bounds,
            visible,
            scale,
        });
        let Some(id) = id else {
            return hitbox;
        };
        window.with_element_state(id, |placement: Option<Placement>, window| {
            let placement = placement
                .filter(|placement| placement.shows(&self.surface))
                .unwrap_or_else(|| Placement::new(&self.surface, self.focus.as_ref(), window, cx));
            self.surface.place(placement.mark, frame);
            ((), placement)
        });
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        _: &mut App,
    ) {
        if !hitbox.bounds.is_empty() {
            ensure_scene_overlay(window);
        }
        window.paint_native_view(hitbox);
    }
}

fn ensure_scene_overlay(window: &Window) {
    let id = window.window_handle().window_id();
    let inserted = OVERLAY_ENABLED.with(|enabled| enabled.borrow_mut().insert(id));
    if !inserted {
        return;
    }
    if let Err(error) = window.enable_scene_overlay() {
        if raw_window_handle::HasWindowHandle::window_handle(window).is_ok() {
            eprintln!("sikemux: pages will cover menus, with no overlay plane: {error}");
        }
    }
}

/// An element's hold on its surface, kept from frame to frame while the element
/// is drawn. GPUI drops it with the first frame that leaves the element out.
struct Placement {
    surface: NativeSurface,
    mark: u64,
    #[cfg(target_os = "macos")]
    keyboard: Option<macos::Keyboard>,
}

thread_local! {
    static MARKS: Cell<u64> = const { Cell::new(0) };
    static OVERLAY_ENABLED: RefCell<HashSet<WindowId>> = RefCell::new(HashSet::new());
}

impl Placement {
    fn new(
        surface: &NativeSurface,
        focus: Option<&FocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let mark = MARKS.with(|marks| {
            marks.set(marks.get() + 1);
            marks.get()
        });
        #[cfg(not(target_os = "macos"))]
        let _ = (focus, window, cx);
        #[cfg(target_os = "macos")]
        macos::reclaim_keyboard_on_click();
        #[cfg(target_os = "macos")]
        macos::keep_cursor_rects_off_native_views();
        #[cfg(target_os = "macos")]
        macos::keep_keys_with_native_views();
        Self {
            surface: surface.clone(),
            mark,
            #[cfg(target_os = "macos")]
            keyboard: focus.and_then(|focus| macos::Keyboard::new(surface, focus, window, cx)),
        }
    }

    fn shows(&self, surface: &NativeSurface) -> bool {
        Rc::ptr_eq(&self.surface.0, &surface.0)
    }
}

impl Drop for Placement {
    fn drop(&mut self) {
        // A view hidden while it holds the keyboard hands it to the window, not to GPUI.
        #[cfg(target_os = "macos")]
        drop(self.keyboard.take());
        if self.surface.0.placed_by.get() == self.mark {
            self.surface.place(self.mark, None);
        }
    }
}
