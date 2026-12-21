use super::*;

fn area(width: f64, height: f64) -> BrowserBounds {
    BrowserBounds {
        x: 100.0,
        y: 50.0,
        width,
        height,
        clip_left: 0.0,
        clip_right: 0.0,
        holes: Vec::new(),
        dim: 0.0,
        opacity: 1.0,
        bottom_radius: 0.0,
        scale: 1.0,
    }
}

const SEEN: (f64, f64) = (900.0, 700.0);

#[test]
fn a_wide_viewport_lays_out_at_its_size_and_is_drawn_at_half_in_a_narrow_pane() {
    let desktop = Viewport::preset("desktop").unwrap();
    let Layout::Shown { frame, page } = layout(Some(&area(640.0, 900.0)), Some(desktop), SEEN)
    else {
        panic!("the shown tab was parked");
    };
    assert_eq!(page, Some((1440.0, 900.0)));
    assert_eq!((frame.width, frame.height), (640.0, 400.0));
    assert_eq!((frame.x, frame.y), (100.0, 50.0));
}

#[test]
fn a_small_viewport_keeps_its_size_and_sits_centred_along_the_top() {
    let mobile = Viewport::preset("mobile").unwrap();
    let frame = fit(&area(1200.0, 900.0), mobile);
    assert_eq!((frame.width, frame.height), (390.0, 844.0));
    assert_eq!(frame.x, 100.0 + (1200.0 - 390.0) / 2.0);
    assert_eq!(frame.y, 50.0);
}

#[test]
fn a_tall_viewport_is_fitted_by_its_height() {
    let tablet = Viewport::preset("tablet").unwrap();
    let frame = fit(&area(1200.0, 590.0), tablet);
    assert_eq!((frame.width, frame.height), (410.0, 590.0));
}

#[test]
fn clips_and_holes_move_into_the_page_s_own_pixels() {
    let mut pane = area(1000.0, 1000.0);
    pane.clip_left = 400.0;
    pane.holes.push(BrowserHole {
        x: 500.0,
        y: 20.0,
        width: 40.0,
        height: 40.0,
        radius: 6.0,
    });
    let frame = fit(&pane, Viewport::sized(400, 400).unwrap());
    assert_eq!(frame.x, 400.0);
    assert_eq!(frame.clip_left, 100.0);
    assert_eq!(frame.clip_right, 0.0);
    assert_eq!((frame.holes[0].x, frame.holes[0].y), (200.0, 20.0));

    let halved = fit(&pane, Viewport::sized(2000, 2000).unwrap());
    assert_eq!(halved.width, 1000.0);
    assert_eq!(halved.clip_left, 800.0);
    assert_eq!(
        (
            halved.holes[0].x,
            halved.holes[0].width,
            halved.holes[0].radius
        ),
        (1000.0, 80.0, 12.0)
    );
}

#[test]
fn a_tab_that_follows_the_pane_takes_the_pane_as_it_is() {
    let pane = area(640.0, 480.0);
    let shown = layout(Some(&pane), None, SEEN);
    assert_eq!(
        shown,
        Layout::Shown {
            frame: pane,
            page: None
        }
    );
    assert_eq!(shown.page_size(), (640.0, 480.0));
}

#[test]
fn a_parked_tab_lays_out_at_its_viewport_or_the_pane_s_last_real_size() {
    let mobile = Viewport::preset("mobile").unwrap();
    assert_eq!(
        layout(None, Some(mobile), SEEN),
        Layout::Parked {
            page: (390.0, 844.0)
        }
    );
    assert_eq!(layout(None, None, SEEN), Layout::Parked { page: SEEN });
}

#[test]
fn a_pane_shrunk_to_a_sliver_counts_as_collapsed() {
    assert!(collapsed(&area(1.0, 1.0)));
    assert!(collapsed(&area(900.0, 12.0)));
    assert!(!collapsed(&area(320.0, 240.0)));
}

