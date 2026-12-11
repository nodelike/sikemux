use gpui::{
    point, px, size, AnyWindowHandle, App, Bounds, DisplayId, Entity, Global, Pixels, Size, Task,
    Window, WindowBounds,
};
use serde::{Deserialize, Serialize};
use sikemux_process::{files, paths};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::workbench::Workbench;
use crate::WINDOW_SIZE;

pub const MIN_WINDOW_SIZE: (f32, f32) = (860., 540.);
const MIN_CAPTURE_SIDE: f32 = 100.;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    Windowed,
    Maximized,
    Fullscreen,
}

impl WindowMode {
    fn from_bounds(bounds: WindowBounds) -> (Self, Bounds<Pixels>) {
        match bounds {
            WindowBounds::Windowed(rect) => (Self::Windowed, rect),
            WindowBounds::Maximized(rect) => (Self::Maximized, rect),
            WindowBounds::Fullscreen(rect) => (Self::Fullscreen, rect),
        }
    }

    fn wrap(self, rect: Bounds<Pixels>) -> WindowBounds {
        match self {
            Self::Windowed => WindowBounds::Windowed(rect),
            Self::Maximized => WindowBounds::Maximized(rect),
            Self::Fullscreen => WindowBounds::Fullscreen(rect),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindowBounds {
    pub mode: WindowMode,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_uuid: Option<String>,
}

impl SavedWindowBounds {
    fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width >= MIN_CAPTURE_SIDE
            && self.height >= MIN_CAPTURE_SIDE
    }

    fn rect(&self) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(self.x), px(self.y)),
            size: size(px(self.width), px(self.height)),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayInfo {
    pub id: DisplayId,
    pub uuid: Option<String>,
    pub visible_bounds: Bounds<Pixels>,
    pub is_primary: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedWindow {
    pub bounds: WindowBounds,
    pub display_id: Option<DisplayId>,
}

pub struct InitialWindow {
    pub bounds: WindowBounds,
    pub display_id: Option<DisplayId>,
    pub saved: Option<SavedWindowBounds>,
}

pub fn is_bypassed() -> bool {
    std::env::var_os("SIKEMUX_SHOT").is_some() || std::env::var_os("SIKEMUX_GPUI_DRIVE").is_some()
}

pub fn platform_default_frame_margin() -> Size<Pixels> {
    // Reserve room for non-macOS window frames so default placement never pushes the top above y = 0.
    if cfg!(target_os = "macos") {
        size(px(0.), px(0.))
    } else if cfg!(target_os = "windows") {
        size(px(24.), px(16.))
    } else {
        size(px(24.), px(48.))
    }
}

pub fn initial_window(cx: &App) -> InitialWindow {
    let saved = if is_bypassed() {
        None
    } else {
        storage_path().and_then(|path| read_from(&path))
    };
    let displays = connected_displays(cx);
    let resolved = resolve_initial_bounds(
        saved.as_ref(),
        &displays,
        None,
        platform_default_frame_margin(),
    );
    InitialWindow {
        bounds: resolved.bounds,
        display_id: resolved.display_id,
        saved,
    }
}

pub fn resolve_initial_bounds(
    saved: Option<&SavedWindowBounds>,
    displays: &[DisplayInfo],
    explicit_override: Option<WindowBounds>,
    default_frame_margin: Size<Pixels>,
) -> ResolvedWindow {
    if let Some(bounds) = explicit_override {
        return ResolvedWindow {
            bounds,
            display_id: None,
        };
    }

    if let Some(saved) = saved.filter(|saved| saved.is_valid()) {
        if let Some(display) = pick_display(saved, displays) {
            let clamped = clamp_to_visible(saved.rect(), display.visible_bounds);
            return ResolvedWindow {
                bounds: saved.mode.wrap(clamped),
                display_id: Some(display.id),
            };
        }
        let rect = Bounds {
            origin: point(px(saved.x), px(saved.y)),
            size: size(
                px(saved.width.max(MIN_WINDOW_SIZE.0)),
                px(saved.height.max(MIN_WINDOW_SIZE.1)),
            ),
        };
        return ResolvedWindow {
            bounds: saved.mode.wrap(rect),
            display_id: None,
        };
    }

    default_window_bounds(displays, default_frame_margin)
}

pub fn capture_snapshot(
    window_bounds: WindowBounds,
    display_uuid: Option<String>,
    previous: Option<&SavedWindowBounds>,
) -> Option<SavedWindowBounds> {
    let (mode, rect) = WindowMode::from_bounds(window_bounds);
    let candidate = SavedWindowBounds {
        mode,
        x: f32::from(rect.origin.x),
        y: f32::from(rect.origin.y),
        width: f32::from(rect.size.width),
        height: f32::from(rect.size.height),
        display_uuid: display_uuid.clone(),
    };
    if candidate.is_valid() {
        return Some(candidate);
    }
    // GPUI on macOS initializes fullscreen restore bounds to 0x0 until a transition finishes;
    // keep the last valid windowed rect when entering fullscreen/maximized.
    if mode != WindowMode::Windowed {
        if let Some(previous) = previous.filter(|previous| previous.is_valid()) {
            return Some(SavedWindowBounds {
                mode,
                x: previous.x,
                y: previous.y,
                width: previous.width,
                height: previous.height,
                display_uuid: display_uuid.or_else(|| previous.display_uuid.clone()),
            });
        }
    }
    None
}

pub fn read_from(path: &Path) -> Option<SavedWindowBounds> {
    files::read_or_set_aside(path, |bytes| {
        serde_json::from_slice::<SavedWindowBounds>(bytes)
    })
    .filter(SavedWindowBounds::is_valid)
}

pub fn write_to(path: &Path, saved: &SavedWindowBounds) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(saved).map_err(std::io::Error::other)?;
    files::write_atomic_unsynced(path, &bytes, true)
}

pub fn follow(
    window_handle: AnyWindowHandle,
    bench: &Entity<Workbench>,
    initial_saved: Option<SavedWindowBounds>,
    cx: &mut App,
) {
    if is_bypassed() {
        return;
    }
    let Some(path) = storage_path() else {
        return;
    };
    let persister = Arc::new(Persister::new(path, initial_saved));
    cx.set_global(Tracker {
        window_handle,
        persister: Arc::clone(&persister),
        debounce: None,
    });

    let _ = window_handle.update(cx, |_, window, cx| {
        if persister.has_latest() {
            // Keep the restored snapshot until the window actually moves or resizes.
        } else {
            record_from_window(&persister, window, cx);
        }
        bench.update(cx, |_, cx| {
            cx.observe_window_bounds(window, |_, window, cx| {
                schedule_save(window, cx);
            })
            .detach();
        });
        window
            .observe_window_display(|window, cx| {
                schedule_save(window, cx);
            })
            .detach();
    });

    cx.on_app_restart(|cx| {
        flush(cx);
    })
    .detach();
    cx.on_app_quit(|cx| {
        flush(cx);
        async {}
    })
    .detach();
}

pub(crate) fn flush_window(window: &Window, cx: &mut App) {
    if !cx.has_global::<Tracker>() {
        return;
    }
    let persister = {
        let tracker = cx.global_mut::<Tracker>();
        tracker.debounce = None;
        Arc::clone(&tracker.persister)
    };
    record_from_window(&persister, window, cx);
    persister.flush_now();
}

pub(crate) fn flush(cx: &mut App) {
    if !cx.has_global::<Tracker>() {
        return;
    }
    let (window_handle, persister) = {
        let tracker = cx.global_mut::<Tracker>();
        tracker.debounce = None;
        (tracker.window_handle, Arc::clone(&tracker.persister))
    };
    let _ = window_handle.update(cx, |_, window, cx| {
        record_from_window(&persister, window, cx);
    });
    persister.flush_now();
}

fn schedule_save(window: &Window, cx: &mut App) {
    let Some(persister) = cx
        .try_global::<Tracker>()
        .map(|tracker| Arc::clone(&tracker.persister))
    else {
        return;
    };
    let Some(generation) = record_from_window(&persister, window, cx) else {
        return;
    };
    let timer = cx.background_executor().timer(SAVE_DEBOUNCE);
    let task = cx.background_executor().spawn(async move {
        timer.await;
        persister.write_if_current(generation);
    });
    cx.global_mut::<Tracker>().debounce = Some(task);
}

fn record_from_window(persister: &Persister, window: &Window, cx: &App) -> Option<u64> {
    let display_uuid = window
        .display(cx)
        .and_then(|display| display.uuid().ok())
        .map(|uuid| uuid.to_string());
    persister.record_window_bounds(window.window_bounds(), display_uuid)
}

fn storage_path() -> Option<PathBuf> {
    paths::config_file("window-bounds", "json")
}

fn connected_displays(cx: &App) -> Vec<DisplayInfo> {
    let primary_id = cx.primary_display().map(|display| display.id());
    cx.displays()
        .into_iter()
        .map(|display| {
            let id = display.id();
            DisplayInfo {
                id,
                uuid: display.uuid().ok().map(|uuid| uuid.to_string()),
                visible_bounds: display.visible_bounds(),
                is_primary: primary_id == Some(id),
            }
        })
        .collect()
}

fn pick_display<'a>(
    saved: &SavedWindowBounds,
    displays: &'a [DisplayInfo],
) -> Option<&'a DisplayInfo> {
    if let Some(saved_uuid) = saved.display_uuid.as_deref() {
        if let Some(matched) = displays
            .iter()
            .find(|display| display.uuid.as_deref() == Some(saved_uuid))
        {
            return Some(matched);
        }
    } else {
        let saved_rect = saved.rect();
        if let Some(best) = displays
            .iter()
            .filter_map(|display| {
                let area = intersection_area(saved_rect, display.visible_bounds);
                (area > 0.).then_some((area, display))
            })
            .max_by(|(a, _), (b, _)| a.total_cmp(b))
            .map(|(_, display)| display)
        {
            return Some(best);
        }
    }
    displays
        .iter()
        .find(|display| display.is_primary)
        .or_else(|| displays.first())
}

