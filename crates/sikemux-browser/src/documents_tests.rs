use super::*;

fn load(log: &mut DocumentLog, navigation: usize, url: &str, status: Option<u16>) {
    log.note(DocumentEvent::Started {
        navigation,
        url: url.into(),
    });
    log.note(DocumentEvent::Responded {
        url: url.into(),
        status,
        mime_type: "text/html".into(),
    });
    log.note(DocumentEvent::Finished { navigation });
}

#[test]
fn a_load_keeps_the_address_it_ended_at_and_its_status() {
    let mut log = DocumentLog::default();
    log.note(DocumentEvent::Started {
        navigation: 1,
        url: "http://a/old".into(),
    });
    log.note(DocumentEvent::Responded {
        url: "http://a/new".into(),
        status: Some(404),
        mime_type: "text/html".into(),
    });
    log.note(DocumentEvent::Finished { navigation: 1 });
    let loads = log.loads(false);
    assert_eq!(loads.len(), 1);
    assert_eq!(loads[0].url, "http://a/new");
    assert_eq!(loads[0].status, Some(404));
    assert_eq!(loads[0].mime_type.as_deref(), Some("text/html"));
    assert!(loads[0].duration_ms.is_some());
    assert_eq!(loads[0].error, None);
}

#[test]
fn a_load_cut_short_after_the_next_began_does_not_touch_the_next() {
    let mut log = DocumentLog::default();
    log.note(DocumentEvent::Started {
        navigation: 1,
        url: "http://a/slow".into(),
    });
    log.note(DocumentEvent::Started {
        navigation: 2,
        url: "http://a/fast".into(),
    });
    assert!(!log.note(DocumentEvent::Failed {
        navigation: 1,
        url: None,
        error: "cancelled".into(),
        provisional: true,
    }));
    log.note(DocumentEvent::Responded {
        url: "http://a/fast".into(),
        status: Some(200),
        mime_type: "text/html".into(),
    });
    log.note(DocumentEvent::Finished { navigation: 2 });
    let loads = log.loads(false);
    assert_eq!(loads[0].error.as_deref(), Some("cancelled"));
    assert!(!loads[0].is_navigation_failure());
    assert_eq!(loads[1].error, None);
    assert_eq!(loads[1].status, Some(200));
}

#[test]
fn since_current_starts_at_the_page_on_screen() {
    let mut log = DocumentLog::default();
    load(&mut log, 1, "http://a/1", Some(200));
    load(&mut log, 2, "http://a/2", Some(500));
    log.note(DocumentEvent::Started {
        navigation: 3,
        url: "http://a/3".into(),
    });
    log.note(DocumentEvent::Failed {
        navigation: 3,
        url: Some("http://a/3".into()),
        error: "offline".into(),
        provisional: true,
    });
    let urls: Vec<String> = log.loads(true).into_iter().map(|load| load.url).collect();
    assert_eq!(urls, ["http://a/2", "http://a/3"]);
    assert_eq!(log.loads(false).len(), 3);
}

#[test]
fn provisional_failure_fills_blank_url_and_surfaces_without_started() {
    let mut log = DocumentLog::default();
    log.note(DocumentEvent::Started {
        navigation: 7,
        url: String::new(),
    });
    assert!(log.note(DocumentEvent::Failed {
        navigation: 7,
        url: Some("http://t1.localhost:9999/".into()),
        error: "Could not connect to the server. (NSURLErrorDomain -1004)".into(),
        provisional: true,
    }));
    let latest = log.loads(true).pop().expect("latest load");
    assert_eq!(latest.url, "http://t1.localhost:9999/");
    assert!(latest.is_navigation_failure());
    assert!(log.latest_is_closed());

    let mut orphan = DocumentLog::default();
    assert!(orphan.note(DocumentEvent::Failed {
        navigation: 42,
        url: Some("http://t2.localhost:9999/".into()),
        error: "A server with the specified hostname could not be found. (NSURLErrorDomain -1003)"
            .into(),
        provisional: true,
    }));
    let latest = orphan.loads(true).pop().expect("orphan failure kept");
    assert_eq!(latest.url, "http://t2.localhost:9999/");
    assert!(latest.is_navigation_failure());
}

#[test]
fn download_policy_interrupt_after_response_is_not_a_navigation_failure() {
    let mut log = DocumentLog::default();
    log.note(DocumentEvent::Started {
        navigation: 11,
        url: "https://a.test/report.pdf".into(),
    });
    log.note(DocumentEvent::Responded {
        url: "https://a.test/report.pdf".into(),
        status: Some(200),
        mime_type: "application/pdf".into(),
    });
    log.note(DocumentEvent::Failed {
        navigation: 11,
        url: Some("https://a.test/report.pdf".into()),
        error: "Frame load interrupted (WebKitErrorDomain 102)".into(),
        provisional: true,
    });
    let latest = log.loads(true).pop().expect("download load");
    assert!(!latest.is_navigation_failure());
}

#[test]
fn a_load_first_heard_of_by_its_answer_is_still_kept() {
    let mut log = DocumentLog::default();
    log.note(DocumentEvent::Responded {
        url: "http://a/".into(),
        status: Some(200),
        mime_type: "text/html".into(),
    });
    log.note(DocumentEvent::Finished { navigation: 9 });
    let loads = log.loads(true);
    assert_eq!(loads.len(), 1);
    assert_eq!(loads[0].status, Some(200));
    assert_eq!(loads[0].duration_ms, None);
    assert!(!loads[0].open);
}

#[test]
fn document_ready_tracks_dom_ready_separately_from_full_load_close() {
    let mut log = DocumentLog::default();
    assert!(!log.latest_is_ready());

    log.note(DocumentEvent::Started {
        navigation: 1,
        url: "http://127.0.0.1:4100/pages/abc".into(),
    });
    assert!(!log.latest_is_ready());
    assert!(!log.latest_is_closed());

    // DOMContentLoaded marks the document ready while slow subresources keep the load open.
    assert!(!log.note(DocumentEvent::Ready));
    assert!(log.latest_is_ready());
    assert!(!log.latest_is_closed());

    // A subsequent navigation resets readiness until the new document parses or settles.
    log.note(DocumentEvent::Started {
        navigation: 2,
        url: "http://127.0.0.1:4100/pages/def".into(),
    });
    assert!(!log.latest_is_ready());

    // Closing the latest load without an explicit Ready event still marks it ready.
    log.note(DocumentEvent::Finished { navigation: 2 });
    assert!(log.latest_is_closed());
    assert!(log.latest_is_ready());
}
