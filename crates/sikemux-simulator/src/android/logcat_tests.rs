use super::*;

#[test]
fn per_pid_buffer_survives_system_log_spam() {
    let mut lines = Lines::default();
    let mut batch = Vec::new();
    for i in 0..8 {
        batch.push((
            6484,
            format!("11-28 01:28:00.00{i}  6484  6484 I Academy: msg {i}"),
        ));
    }
    for i in 0..9000 {
        batch.push((
            1000,
            format!("11-28 01:28:01.000  1000  1001 D System: spam {i}"),
        ));
    }
    lines.push_batch(&mut batch);

    let none = LogFilter::default();
    let all = lines.all.read(0, 50, false, &none, None);
    assert_eq!(all.2, 9008 - ALL_CAPACITY as u64);

    let app = lines
        .by_pid
        .get(&6484)
        .expect("app ring kept")
        .read(0, 50, false, &none, None);
    assert_eq!(app.0.len(), 8);
    assert_eq!(app.1, 8);
    assert_eq!(app.2, 0);
    assert!(!app.3);
    assert!(!app.4);

    let next = lines
        .by_pid
        .get(&6484)
        .unwrap()
        .read(8, 50, false, &none, None);
    assert!(next.0.is_empty());
    assert_eq!(next.1, 8);
    assert_eq!(next.2, 0);
}

#[test]
fn multi_pid_read_merges_in_sequence_order() {
    let mut lines = Lines::default();
    let mut batch = vec![
        (100, "11-28 01:28:00.001  100  100 I App: a1".into()),
        (999, "11-28 01:28:00.002  999  999 D Sys: noise".into()),
        (200, "11-28 01:28:00.003  200  200 I App: b1".into()),
        (100, "11-28 01:28:00.004  100  100 I App: a2".into()),
    ];
    lines.push_batch(&mut batch);

    let none = LogFilter::default();
    let first = lines.read_many(&[100, 200], 0, 2, false, &none, None);
    assert_eq!(
        first.0,
        vec![
            Value::String("11-28 01:28:00.001  100  100 I App: a1".into()),
            Value::String("11-28 01:28:00.003  200  200 I App: b1".into()),
        ]
    );
    assert_eq!(first.1, 3);
    assert_eq!(first.2, 0);
    assert!(first.3);

    let rest = lines.read_many(&[100, 200], first.1, 10, false, &none, None);
    assert_eq!(
        rest.0,
        vec![Value::String(
            "11-28 01:28:00.004  100  100 I App: a2".into()
        )]
    );
    assert_eq!(rest.1, 4);
    assert!(!rest.3);
}

#[test]
fn level_and_tag_filter_before_limit_and_preserve_cursor_paging() {
    use crate::tools::LogLevel;
    let mut lines = Lines::default();
    let mut batch = vec![
        (-1, "--------- beginning of main".into()),
        (
            6484,
            "11-28 01:28:00.001  6484  6484 D ReactNativeJS: verbose noise".into(),
        ),
        (
            6484,
            "11-28 01:28:00.002  6484  6484 I ReactNativeJS: info noise".into(),
        ),
        (
            6484,
            "11-28 01:28:00.003  6484  6484 W ReactNativeJS: first warn".into(),
        ),
        (
            6484,
            "11-28 01:28:00.004  6484  6484 E OtherTag: wrong tag".into(),
        ),
        (
            6484,
            "11-28 01:28:00.005  6484  6484 E ReactNativeJS: first err".into(),
        ),
        (
            6484,
            "11-28 01:28:00.006  6484  6484 F ReactNativeJS: fatal err".into(),
        ),
        (
            6484,
            "11-28 01:28:00.007  6484  6484 D ReactNativeJS: trailing noise".into(),
        ),
    ];
    lines.push_batch(&mut batch);

    let filter = LogFilter {
        level: Some(LogLevel::Warn),
        tag: Some("reactnativejs".into()),
        ..LogFilter::default()
    };
    let pid_ring = lines.by_pid.get(&6484).expect("pid ring");
    let page1 = pid_ring.read(0, 2, false, &filter, None);
    assert_eq!(
        page1.0,
        vec![
            Value::String("11-28 01:28:00.003  6484  6484 W ReactNativeJS: first warn".into()),
            Value::String("11-28 01:28:00.005  6484  6484 E ReactNativeJS: first err".into()),
        ]
    );
    assert_eq!(page1.1, 5);
    assert!(page1.3);

    let page2 = pid_ring.read(page1.1, 2, false, &filter, None);
    assert_eq!(
        page2.0,
        vec![Value::String(
            "11-28 01:28:00.006  6484  6484 F ReactNativeJS: fatal err".into()
        )]
    );
    assert_eq!(page2.1, 7);
    assert!(!page2.3);

    let page3 = pid_ring.read(page2.1, 2, false, &filter, None);
    assert!(page3.0.is_empty());
    assert_eq!(page3.1, 7);
    assert!(!page3.3);
}