fn intersection_area(a: Bounds<Pixels>, b: Bounds<Pixels>) -> f32 {
    let ax0 = f32::from(a.origin.x);
    let ay0 = f32::from(a.origin.y);
    let ax1 = ax0 + f32::from(a.size.width);
    let ay1 = ay0 + f32::from(a.size.height);

    let bx0 = f32::from(b.origin.x);
    let by0 = f32::from(b.origin.y);
    let bx1 = bx0 + f32::from(b.size.width);
    let by1 = by0 + f32::from(b.size.height);

    let width = (ax1.min(bx1) - ax0.max(bx0)).max(0.);
    let height = (ay1.min(by1) - ay0.max(by0)).max(0.);
    width * height
}

fn clamp_to_visible(rect: Bounds<Pixels>, visible: Bounds<Pixels>) -> Bounds<Pixels> {
    let max_w = f32::from(visible.size.width).max(1.);
    let max_h = f32::from(visible.size.height).max(1.);
    let min_w = MIN_WINDOW_SIZE.0.min(max_w);
    let min_h = MIN_WINDOW_SIZE.1.min(max_h);
    let width = f32::from(rect.size.width).clamp(min_w, max_w);
    let height = f32::from(rect.size.height).clamp(min_h, max_h);
    let min_x = f32::from(visible.origin.x);
    let min_y = f32::from(visible.origin.y);
    let max_x = (min_x + max_w - width).max(min_x);
    let max_y = (min_y + max_h - height).max(min_y);
    let x = f32::from(rect.origin.x).clamp(min_x, max_x);
    let y = f32::from(rect.origin.y).clamp(min_y, max_y);
    Bounds {
        origin: point(px(x), px(y)),
        size: size(px(width), px(height)),
    }
}

