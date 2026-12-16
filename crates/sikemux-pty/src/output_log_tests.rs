use super::*;

#[test]
fn a_restored_log_keeps_its_cursors() {
    let mut log = OutputLog::default();
    log.push(b"first ");
    log.push(b"second");
    let (bytes, end) = log.contents();
    let restored = OutputLog::restored(&bytes, end);
    assert_eq!(restored.read(6, 100).unwrap().bytes, b"second");
    assert_eq!(restored.read(0, 100).unwrap().end, 12);
}

#[test]
fn output_pages_preserve_split_utf8() {
    let mut log = OutputLog::default();
    log.push("abcé".as_bytes());
    let first = log.read(0, 4).unwrap();
    assert_eq!(first.bytes, b"abc");
    assert_eq!(first.cursor, 3);
    assert_eq!(log.read(first.cursor, 4).unwrap().bytes, "é".as_bytes());
    log.push(&[0xe2, 0x82]);
    assert!(log.read(5, 8).unwrap().bytes.is_empty());
    log.push(&[0xac]);
    assert_eq!(log.read(5, 8).unwrap().bytes, "€".as_bytes());
}

#[test]
fn output_cursors_page_without_repeating_and_report_eviction() {
    let mut log = OutputLog::default();
    log.push(b"abc");
    let page = log.read(0, 2).unwrap();
    assert_eq!(page.bytes, b"ab");
    assert!(page.has_more);
    assert_eq!(log.read(page.cursor, 2).unwrap().bytes, b"c");
    log.push(&vec![b'x'; MAX_OUTPUT + 5]);
    let page = log.read(0, 8192).unwrap();
    assert!(page.truncated);
    assert_eq!(page.cursor, 8 + 8192);
    assert!(log.read(u64::MAX, 1).is_err());
    assert!(log.read(0, 0).is_err());
}

fn query(log: &OutputLog, query: OutputQuery) -> (String, OutputPage) {
    let page = log
        .query(&OutputQuery {
            limit: 8192,
            ..query
        })
        .unwrap();
    (String::from_utf8(page.bytes.clone()).unwrap(), page)
}

#[test]
fn every_page_and_the_ahead_error_report_the_end() {
    let mut log = OutputLog::default();
    log.push(b"hello\n");
    assert_eq!(log.read(0, 2).unwrap().end, 6);
    assert_eq!(
        log.read(99, 2).unwrap_err(),
        "output cursor 99 is ahead of this execution (end 6)"
    );
}

#[test]
fn tail_reads_the_last_lines_within_the_limit() {
    let mut log = OutputLog::default();
    log.push(b"one\ntwo\nthree\nfour\n");
    let (text, page) = query(
        &log,
        OutputQuery {
            tail: Some(2),
            ..Default::default()
        },
    );
    assert_eq!(text, "three\nfour\n");
    assert_eq!(
        (page.cursor, page.has_more, page.truncated),
        (19, false, false)
    );
    let cut = log
        .query(&OutputQuery {
            tail: Some(3),
            limit: 6,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(cut.bytes, b"\nfour\n");
    assert!(cut.truncated);
    log.push("\u{e9}\u{e9}".as_bytes());
    let split = log
        .query(&OutputQuery {
            tail: Some(1),
            limit: 3,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(split.bytes, "\u{e9}".as_bytes());
    assert!(log
        .query(&OutputQuery {
            tail: Some(0),
            limit: 10,
            ..Default::default()
        })
        .is_err());
}

#[test]
fn search_returns_matching_lines_with_context() {
    let mut log = OutputLog::default();
    log.push(b"a\nb\n\x1b[31mERROR\x1b[0m one\nc\nd\ne\nf\nerror two\ng\n");
    let (text, page) = query(
        &log,
        OutputQuery {
            search: Some("error".into()),
            context: 1,
            ..Default::default()
        },
    );
    assert_eq!(text, "b\nERROR one\nc\n--\nf\nerror two\ng\n");
    assert_eq!((page.matches, page.has_more), (Some(2), false));
    let (latest, _) = query(
        &log,
        OutputQuery {
            search: Some("error".into()),
            tail: Some(1),
            ..Default::default()
        },
    );
    assert_eq!(latest, "error two\n");
    let first = log
        .query(&OutputQuery {
            search: Some("error".into()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(first.bytes, b"ERROR one\n");
    assert!(first.has_more);
    let (rest, _) = query(
        &log,
        OutputQuery {
            search: Some("error".into()),
            cursor: first.cursor,
            ..Default::default()
        },
    );
    assert_eq!(rest, "error two\n");
}

#[test]
fn plain_pages_replay_redraws_and_collapse_repeats() {
    let mut log = OutputLog::default();
    log.push(b"\x1b[1mstep 1/2\x1b[0m\rstep 2/2\n");
    log.push(&b"same\n".repeat(50));
    log.push(b"done\n");
    let (text, page) = query(
        &log,
        OutputQuery {
            plain: true,
            ..Default::default()
        },
    );
    assert_eq!(text, "step 2/2\nsame\n[repeated 49 more times]\ndone\n");
    assert_eq!((page.cursor, page.has_more), (log.end, false));
    let (tail, _) = query(
        &log,
        OutputQuery {
            plain: true,
            tail: Some(2),
            ..Default::default()
        },
    );
    assert_eq!(tail, "[repeated 49 more times]\ndone\n");
    let first = log
        .query(&OutputQuery {
            plain: true,
            limit: 14,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(first.bytes, b"step 2/2\nsame\n");
    assert!(first.has_more);
    let (rest, _) = query(
        &log,
        OutputQuery {
            plain: true,
            cursor: first.cursor,
            ..Default::default()
        },
    );
    assert_eq!(rest, "same\n[repeated 48 more times]\ndone\n");
}

#[test]
fn plain_reads_do_not_loop_on_trailing_escape_codes() {
    let mut log = OutputLog::default();
    log.push(b"ready\n\x1b[0m");
    let page = log
        .query(&OutputQuery {
            plain: true,
            limit: 100,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.bytes, b"ready\n");
    assert_eq!((page.cursor, page.has_more), (log.end, false));
}