#[test]
fn per_tag_buffer_survives_noisy_tags_and_supports_search_and_exclude() {
    let mut lines = Lines::default();
    let mut batch = vec![
        (
            6484,
            "11-28 01:28:00.001  6484  6484 I ReactNativeJS: mounted home".into(),
        ),
        (
            6484,
            "11-28 01:28:00.002  6484  6484 I dev.expo.updates: manifest check started".into(),
        ),
    ];
    for i in 0..4000 {
        batch.push((
            6484,
            format!(
                "11-28 01:28:01.000  6484  6485 D dev.expo.updates: embeddedAssetFileMap entry {i}"
            ),
        ));
    }
    for i in 0..6000 {
        batch.push((
            1000,
            format!("11-28 01:28:02.000  1000  1001 D SurfaceFlinger: frame {i}"),
        ));
    }
    batch.push((
        6484,
        "11-28 01:28:03.000  6484  6484 I dev.expo.updates: update downloaded ok".into(),
    ));
    batch.push((
        6484,
        "11-28 01:28:03.001  6484  6484 W ReactNativeJS: slow render".into(),
    ));
    lines.push_batch(&mut batch);

    // ReactNativeJS survives both 6000 system lines and 4000 same-PID dev.expo.updates lines.
    let rn_filter = LogFilter {
        tag: Some("ReactNativeJS".into()),
        ..LogFilter::default()
    };
    let rn = lines
        .by_tag
        .get("reactnativejs")
        .expect("reactnativejs ring")
        .read(None, 0, 50, false, &rn_filter, None);
    assert_eq!(rn.0.len(), 2);
    assert_eq!(rn.2, 0);
    assert!(rn.0[0].as_str().unwrap().contains("mounted home"));
    assert!(rn.0[1].as_str().unwrap().contains("slow render"));

    // Same-PID read with tag also uses the isolated tag ring.
    let rn_pid = lines
        .by_tag
        .get("reactnativejs")
        .expect("reactnativejs ring")
        .read(Some(&[6484]), 0, 50, false, &rn_filter, None);
    assert_eq!(rn_pid.0.len(), 2);
    assert_eq!(rn_pid.2, 0);

    // Exclude filters out embeddedAssetFileMap spam inside dev.expo.updates.
    let updates_filter = LogFilter {
        tag: Some("dev.expo.updates".into()),
        exclude: Some("embeddedAssetFileMap".into()),
        ..LogFilter::default()
    };
    let updates = lines
        .by_tag
        .get("dev.expo.updates")
        .expect("updates ring")
        .read(None, 0, 50, false, &updates_filter, None);
    assert_eq!(updates.0.len(), 1);
    assert!(updates.0[0]
        .as_str()
        .unwrap()
        .contains("update downloaded ok"));

    // Search narrows case-insensitively without requiring tag or level.
    let search_filter = LogFilter {
        search: Some("DOWNLOADED".into()),
        ..LogFilter::default()
    };
    let found = lines.all.read(0, 50, false, &search_filter, None);
    assert_eq!(found.0.len(), 1);
    assert!(found.0[0]
        .as_str()
        .unwrap()
        .contains("update downloaded ok"));
}
