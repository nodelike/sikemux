use gpui_kit::{
    div, point, px, Context, IntoElement, MouseButton, MouseDownEvent, ParentElement, Render,
    ScrollDelta, ScrollEvent, ScrollSource, Styled, TestAppContext, TouchPhase, Window,
};

use super::{cancel_active, row, settle, Around, Between, Scrolled, Slide};

struct SwipeHarness {
    order: Vec<usize>,
    front: usize,
    slide: Slide<usize>,
}

impl SwipeHarness {
    fn new() -> Self {
        Self {
            order: vec![0, 1, 2],
            front: 1,
            slide: Slide::default(),
        }
    }

    fn swipe(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        let around = Around::in_order(&self.order, &self.front);
        match self.slide.scroll(event, &self.front, &around) {
            Scrolled::Ignored => return false,
            Scrolled::Glided => return true,
            Scrolled::Moved => {}
            Scrolled::Landed((shown, from, speed, _, target)) => {
                if let Some(target) = target {
                    self.front = target;
                }
                let moved = self.slide.travel(shown, from, Some(speed));
                settle(self, moved, |view: &mut Self| &mut view.slide, cx);
            }
        }
        cx.notify();
        true
    }
}

impl Render for SwipeHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let around = Around::in_order(&self.order, &self.front);
        let (shown, start, motion) = self.slide.shown(self.front, || around);
        let cards = shown
            .into_iter()
            .map(|(_, place)| (div().size_full().into_any_element(), place))
            .collect();
        let this = cx.entity().downgrade();
        div().size_full().flex().child(
            row(
                "test-track",
                &self.slide.handle(),
                cards,
                start,
                motion,
                Between::Gap(0.),
                move |event, cx| {
                    this.update(cx, |view, cx| view.swipe(event, cx))
                        .unwrap_or(false)
                },
            )
            .w(px(400.))
            .h_full(),
        )
    }
}

fn scroll(x: f32, dx: f32, touch_phase: TouchPhase) -> ScrollEvent {
    ScrollEvent {
        position: point(px(x), px(100.)),
        delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
        touch_phase,
        modifiers: gpui_kit::Modifiers::default(),
        source: ScrollSource::Pointer,
    }
}

#[gpui::test]
fn swipe_ends_cleanly_after_pointer_leaves_row_bounds(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, _| SwipeHarness::new());
    cx.run_until_parked();

    cx.simulate_event(scroll(200., 0., TouchPhase::Started));
    cx.simulate_event(scroll(200., -40., TouchPhase::Moved));
    view.read_with(cx, |view, _| {
        assert!(view.slide.swipe.held());
        assert!(view.slide.swipe.offset > 0.);
    });

    // Pointer drifts past the 400px row into the right rail before fingers lift.
    cx.simulate_event(scroll(520., 0., TouchPhase::Ended));
    view.read_with(cx, |view, _| {
        assert!(!view.slide.swipe.held());
        assert_eq!(view.slide.swipe.offset, 0.);
        assert!(view.slide.motion.is_some());
    });
}

#[gpui::test]
fn stranded_swipe_settles_on_cancel_click_or_new_gesture_elsewhere(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, _| SwipeHarness::new());
    cx.run_until_parked();

    // Missed Ended (e.g. macOS Cancelled or swallowed by WKWebView) settled by cancel_active,
    // including when called while the swipe's owning view is being updated (window deactivation).
    cx.simulate_event(scroll(200., 0., TouchPhase::Started));
    cx.simulate_event(scroll(200., -40., TouchPhase::Moved));
    view.read_with(cx, |view, _| assert!(view.slide.swipe.held()));
    cx.update(|window, cx| cancel_active(window, cx));
    view.read_with(cx, |view, _| {
        assert!(!view.slide.swipe.held());
        assert_eq!(view.slide.swipe.offset, 0.);
    });

    // Missed Ended settled by a click anywhere in the window.
    cx.simulate_event(scroll(200., 0., TouchPhase::Started));
    cx.simulate_event(scroll(200., -40., TouchPhase::Moved));
    view.read_with(cx, |view, _| assert!(view.slide.swipe.held()));
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(520.), px(100.)),
        modifiers: gpui_kit::Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    view.read_with(cx, |view, _| {
        assert!(!view.slide.swipe.held());
        assert_eq!(view.slide.swipe.offset, 0.);
    });

    // Missed Ended settled when a new scroll starts outside the row.
    cx.simulate_event(scroll(200., 0., TouchPhase::Started));
    cx.simulate_event(scroll(200., -40., TouchPhase::Moved));
    view.read_with(cx, |view, _| assert!(view.slide.swipe.held()));
    cx.simulate_event(scroll(520., 0., TouchPhase::Started));
    view.read_with(cx, |view, _| {
        assert!(!view.slide.swipe.held());
        assert_eq!(view.slide.swipe.offset, 0.);
    });
}

