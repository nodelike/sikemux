use gpui::{
    point, px, size, AnyWindowHandle, App, Bounds, DisplayId, Entity, Global, Pixels, Size, Task,
    Window, WindowBounds, WindowId,
};
use serde::{Deserialize, Serialize};
use sikemux_process::{files, paths};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::store::WindowScope;
use crate::workbench::Workbench;
use crate::WINDOW_SIZE;

/// How far a new window sits from the one it opened from.
const BESIDE_STEP: f32 = 28.;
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum SavedWindowScope {
    All,
    Space(String),
    Project(String),
}

impl From<&WindowScope> for SavedWindowScope {
    fn from(scope: &WindowScope) -> Self {
        match scope {
            WindowScope::All => Self::All,
            WindowScope::Space(id) => Self::Space(id.clone()),
            WindowScope::Project(id) => Self::Project(id.clone()),
        }
    }
}

impl From<SavedWindowScope> for WindowScope {
    fn from(scope: SavedWindowScope) -> Self {
        match scope {
            SavedWindowScope::All => Self::All,
            SavedWindowScope::Space(id) => Self::Space(id),
            SavedWindowScope::Project(id) => Self::Project(id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub is_primary: bool,
    pub scope: SavedWindowScope,
    pub bounds: SavedWindowBounds,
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
    pub is_primary: bool,
    pub scope: WindowScope,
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

pub fn initial_windows(cx: &App) -> Vec<InitialWindow> {
    let displays = connected_displays(cx);
    let margin = platform_default_frame_margin();
    if is_bypassed() {
        let resolved = resolve_initial_bounds(None, &displays, None, margin);
        return vec![InitialWindow {
            is_primary: true,
            scope: WindowScope::All,
            bounds: resolved.bounds,
            display_id: resolved.display_id,
            saved: None,
        }];
    }

    let mut entries = windows_storage_path()
        .and_then(|path| read_windows_from(&path))
        .unwrap_or_default();
    if entries.is_empty() {
        // One-time read of legacy single-window bounds when windows.json does not exist yet.
        let saved = legacy_storage_path().and_then(|path| read_from(&path));
        let resolved = resolve_initial_bounds(saved.as_ref(), &displays, None, margin);
        return vec![InitialWindow {
            is_primary: true,
            scope: WindowScope::All,
            bounds: resolved.bounds,
            display_id: resolved.display_id,
            saved,
        }];
    }

    if !entries.iter().any(|entry| entry.is_primary) {
        if let Some(first) = entries.first_mut() {
            first.is_primary = true;
        }
    }
    sikemux_base::sort::by_key(&mut entries, |entry| !entry.is_primary);
    entries
        .into_iter()
        .map(|entry| {
            let resolved = resolve_initial_bounds(Some(&entry.bounds), &displays, None, margin);
            InitialWindow {
                is_primary: entry.is_primary,
                scope: entry.scope.into(),
                bounds: resolved.bounds,
                display_id: resolved.display_id,
                saved: Some(entry.bounds),
            }
        })
        .collect()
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
        serde_json::from_slice::<serde_json::Value>(bytes)
            .and_then(serde_json::from_value::<SavedWindowBounds>)
    })
    .filter(SavedWindowBounds::is_valid)
}

pub fn write_to(path: &Path, saved: &SavedWindowBounds) -> std::io::Result<()> {
    let bytes = serde_json::to_value(saved)
        .and_then(|value| sikemux_base::json::to_vec_pretty(&value))
        .map_err(std::io::Error::other)?;
    files::write_atomic_unsynced(path, &bytes, true)
}

fn read_windows_from(path: &Path) -> Option<Vec<SavedWindow>> {
    let entries = files::read_or_set_aside(path, |bytes| {
        serde_json::from_slice::<serde_json::Value>(bytes)
            .and_then(serde_json::from_value::<Vec<SavedWindow>>)
    })?;
    let valid: Vec<SavedWindow> = entries
        .into_iter()
        .filter(|entry| entry.bounds.is_valid())
        .collect();
    (!valid.is_empty()).then_some(valid)
}

fn write_windows_to(path: &Path, windows: &[SavedWindow]) -> std::io::Result<()> {
    let bytes = serde_json::to_value(windows)
        .and_then(|value| sikemux_base::json::to_vec_pretty(&value))
        .map_err(std::io::Error::other)?;
    files::write_atomic_unsynced(path, &bytes, true)
}

pub fn follow_window(
    window_handle: AnyWindowHandle,
    bench: &Entity<Workbench>,
    scope: WindowScope,
    is_primary: bool,
    initial_saved: Option<SavedWindowBounds>,
    cx: &mut App,
) {
    if is_bypassed() {
        return;
    }
    let Some(path) = windows_storage_path() else {
        return;
    };
    let window_id = window_handle.window_id();
    let first = !cx.has_global::<Tracker>();
    if first {
        cx.set_global(Tracker {
            windows: HashMap::new(),
            order: Vec::new(),
            persister: Arc::new(WindowsPersister::new(path)),
            debounce: None,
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

    let _ = window_handle.update(cx, |_, window, cx| {
        let initial = initial_saved.or_else(|| capture_from_window(window, None, cx));
        {
            let tracker = cx.global_mut::<Tracker>();
            if !tracker.order.contains(&window_id) {
                tracker.order.push(window_id);
            }
            tracker.windows.insert(
                window_id,
                TrackedWindow {
                    handle: window_handle,
                    is_primary,
                    scope,
                    latest: initial,
                },
            );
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
}

pub(crate) fn forget_window(window_id: WindowId, cx: &mut App) {
    if !cx.has_global::<Tracker>() {
        return;
    }
    let (persister, snapshot) = {
        let tracker = cx.global_mut::<Tracker>();
        tracker.debounce = None;
        tracker.windows.remove(&window_id);
        tracker.order.retain(|id| *id != window_id);
        (Arc::clone(&tracker.persister), tracker.snapshot())
    };
    persister.flush_now(snapshot);
}

/// Keeps `scope` as what the window shows, and whether it is the primary one, from now on.
pub(crate) fn note_window(window_id: WindowId, scope: WindowScope, primary: bool, cx: &mut App) {
    if !cx.has_global::<Tracker>() {
        return;
    }
    let (persister, snapshot) = {
        let tracker = cx.global_mut::<Tracker>();
        if let Some(entry) = tracker.windows.get_mut(&window_id) {
            entry.scope = scope;
            entry.is_primary = primary;
        }
        (Arc::clone(&tracker.persister), tracker.snapshot())
    };
    persister.flush_now(snapshot);
}

pub(crate) fn flush_window(window: &Window, cx: &mut App) {
    if !cx.has_global::<Tracker>() {
        return;
    }
    let window_id = window.window_handle().window_id();
    let display_uuid = window
        .display(cx)
        .and_then(|display| display.uuid().ok())
        .map(|uuid| uuid.to_string());
    let bounds = window.window_bounds();
    let (persister, snapshot) = {
        let tracker = cx.global_mut::<Tracker>();
        tracker.debounce = None;
        if let Some(entry) = tracker.windows.get_mut(&window_id) {
            if let Some(captured) = capture_snapshot(bounds, display_uuid, entry.latest.as_ref()) {
                entry.latest = Some(captured);
            }
        }
        (Arc::clone(&tracker.persister), tracker.snapshot())
    };
    persister.flush_now(snapshot);
}

pub(crate) fn flush(cx: &mut App) {
    if !cx.has_global::<Tracker>() {
        return;
    }
    let handles: Vec<(WindowId, AnyWindowHandle)> = {
        let tracker = cx.global_mut::<Tracker>();
        tracker.debounce = None;
        tracker
            .order
            .iter()
            .filter_map(|id| tracker.windows.get(id).map(|entry| (*id, entry.handle)))
            .collect()
    };
    for (window_id, handle) in handles {
        let _ = handle.update(cx, |_, window, cx| {
            let previous = cx
                .global::<Tracker>()
                .windows
                .get(&window_id)
                .and_then(|entry| entry.latest.as_ref())
                .cloned();
            if let Some(captured) = capture_from_window(window, previous.as_ref(), cx) {
                if let Some(entry) = cx.global_mut::<Tracker>().windows.get_mut(&window_id) {
                    entry.latest = Some(captured);
                }
            }
        });
    }
    let (persister, snapshot) = {
        let tracker = cx.global::<Tracker>();
        (Arc::clone(&tracker.persister), tracker.snapshot())
    };
    persister.flush_now(snapshot);
}

fn schedule_save(window: &Window, cx: &mut App) {
    if !cx.has_global::<Tracker>() {
        return;
    }
    let window_id = window.window_handle().window_id();
    let display_uuid = window
        .display(cx)
        .and_then(|display| display.uuid().ok())
        .map(|uuid| uuid.to_string());
    let bounds = window.window_bounds();
    let (persister, snapshot) = {
        let tracker = cx.global_mut::<Tracker>();
        let Some(entry) = tracker.windows.get_mut(&window_id) else {
            return;
        };
        let Some(captured) = capture_snapshot(bounds, display_uuid, entry.latest.as_ref()) else {
            return;
        };
        entry.latest = Some(captured);
        (Arc::clone(&tracker.persister), tracker.snapshot())
    };
    let Some(generation) = persister.record(snapshot) else {
        return;
    };
    let timer = cx.background_executor().timer(SAVE_DEBOUNCE);
    let task = cx.background_executor().spawn(async move {
        timer.await;
        persister.write_if_current(generation);
    });
    cx.global_mut::<Tracker>().debounce = Some(task);
}

fn capture_from_window(
    window: &Window,
    previous: Option<&SavedWindowBounds>,
    cx: &App,
) -> Option<SavedWindowBounds> {
    let display_uuid = window
        .display(cx)
        .and_then(|display| display.uuid().ok())
        .map(|uuid| uuid.to_string());
    capture_snapshot(window.window_bounds(), display_uuid, previous)
}

/// Where a window opened from `from` goes: as large, a step down and to the right.
pub(crate) fn beside(from: &Window, scope: WindowScope, cx: &App) -> InitialWindow {
    let display = from.display(cx);
    let mut rect = from.window_bounds().get_bounds();
    rect.origin += point(px(BESIDE_STEP), px(BESIDE_STEP));
    if let Some(display) = &display {
        rect = clamp_to_visible(rect, display.visible_bounds());
    }
    InitialWindow {
        is_primary: false,
        scope,
        bounds: WindowBounds::Windowed(rect),
        display_id: display.map(|display| display.id()),
        saved: None,
    }
}

fn legacy_storage_path() -> Option<PathBuf> {
    paths::config_file("window-bounds", "json")
}

fn windows_storage_path() -> Option<PathBuf> {
    paths::config_file("windows", "json")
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

struct TrackedWindow {
    handle: AnyWindowHandle,
    is_primary: bool,
    scope: WindowScope,
    latest: Option<SavedWindowBounds>,
}

struct Tracker {
    windows: HashMap<WindowId, TrackedWindow>,
    order: Vec<WindowId>,
    persister: Arc<WindowsPersister>,
    debounce: Option<Task<()>>,
}

impl Tracker {
    fn snapshot(&self) -> Vec<SavedWindow> {
        self.order
            .iter()
            .filter_map(|id| {
                let entry = self.windows.get(id)?;
                Some(SavedWindow {
                    is_primary: entry.is_primary,
                    scope: SavedWindowScope::from(&entry.scope),
                    bounds: entry.latest.clone()?,
                })
            })
            .collect()
    }
}

impl Global for Tracker {}

struct WindowsPersistState {
    latest: Vec<SavedWindow>,
    written: Vec<SavedWindow>,
    generation: u64,
}

struct WindowsPersister {
    path: PathBuf,
    state: Mutex<WindowsPersistState>,
    io_lock: Mutex<()>,
}

impl WindowsPersister {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            state: Mutex::new(WindowsPersistState {
                latest: Vec::new(),
                written: Vec::new(),
                generation: 0,
            }),
            io_lock: Mutex::new(()),
        }
    }

    fn record(&self, snapshot: Vec<SavedWindow>) -> Option<u64> {
        if snapshot.is_empty() {
            return None;
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.latest = snapshot;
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
            if state.generation != expected_generation
                || state.latest.is_empty()
                || state.latest == state.written
            {
                return;
            }
            state.latest.clone()
        };
        if write_windows_to(&self.path, &snapshot).is_ok() {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.latest == snapshot {
                state.written = snapshot;
            }
        }
    }

    fn flush_now(&self, snapshot: Vec<SavedWindow>) {
        if snapshot.is_empty() {
            return;
        }
        let _io = self
            .io_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let to_write = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.latest = snapshot;
            state.generation = state.generation.wrapping_add(1);
            if state.latest == state.written {
                return;
            }
            state.latest.clone()
        };
        if write_windows_to(&self.path, &to_write).is_ok() {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.latest == to_write {
                state.written = to_write;
            }
        }
    }
}

#[cfg(test)]
struct Persister {
    inner: WindowsPersister,
}

#[cfg(test)]
impl Persister {
    fn new(path: PathBuf, initial: Option<SavedWindowBounds>) -> Self {
        let inner = WindowsPersister::new(path);
        if let Some(bounds) = initial {
            let entry = SavedWindow {
                is_primary: true,
                scope: SavedWindowScope::All,
                bounds,
            };
            let mut state = inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.latest = vec![entry.clone()];
            state.written = vec![entry];
        }
        Self { inner }
    }

    fn record_window_bounds(
        &self,
        window_bounds: WindowBounds,
        display_uuid: Option<String>,
    ) -> Option<u64> {
        let previous = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .latest
            .first()
            .map(|entry| entry.bounds.clone());
        let snapshot = capture_snapshot(window_bounds, display_uuid, previous.as_ref())?;
        self.inner.record(vec![SavedWindow {
            is_primary: true,
            scope: SavedWindowScope::All,
            bounds: snapshot,
        }])
    }

    fn write_if_current(&self, expected_generation: u64) {
        let _io = self
            .inner
            .io_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let snapshot = {
            let state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.generation != expected_generation
                || state.latest.is_empty()
                || state.latest == state.written
            {
                return;
            }
            state.latest.clone()
        };
        if let Some(first) = snapshot.first() {
            if write_to(&self.inner.path, &first.bounds).is_ok() {
                let mut state = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.latest == snapshot {
                    state.written = snapshot;
                }
            }
        }
    }

    fn flush_now(&self) {
        let _io = self
            .inner
            .io_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let snapshot = {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.generation = state.generation.wrapping_add(1);
            if state.latest.is_empty() || state.latest == state.written {
                return;
            }
            state.latest.clone()
        };
        if let Some(first) = snapshot.first() {
            if write_to(&self.inner.path, &first.bounds).is_ok() {
                let mut state = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.latest == snapshot {
                    state.written = snapshot;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "window_bounds_tests.rs"]
mod tests;
