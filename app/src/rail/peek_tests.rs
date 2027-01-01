use std::time::Duration;

use gpui::{point, px, size, Entity, Modifiers, TestAppContext, VisualTestContext};
use gpui_kit::AppContext as _;

use super::{Rail, PEEK_CLOSE, PEEK_REACH};
use crate::core::Update;
use crate::hosts::Place;
use crate::tabs::tests::{link, settle, view_with_project};
use crate::workbench::Workbench;

const WINDOW: f32 = 1200.;

/// Moves the pointer to `inset` points in from the edge `rail` comes out of.
fn point_at(rail: Rail, inset: f32, window: &mut VisualTestContext) {
    let x = match rail {
        Rail::Side => inset,
        Rail::Agents => WINDOW - inset,
    };
    window.simulate_mouse_move(point(px(x), px(400.)), None, Modifiers::default());
    settle(window);
}

fn wait(time: Duration, window: &mut VisualTestContext) {
    window.executor().advance_clock(time);
    settle(window);
}

#[gpui::test]
fn a_rail_sliding_away_comes_back_only_from_the_edge(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::install(cx);
        crate::motion::keep_time_by(cx.background_executor().clone());
    });
    let (link, updates, _asked) = link();
    let mut made = None;
    let (_, window) = cx.add_window_view(|window, cx| {
        let bench = cx.new(|cx| Workbench::new(link, window, cx));
        made = Some(bench.clone());
        gpui_kit::base::Root::new(bench, window, cx)
    });
    let bench: Entity<Workbench> = made.expect("workbench made");
    window.simulate_resize(size(px(WINDOW), px(800.)));
    updates
        .send(Update::View(Place::This, Box::new(view_with_project())))
        .expect("window listens");
    settle(window);
    bench.update(window, |bench, cx| {
        bench.toggle_rail(Rail::Side, cx);
        bench.toggle_rail(Rail::Agents, cx);
    });
    settle(window);
    wait(Duration::from_secs(1), window);

    for rail in [Rail::Side, Rail::Agents] {
        let width = bench.read_with(window, |bench, _| bench.kept_width(rail));
        let peeking = |window: &mut VisualTestContext| {
            bench.read_with(window, |bench, _| bench.rails.peeking)
        };

        point_at(rail, PEEK_REACH + 10., window);
        assert_eq!(peeking(window), None, "beside the edge is not at it");

        point_at(rail, 5., window);
        assert_eq!(peeking(window), Some(rail), "the edge brings it out");
        wait(Duration::from_secs(1), window);
        point_at(rail, width - 20., window);
        wait(Duration::from_secs(1), window);
        assert_eq!(peeking(window), Some(rail), "it stays while pointed at");

        point_at(rail, width + 100., window);
        wait(PEEK_CLOSE, window);
        assert_eq!(peeking(window), None, "it goes once left");

        // Still on its way out here, under the pointer.
        wait(Duration::from_millis(30), window);
        point_at(rail, width - 20., window);
        assert_eq!(
            peeking(window),
            None,
            "moving back a little leaves it going"
        );
        point_at(rail, PEEK_REACH + 10., window);
        assert_eq!(peeking(window), None, "nor does nearing the edge");

        point_at(rail, 5., window);
        assert_eq!(peeking(window), Some(rail), "the edge turns it round");

        point_at(rail, width + 100., window);
        wait(PEEK_CLOSE, window);
        wait(Duration::from_secs(1), window);
        point_at(rail, width - 20., window);
        assert_eq!(peeking(window), None, "it stays hidden once gone");
    }
}