#[test]
fn cross_project_swipe_shows_incoming_visit_and_lands_without_stale_bounce() {
    use std::time::Duration;

    use crate::hosts::Place;
    use crate::swipe::Ends;
    use crate::visits::Visit;
    use crate::workbench::Strip;

    let proj_a = Visit {
        place: Place::This,
        strip: Strip::Project("sikemux".into()),
        tab: "tab-chief".into(),
    };
    let proj_b = Visit {
        place: Place::This,
        strip: Strip::Project("other-project".into()),
        tab: "tab-other".into(),
    };
    let proj_c = Visit {
        place: Place::This,
        strip: Strip::Project("third-project".into()),
        tab: "tab-third".into(),
    };
    let around = Around {
        previous: Some(proj_b.clone()),
        next: None,
        ends: Ends {
            previous: true,
            next: false,
        },
    };

    let mut slide = Slide::<Visit>::default();
    slide.handle.width.set(400.);
    slide.front = Some(proj_a.clone());

    // Drag right (go back) across projects: incoming project's visit must be shown at -1.
    assert!(matches!(
        slide.scroll(&scroll(200., 0., TouchPhase::Started), &proj_a, &around),
        Scrolled::Ignored
    ));
    assert!(matches!(
        slide.scroll(&scroll(200., 160., TouchPhase::Moved), &proj_a, &around),
        Scrolled::Moved
    ));
    let (shown, offset, motion) = slide.shown(proj_a.clone(), || Around {
        previous: Some(proj_b.clone()),
        next: None,
        ends: Ends {
            previous: true,
            next: false,
        },
    });
    assert!(motion.is_none());
    assert!(offset < 0.);
    assert_eq!(shown, vec![(proj_a.clone(), 0), (proj_b.clone(), -1)]);

    // Release past commit threshold: lands on proj_b with both cards for the landing spring.
    let Scrolled::Landed((landed_shown, from, speed, step, target)) =
        slide.scroll(&scroll(200., 0., TouchPhase::Ended), &proj_a, &around)
    else {
        panic!("expected Landed");
    };
    assert_eq!(step, -1);
    assert_eq!(target, Some(proj_b.clone()));
    assert_eq!(landed_shown, vec![(proj_a.clone(), 1), (proj_b.clone(), 0)]);
    assert!(from > 0.);
    let _ = slide.travel(landed_shown, from, Some(speed));

    // A stale layout update still reporting proj_a before ActivateTab settles must be ignored.
    let timeout = Duration::from_secs(3);
    assert_eq!(slide.moved_to(Some(proj_a.clone()), timeout), None);
    assert_eq!(slide.front, Some(proj_b.clone()));
    assert!(slide.motion.is_some());

    // When the core catches up with proj_b, moved_to reports no change so the spring finishes.
    assert_eq!(slide.moved_to(Some(proj_b.clone()), timeout), None);
    assert!(slide.motion.is_some());

    // A subsequent click to a third project is still observed immediately.
    assert_eq!(
        slide.moved_to(Some(proj_c.clone()), timeout),
        Some((proj_b.clone(), proj_c.clone()))
    );
}

#[test]
fn cancelled_cross_project_swipe_springs_back_without_changing_front() {
    use crate::hosts::Place;
    use crate::swipe::Ends;
    use crate::visits::Visit;
    use crate::workbench::Strip;

    let proj_a = Visit {
        place: Place::This,
        strip: Strip::Project("sikemux".into()),
        tab: "tab-chief".into(),
    };
    let proj_b = Visit {
        place: Place::This,
        strip: Strip::Project("other-project".into()),
        tab: "tab-other".into(),
    };
    let around = Around {
        previous: Some(proj_b.clone()),
        next: None,
        ends: Ends {
            previous: true,
            next: false,
        },
    };

    let mut slide = Slide::<Visit>::default();
    slide.handle.width.set(400.);
    slide.front = Some(proj_a.clone());

    slide.scroll(&scroll(200., 0., TouchPhase::Started), &proj_a, &around);
    slide.scroll(&scroll(200., 40., TouchPhase::Moved), &proj_a, &around);
    let Scrolled::Landed((landed_shown, from, _speed, step, target)) =
        slide.scroll(&scroll(200., 0., TouchPhase::Cancelled), &proj_a, &around)
    else {
        panic!("expected Landed on cancel");
    };
    assert_eq!(step, 0);
    assert_eq!(target, None);
    assert!(from < 0.);
    assert_eq!(landed_shown, vec![(proj_a.clone(), 0), (proj_b, -1)]);
    assert_eq!(slide.front, Some(proj_a));
}
