//! Window factory and shared-process close/restore lifecycle.

use gpui_kit::{
    px, size, AnyWindowHandle, App, AppContext, Entity, Styled, TitlebarOptions, WindowDecorations,
    WindowId, WindowOptions,
};

use crate::store::AppStore;
use crate::window_bounds::{self, InitialWindow};
use crate::workbench::Workbench;
use crate::{core, window_buttons_at};

/// Opens a new `Workbench` window over the shared `AppStore` and wires bounds persistence.
pub fn open_window(
    store: &Entity<AppStore>,
    initial: InitialWindow,
    focus: bool,
    cx: &mut App,
) -> Option<(AnyWindowHandle, Entity<Workbench>)> {
    let options = WindowOptions {
        window_bounds: Some(initial.bounds),
        display_id: initial.display_id,
        window_min_size: Some(size(
            px(window_bounds::MIN_WINDOW_SIZE.0),
            px(window_bounds::MIN_WINDOW_SIZE.1),
        )),
        titlebar: Some(TitlebarOptions {
            title: Some("Sikemux".into()),
            appears_transparent: cfg!(any(target_os = "macos", target_os = "windows")),
            traffic_light_position: cfg!(target_os = "macos").then(window_buttons_at),
        }),
        window_decorations: Some(WindowDecorations::Server),
        app_owns_titlebar_drag: true,
        app_id: Some(core::IDENTIFIER.into()),
        focus,
        ..Default::default()
    };
    let store_for_window = store.clone();
    let scope_for_window = initial.scope.clone();
    let (window, bench) = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| {
            Workbench::in_store(
                store_for_window,
                scope_for_window,
                initial.is_primary,
                window,
                cx,
            )
        })
    })
    .ok()?;
    window_bounds::follow_window(
        window,
        &bench,
        initial.scope,
        initial.is_primary,
        initial.saved,
        cx,
    );
    // GPUI Kit's root fills the window with its theme's background, over the ground
    // that the panes' grain and picture paint on. The shell sets that ground itself.
    if let Some(root) = window.downcast::<gpui_kit::base::Root>() {
        let _ = root.update(cx, |root, _, _| {
            root.style().background = Some(gpui_kit::transparent_black().into());
        });
    }
    Some((window, bench))
}

/// Cleans up all per-window state when a secondary window closes without touching Core sessions.
pub(crate) fn close_cleanup(store: &Entity<AppStore>, window_id: WindowId, cx: &mut App) {
    let (desks, sims, handles) = {
        let store = store.read(cx);
        (
            store.desks.clone(),
            store.sims.clone(),
            store.windows.all_handles(),
        )
    };
    if let Some(desks) = desks {
        let fallback_parent = handles
            .into_iter()
            .filter(|(wid, _)| *wid != window_id)
            .find_map(|(_, handle)| {
                handle
                    .update(cx, |_, window, cx| desks.read(cx).parent_view(window))
                    .ok()
                    .flatten()
            });
        desks.update(cx, |desks, _| {
            if let Some(engine) = &desks.engine {
                engine.window_closed(window_id.as_u64(), fallback_parent);
            }
            desks.forget_window(window_id);
        });
    }
    sims.update(cx, |sims, _| {
        sims.forget_window(window_id);
    });
    window_bounds::forget_window(window_id, cx);
    AppStore::unregister_window(store, window_id, cx);
}
