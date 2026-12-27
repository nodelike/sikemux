//! The one clock every moving view keeps time by. A view drawn since the last tick is drawn
//! again in place on the next, so all that moves costs one small frame together and never
//! draws the rows around it again. Frames tick with the display, at 120 a second on a
//! ProMotion screen, and only while something moving was drawn. Views hold still while the
//! window is behind others or out of sight, and start again when it comes back.

#[cfg(not(target_os = "linux"))]
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[cfg(not(target_os = "linux"))]
use gpui::WindowId;
use gpui::{
    AnyElement, AnyWeakEntity, App, Bounds, Context, Element, ElementId, Entity, Global,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, Render, Task, Window,
};

/// Linux has no separate ground layer, so every repaint presents the whole Vulkan scene;
/// 20 fps keeps working indicators smooth without spinning a CPU core on fanless laptops.
#[cfg(target_os = "linux")]
const LINUX_TICK: Duration = Duration::from_millis(50);

/// How long the clock has run, which every moving view reads where it is from.
pub fn seconds() -> f32 {
    thread_local! {
        static STARTED: Instant = crate::motion::now();
    }
    STARTED.with(|started| {
        crate::motion::now()
            .saturating_duration_since(*started)
            .as_secs_f32()
    })
}

/// Starts what moves again when the window comes back to the front or into sight.
pub fn follow<V: 'static>(window: &mut Window, cx: &mut Context<V>) {
    cx.observe_window_activation(window, |_, _, cx| {
        crate::display_power::recheck();
        wake(cx);
    })
    .detach();
    cx.observe_window_visibility(window, |_, _, _, cx| {
        crate::display_power::recheck();
        wake(cx);
    })
    .detach();
    crate::display_power::follow(window, cx, |_, _, cx| {
        if crate::display_power::awake() {
            wake(cx);
        }
    });
}

/// Has the clock draw the view `cx` draws again on its next tick, or once the window is back
/// when it is behind others or out of sight; answers whether the view moves now.
pub fn tick<V: 'static>(window: &Window, cx: &mut Context<V>) -> bool {
    #[cfg(target_os = "linux")]
    {
        beat(window, cx, |clock| &mut clock.ticks, LINUX_TICK)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let view = AnyWeakEntity::from(cx.weak_entity());
        let clock = cx.default_global::<Clock>();
        if !crate::display_power::window_animating(window) {
            add(&mut clock.resting, view);
            return false;
        }
        let id = window.window_handle().window_id();
        let frame = clock.frames.entry(id).or_default();
        add(&mut frame.drawn, view);
        if !frame.asked {
            frame.asked = true;
            window.on_next_frame(move |_, cx| {
                let Some(frame) = cx.default_global::<Clock>().frames.get_mut(&id) else {
                    return;
                };
                frame.asked = false;
                let drawn = std::mem::take(&mut frame.drawn);
                for view in drawn.iter().filter_map(AnyWeakEntity::upgrade) {
                    cx.repaint(view.entity_id());
                }
            });
        }
        true
    }
}

/// As `tick`, for a view that changes once a second, such as a count of seconds.
pub fn second<V: 'static>(window: &Window, cx: &mut Context<V>) -> bool {
    beat(
        window,
        cx,
        |clock| &mut clock.seconds,
        Duration::from_secs(1),
    )
}

fn beat<V: 'static>(
    window: &Window,
    cx: &mut Context<V>,
    of: fn(&mut Clock) -> &mut Beat,
    every: Duration,
) -> bool {
    let view = AnyWeakEntity::from(cx.weak_entity());
    let clock = cx.default_global::<Clock>();
    if !crate::display_power::window_animating(window) {
        add(&mut clock.resting, view);
        return false;
    }
    let beat = of(clock);
    add(&mut beat.drawn, view);
    if beat.ticking.is_some() {
        return true;
    }
    let tick = cx.spawn(async move |_, cx| {
        cx.background_executor().timer(every).await;
        cx.update(|cx| {
            let beat = of(cx.default_global::<Clock>());
            beat.ticking = None;
            let drawn = std::mem::take(&mut beat.drawn);
            for view in drawn.iter().filter_map(AnyWeakEntity::upgrade) {
                cx.repaint(view.entity_id());
            }
        });
    });
    of(cx.default_global::<Clock>()).ticking = Some(tick);
    true
}

/// The views resting until the window is back; for each window, the views drawn since its
/// last frame and whether the next is asked for; and the views drawn since the last second.
#[derive(Default)]
struct Clock {
    #[cfg(not(target_os = "linux"))]
    frames: HashMap<WindowId, Frame>,
    #[cfg(target_os = "linux")]
    ticks: Beat,
    seconds: Beat,
    resting: Vec<AnyWeakEntity>,
}

#[cfg(not(target_os = "linux"))]
#[derive(Default)]
struct Frame {
    drawn: Vec<AnyWeakEntity>,
    asked: bool,
}

#[derive(Default)]
struct Beat {
    drawn: Vec<AnyWeakEntity>,
    ticking: Option<Task<()>>,
}

impl Global for Clock {}

fn wake(cx: &mut App) {
    let resting = std::mem::take(&mut cx.default_global::<Clock>().resting);
    for view in resting.iter().filter_map(AnyWeakEntity::upgrade) {
        cx.repaint(view.entity_id());
    }
}

fn add(views: &mut Vec<AnyWeakEntity>, view: AnyWeakEntity) {
    if !views
        .iter()
        .any(|known| known.entity_id() == view.entity_id())
    {
        views.push(view);
    }
}

/// Where a moving view sits in a row: it keeps the view under `key` from one frame to the
/// next, so the clock can draw it again on its own, and puts in what the row says it is now.
pub struct Slot<V> {
    key: ElementId,
    view: Option<V>,
    drawn: Option<AnyElement>,
}

impl<V: Render> Slot<V> {
    pub fn new(key: impl Into<ElementId>, view: V) -> Self {
        Self {
            key: key.into(),
            view: Some(view),
            drawn: None,
        }
    }
}

impl<V: Render> IntoElement for Slot<V> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<V: Render> Element for Slot<V> {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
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
        let mut fresh = self.view.take();
        #[expect(clippy::expect_used, reason = "a slot is laid out once a frame")]
        let view: Entity<V> = window.use_keyed_state(self.key.clone(), cx, |_, _| {
            fresh.take().expect("a slot is laid out once a frame")
        });
        if let Some(fresh) = fresh {
            view.update(cx, |view, _| *view = fresh);
        }
        let mut drawn = view.into_any_element();
        let layout = drawn.request_layout(window, cx);
        self.drawn = Some(drawn);
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(drawn) = self.drawn.as_mut() {
            drawn.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(drawn) = self.drawn.as_mut() {
            drawn.paint(window, cx);
        }
    }
}