#[test]
fn the_page_s_reported_size_is_read_and_matched_to_the_pixel() {
    assert_eq!(parse_inner_size(r#""1280x800""#), Some((1280.0, 800.0)));
    assert_eq!(parse_inner_size("1280x800"), None);
    assert_eq!(parse_inner_size(r#""nonsense""#), None);
    assert!(matches((640.0, 480.0), (640.4, 479.6)));
    assert!(!matches((1280.0, 1280.0), (1280.0, 800.0)));
}

#[test]
fn sizes_outside_the_range_are_refused() {
    assert!(Viewport::sized(100, 800).is_err());
    assert!(Viewport::sized(1280, 5000).is_err());
    assert!(Viewport::preset("watch").is_none());
}

#[test]
fn linux_parked_page_preview_keeps_css_logical_pixels_on_hidpi() {
    let desktop = linux_parked_placement((1120.0, 760.0), 2.0);
    assert_eq!(desktop.logical_view_size, (1120.0, 760.0));
    assert_eq!(desktop.clip_size, (2240.0, 1520.0));
    assert_eq!(desktop.zoom, 1.0);

    let mobile = linux_parked_placement((390.0, 760.0), 2.0);
    assert_eq!(mobile.logical_view_size, (390.0, 760.0));
    assert_eq!(mobile.clip_size, (780.0, 1520.0));
    assert_eq!(mobile.zoom, 1.0);

    let standard = linux_parked_placement((1120.0, 760.0), 1.0);
    assert_eq!(standard.logical_view_size, (1120.0, 760.0));
    assert_eq!(standard.clip_size, (1120.0, 760.0));
}

#[test]
fn linux_shown_placement_scales_x11_device_pixels_and_keeps_fixed_viewport_css_width() {
    let hidpi = linux_shown_placement((100.0, 50.0, 640.0, 480.0), (10.0, 20.0), 2.0, 2.0, None);
    assert_eq!(hidpi.page, (200.0, 100.0, 1280.0, 960.0));
    assert_eq!(hidpi.shown, (220.0, 100.0, 1220.0, 960.0));
    assert_eq!(hidpi.zoom, 1.0);

    let fixed_2x = linux_shown_placement(
        (100.0, 50.0, 277.5, 600.0),
        (0.0, 0.0),
        2.0,
        2.0,
        Some(390.0),
    );
    let gtk_logical_width = fixed_2x.page.2 / 2.0;
    let effective_css_width = gtk_logical_width / fixed_2x.zoom;
    assert!((effective_css_width - 390.0).abs() < 1e-6);

    let fractional = linux_shown_placement(
        (100.0, 50.0, 390.0, 600.0),
        (0.0, 0.0),
        1.5,
        1.0,
        Some(390.0),
    );
    assert_eq!(fractional.page, (150.0, 75.0, 585.0, 900.0));
    let effective_css_width = (fractional.page.2 / 1.0) / fractional.zoom;
    assert!((effective_css_width - 390.0).abs() < 1e-6);
}

#[test]
fn linux_initial_child_size_clamps_invalid_and_extreme_dimensions() {
    assert_eq!(linux_initial_child_size((1280.4, 799.6)), (1280, 800));
    assert_eq!(linux_initial_child_size((0.0, -50.0)), (1, 1));
    assert_eq!(linux_initial_child_size((f64::NAN, f64::INFINITY)), (1, 1));
    assert_eq!(
        linux_initial_child_size((f64::NEG_INFINITY, 100_000.0)),
        (1, u32::from(u16::MAX))
    );
}

#[test]
fn linux_logical_bounds_fall_back_to_scale_one_on_invalid_gtk_scale() {
    assert_eq!(
        linux_logical_bounds((-30.0, 10.0), (1280.0, 800.0), 2.0),
        ((-15.0, 5.0), (640.0, 400.0))
    );
    for bad_scale in [0.0, -2.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            linux_logical_bounds((-30.0, 10.0), (1280.0, 800.0), bad_scale),
            ((-30.0, 10.0), (1280.0, 800.0))
        );
        let parked = linux_parked_placement((1120.0, 760.0), bad_scale);
        assert_eq!(parked.clip_size, (1120.0, 760.0));
        assert_eq!(parked.logical_view_size, (1120.0, 760.0));
    }
    assert_eq!(
        linux_logical_bounds((f64::NAN, f64::INFINITY), (-10.0, f64::NAN), 2.0),
        ((0.0, 0.0), (0.0, 0.0))
    );
}
