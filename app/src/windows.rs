//! Window factory and shared-process close/restore lifecycle.

use gpui_kit::{
    px, size, AnyWindowHandle, App, AppContext, Context, Entity, Styled, TitlebarOptions, Window,
    WindowDecorations, WindowId, WindowOptions,
};

use crate::hosts::Place;
use crate::store::{AppStore, SharedStore, WindowScope};
use crate::visits::Visit;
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
    open_showing(store, initial, focus, None, cx)
}

fn open_showing(
    store: &Entity<AppStore>,
    initial: InitialWindow,
    focus: bool,
    showing: Option<&Visit>,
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
    if let Some(visit) = showing {
        bench.update(cx, |bench, _| {
            bench.fresh = false;
            bench.pin_visit(visit);
        });
    }
    seed(store, window.window_id(), &bench, cx);
    Some((window, bench))
}

/// Gives a window opened later what the core told the others before it was there.
fn seed(store: &Entity<AppStore>, window_id: WindowId, bench: &Entity<Workbench>, cx: &mut App) {
    let version = store.read(cx).connection.version.clone();
    if version.is_empty() {
        return;
    }
    let other = (store.read(cx).windows.latest_first().into_iter())
        .find(|(id, _)| *id != window_id)
        .and_then(|(_, entry)| entry.bench.upgrade());
    let known = other.map(|other| {
        let other = other.read(cx);
        let mut feeds = crate::hosts::Feeds::default();
        feeds.catch_up(&other.feeds);
        (feeds, other.remote.clone())
    });
    bench.update(cx, |bench, cx| {
        if let Some((feeds, remote)) = known {
            bench.feeds.catch_up(&feeds);
            bench.remote = remote;
        }
        if let Some(preferences) = bench.preferences.clone() {
            bench.follow_rails(&preferences);
        }
        let here = core::Target::here(&bench.asks);
        for read in crate::reads::Read::FROM_THE_START {
            here.answer_plain(read);
        }
        bench.apply_connected(version, false, cx);
        crate::agents::setup::settle(bench, cx);
        bench.note_place();
        bench.watch_picture(cx);
        bench.settle_add_account(cx);
        bench.show_front(cx);
    });
}

/// What a window opened from another one starts on.
pub(crate) enum Start {
    /// The tab in front last that no other window has.
    Free,
    /// This tab, taken from the window it is live in.
    Tab(Visit),
    /// The chat of an agent no tab shows yet.
    Agent(String, Place),
}

/// Opens a window beside `from`, in front, once the current update is over.
pub(crate) fn open_beside(
    from: &Window,
    scope: WindowScope,
    start: Start,
    cx: &mut Context<Workbench>,
) {
    let initial = window_bounds::beside(from, scope, cx);
    let store = cx.global::<SharedStore>().0.clone();
    cx.defer(move |cx| {
        let tab = match &start {
            Start::Tab(visit) => Some(visit),
            _ => None,
        };
        let Some((handle, bench)) = open_showing(&store, initial, true, tab, cx) else {
            return;
        };
        store.update(cx, |store, _| {
            store.windows.came_forward(handle.window_id())
        });
        let _ = handle.update(cx, |_, window, cx| {
            bench.update(cx, |bench, cx| match start {
                Start::Free => {}
                Start::Tab(_) => bench.bring_here(window, cx),
                Start::Agent(id, place) => bench.open_agent_at(&id, place, cx),
            });
        });
    });
}

/// Closes one of several windows. Its agents and tabs carry on in the core.
pub(crate) fn close(
    store: &Entity<AppStore>,
    window_id: WindowId,
    handle: AnyWindowHandle,
    cx: &mut App,
) {
    close_cleanup(store, window_id, cx);
    let _ = handle.update(cx, |_, window, _| window.remove_window());
}

/// Hands what the closed window held to those still open.
fn settle_others(store: &Entity<AppStore>, closed: WindowId, cx: &mut App) {
    let (primary, benches) = {
        let windows = &store.read(cx).windows;
        (windows.primary().map(|(id, ..)| id), windows.all_benches())
    };
    let alone = benches.len() == 1;
    for (id, bench) in benches {
        let _ = bench.update(cx, |bench, cx| {
            if primary == Some(id) && !bench.is_primary {
                bench.is_primary = true;
                window_bounds::note_window(id, bench.scope.clone(), true, cx);
            }
            if bench.stage_elsewhere == Some(closed) {
                bench.show_front(cx);
            }
            if alone {
                bench.push_front(cx);
            }
            bench.redraw_all(cx);
        });
    }
}

/// Titles this window after what it shows, as the Window menu and Mission Control list it.
pub(crate) fn name(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let title = bench.window_title();
    if bench.titled == title {
        return;
    }
    bench.titled = title.clone();
    let window = bench.window_handle();
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, _| window.set_window_title(&title));
    });
}

/// Cleans up all per-window state as one of several windows closes, without touching Core sessions.
pub(crate) fn close_cleanup(store: &Entity<AppStore>, window_id: WindowId, cx: &mut App) {
    let closing = (store.read(cx).windows.entry(window_id)).map(|entry| entry.bench.clone());
    if let Some(bench) = closing {
        let _ = bench.update(cx, |bench, cx| bench.let_go_of_all(cx));
    }
    let _ = (store.read(cx).asks).send(core::Ask::WindowClosed(window_id.as_u64()));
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
    let store = store.clone();
    cx.defer(move |cx| settle_others(&store, window_id, cx));
}