fn default_window_bounds(
    displays: &[DisplayInfo],
    default_frame_margin: Size<Pixels>,
) -> ResolvedWindow {
    let Some(display) = displays
        .iter()
        .find(|display| display.is_primary)
        .or_else(|| displays.first())
    else {
        return ResolvedWindow {
            bounds: WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WINDOW_SIZE.0), px(WINDOW_SIZE.1)),
            }),
            display_id: None,
        };
    };

    let visible = display.visible_bounds;
    let max_w = (f32::from(visible.size.width) - f32::from(default_frame_margin.width)).max(1.);
    let max_h = (f32::from(visible.size.height) - f32::from(default_frame_margin.height)).max(1.);
    let width = WINDOW_SIZE.0.min(max_w);
    let height = WINDOW_SIZE.1.min(max_h);
    let x = f32::from(visible.origin.x) + ((f32::from(visible.size.width) - width) / 2.).max(0.);
    let y = f32::from(visible.origin.y) + ((f32::from(visible.size.height) - height) / 2.).max(0.);
    ResolvedWindow {
        bounds: WindowBounds::Windowed(Bounds {
            origin: point(px(x), px(y)),
            size: size(px(width), px(height)),
        }),
        display_id: Some(display.id),
    }
}

struct Tracker {
    window_handle: AnyWindowHandle,
    persister: Arc<Persister>,
    debounce: Option<Task<()>>,
}

