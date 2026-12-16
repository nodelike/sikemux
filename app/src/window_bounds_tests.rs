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
    let resolved = resolve_initial_bounds(Some(&maximized), &displays, None, size(px(0.), px(0.)));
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
    let resolved = resolve_initial_bounds(Some(&fullscreen), &displays, None, size(px(0.), px(0.)));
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