impl Global for Tracker {}

struct PersistState {
    latest: Option<SavedWindowBounds>,
    written: Option<SavedWindowBounds>,
    generation: u64,
}

struct Persister {
    path: PathBuf,
    state: Mutex<PersistState>,
    io_lock: Mutex<()>,
}

impl Persister {
    fn new(path: PathBuf, initial: Option<SavedWindowBounds>) -> Self {
        Self {
            path,
            state: Mutex::new(PersistState {
                latest: initial.clone(),
                written: initial,
                generation: 0,
            }),
            io_lock: Mutex::new(()),
        }
    }

    fn has_latest(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .latest
            .is_some()
    }

    fn record_window_bounds(
        &self,
        window_bounds: WindowBounds,
        display_uuid: Option<String>,
    ) -> Option<u64> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let snapshot = capture_snapshot(window_bounds, display_uuid, state.latest.as_ref())?;
        state.latest = Some(snapshot);
        state.generation = state.generation.wrapping_add(1);
        Some(state.generation)
    }

    fn write_if_current(&self, expected_generation: u64) {
        let _io = self
            .io_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let snapshot = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.generation != expected_generation || state.latest == state.written {
                return;
            }
            let Some(snapshot) = state.latest.clone() else {
                return;
            };
            snapshot
        };
        if write_to(&self.path, &snapshot).is_ok() {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.latest.as_ref() == Some(&snapshot) {
                state.written = Some(snapshot);
            }
        }
    }

    fn flush_now(&self) {
        let _io = self
            .io_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let snapshot = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.generation = state.generation.wrapping_add(1);
            if state.latest == state.written {
                return;
            }
            let Some(snapshot) = state.latest.clone() else {
                return;
            };
            snapshot
        };
        if write_to(&self.path, &snapshot).is_ok() {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.latest.as_ref() == Some(&snapshot) {
                state.written = Some(snapshot);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(
        id: u64,
        uuid: Option<&str>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        is_primary: bool,
    ) -> DisplayInfo {
        DisplayInfo {
            id: DisplayId::new(id),
            uuid: uuid.map(str::to_owned),
            visible_bounds: Bounds {
                origin: point(px(x), px(y)),
                size: size(px(width), px(height)),
            },
            is_primary,
        }
    }

    #[test]
    fn round_trips_saved_bounds_through_disk() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("window-bounds.json");

        for sample in [
            SavedWindowBounds {
                mode: WindowMode::Windowed,
                x: 120.5,
                y: 48.0,
                width: 1680.0,
                height: 1020.0,
                display_uuid: Some("display-main".into()),
            },
            SavedWindowBounds {
                mode: WindowMode::Maximized,
                x: 0.0,
                y: 25.0,
                width: 1512.0,
                height: 957.0,
                display_uuid: None,
            },
            SavedWindowBounds {
                mode: WindowMode::Fullscreen,
                x: -1440.0,
                y: 0.0,
                width: 1440.0,
                height: 900.0,
                display_uuid: Some("display-left".into()),
            },
        ] {
            write_to(&path, &sample)?;
            assert_eq!(read_from(&path), Some(sample));
        }

        Ok(())
    }

    #[test]
    fn clamps_offscreen_and_unplugged_display_bounds() {
        let laptop = display(1, Some("laptop"), 0., 25., 1512., 957., true);

        let unplugged = SavedWindowBounds {
            mode: WindowMode::Windowed,
            x: 2400.,
            y: 600.,
            width: 2400.,
            height: 1400.,
            display_uuid: Some("external-4k".into()),
        };
        let resolved = resolve_initial_bounds(
            Some(&unplugged),
            std::slice::from_ref(&laptop),
            None,
            size(px(0.), px(0.)),
        );
        assert_eq!(resolved.display_id, Some(DisplayId::new(1)));
        assert_eq!(
            resolved.bounds,
            WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(25.)),
                size: size(px(1512.), px(957.)),
            })
        );

        let offscreen_negative = SavedWindowBounds {
            mode: WindowMode::Windowed,
            x: -1800.,
            y: -200.,
            width: 500.,
            height: 300.,
            display_uuid: None,
        };
        let resolved = resolve_initial_bounds(
            Some(&offscreen_negative),
            &[laptop],
            None,
            size(px(0.), px(0.)),
        );
        assert_eq!(resolved.display_id, Some(DisplayId::new(1)));
        assert_eq!(
            resolved.bounds,
            WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(25.)),
                size: size(px(MIN_WINDOW_SIZE.0), px(MIN_WINDOW_SIZE.1)),
            })
        );
    }

    #[test]
    fn restores_maximized_and_fullscreen_on_saved_display() {
        let primary = display(1, Some("primary"), 0., 25., 1512., 957., true);
        let external = display(2, Some("external"), 0., 0., 2560., 1415., false);
        let displays = [primary, external];

        let maximized = SavedWindowBounds {
            mode: WindowMode::Maximized,
            x: 100.,
            y: 80.,
            width: 1800.,
            height: 1100.,
            display_uuid: Some("external".into()),
        };
        let resolved =
            resolve_initial_bounds(Some(&maximized), &displays, None, size(px(0.), px(0.)));
        assert_eq!(resolved.display_id, Some(DisplayId::new(2)));
        assert_eq!(
            resolved.bounds,
            WindowBounds::Maximized(Bounds {
                origin: point(px(100.), px(80.)),
                size: size(px(1800.), px(1100.)),
            })
        );

        let fullscreen = SavedWindowBounds {
            mode: WindowMode::Fullscreen,
            x: 200.,
            y: 120.,
            width: 1600.,
            height: 1000.,
            display_uuid: Some("external".into()),
        };
        let resolved =
            resolve_initial_bounds(Some(&fullscreen), &displays, None, size(px(0.), px(0.)));
        assert_eq!(resolved.display_id, Some(DisplayId::new(2)));
        assert_eq!(
            resolved.bounds,
            WindowBounds::Fullscreen(Bounds {
                origin: point(px(200.), px(120.)),
                size: size(px(1600.), px(1000.)),
            })
        );

        let zero_fullscreen = WindowBounds::Fullscreen(Bounds::default());
        let captured = capture_snapshot(zero_fullscreen, Some("external".into()), Some(&maximized));
        assert_eq!(
            captured,
            Some(SavedWindowBounds {
                mode: WindowMode::Fullscreen,
                x: 100.,
                y: 80.,
                width: 1800.,
                height: 1100.,
                display_uuid: Some("external".into()),
            })
        );
    }

    #[test]
    fn explicit_override_bypasses_saved_bounds() {
        let primary = display(1, Some("primary"), 0., 25., 1512., 957., true);
        let saved = SavedWindowBounds {
            mode: WindowMode::Fullscreen,
            x: 40.,
            y: 40.,
            width: 1400.,
            height: 900.,
            display_uuid: Some("primary".into()),
        };
        let shot_bounds = WindowBounds::Windowed(Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(1440.), px(900.)),
        });
        let resolved = resolve_initial_bounds(
            Some(&saved),
            &[primary],
            Some(shot_bounds),
            size(px(0.), px(0.)),
        );
        assert_eq!(resolved.bounds, shot_bounds);
        assert_eq!(resolved.display_id, None);
    }

    #[test]
    fn flush_supersedes_stale_debounce_and_ignores_degenerate_windowed_bounds(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("window-bounds.json");
        let persister = Persister::new(path.clone(), None);

        let first = WindowBounds::Windowed(Bounds {
            origin: point(px(10.), px(30.)),
            size: size(px(1200.), px(800.)),
        });
        let stale_gen = persister.record_window_bounds(first, Some("main".into()));
        assert!(stale_gen.is_some());

        let second = WindowBounds::Windowed(Bounds {
            origin: point(px(40.), px(60.)),
            size: size(px(1600.), px(960.)),
        });
        assert!(persister
            .record_window_bounds(second, Some("main".into()))
            .is_some());

        // Minimized or transient zero-sized Windowed bounds must not overwrite the valid rect.
        let minimized = WindowBounds::Windowed(Bounds {
            origin: point(px(-32000.), px(-32000.)),
            size: size(px(160.), px(28.)),
        });
        assert_eq!(
            persister.record_window_bounds(minimized, Some("main".into())),
            None
        );

        persister.flush_now();
        if let Some(generation) = stale_gen {
            persister.write_if_current(generation);
        }

        assert_eq!(
            read_from(&path),
            Some(SavedWindowBounds {
                mode: WindowMode::Windowed,
                x: 40.,
                y: 60.,
                width: 1600.,
                height: 960.,
                display_uuid: Some("main".into()),
            })
        );
        Ok(())
    }
}
