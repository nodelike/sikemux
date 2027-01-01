use std::time::Instant;

use super::*;
use crate::{BrowserDownload, BrowserHole, BrowserShortcut, ParentView};

fn page(url: &str) -> TabPage {
    TabPage {
        url: url.into(),
        ..TabPage::default()
    }
}

#[test]
fn the_tab_the_agent_works_in_is_marked_until_its_latest_mark_is_released() {
    let mut strip = TabStrip::default();
    strip.insert("a".into(), page("https://a.test"));

    assert_eq!(strip.mark_acting(None, 1).as_deref(), Some("a"));
    assert_eq!(strip.mark_acting(None, 2).as_deref(), Some("a"));
    assert!(!strip.release_acting("a", 1));
    assert!(strip.snapshot().tabs[0].acting);

    assert!(strip.release_acting("a", 2));
    assert!(!strip.snapshot().tabs[0].acting);
}

#[test]
fn a_tab_sleeps_only_once_it_is_idle_and_its_latest_load_has_settled() {
    let mut strip = TabStrip::default();
    strip.insert("a".into(), page("https://a.test"));
    assert!(!strip.awake("a"));

    strip.pages.get_mut("a").unwrap().loading = true;
    assert!(strip.awake("a"));

    strip.pages.get_mut("a").unwrap().loading = false;
    strip.settle("a", 1);
    strip.settle("a", 2);
    assert!(!strip.release_settled("a", 1));
    assert!(strip.awake("a"));
    assert!(strip.release_settled("a", 2));
    assert!(!strip.awake("a"));

    strip.mark_acting(None, 3);
    assert!(strip.awake("a"));
    assert!(strip.release_acting("a", 3));
    assert!(strip.awake("a"));
    assert!(strip.release_rendering("a", 3));
    assert!(!strip.awake("a"));
    strip.settle("a", 4);
    strip.remove("a");
    assert!(strip.settling.is_empty());
    assert!(strip.rendering.is_empty());
}

#[test]
fn closing_the_shown_tab_moves_right_then_left() {
    let mut strip = TabStrip::default();
    for id in ["a", "b", "c"] {
        strip.insert(id.into(), page(id));
    }
    assert!(strip.activate("b"));
    assert!(strip.remove("b"));
    assert_eq!(strip.active.as_deref(), Some("c"));
    assert!(strip.remove("c"));
    assert_eq!(strip.active.as_deref(), Some("a"));
    assert!(strip.remove("a"));
    assert_eq!(strip.active, None);
    assert!(!strip.remove("a"));
}

#[test]
fn script_bearing_and_app_schemes_never_load_in_a_tab() {
    assert!(validate_url("javascript:alert(1)").is_err());
    assert!(validate_url("DATA:text/html,hi").is_err());
    assert!(validate_url("file:///etc/passwd").is_err());
    assert!(validate_url("asset://localhost/x").is_err());
    assert!(validate_url("mailto:a@b.test").is_err());
    assert!(validate_url("https://example.com").is_ok());
    assert!(validate_url("HTTP://localhost:3000").is_ok());
    assert!(validate_url(BLANK_URL).is_ok());
    assert!(validate_url(&"x".repeat(MAX_URL_LEN + 1)).is_err());
}

#[test]
fn a_page_cannot_move_itself_or_a_frame_onto_an_app_origin() {
    let loads = |url: &str| tab_may_load(&Url::parse(url).unwrap());
    for allowed in [
        "https://example.com/",
        "http://localhost:1420/",
        "about:blank",
        "about:srcdoc",
        "data:text/html,hi",
        "blob:https://example.com/0b7e",
    ] {
        assert!(loads(allowed), "{allowed} should load");
    }
    for refused in [
        "ipc://localhost/",
        "asset://localhost/x",
        "file:///etc/passwd",
        "about:config",
        "javascript:alert(1)",
        "http://169.254.169.254/latest/meta-data/",
        "http://metadata.google.internal/computeMetadata/v1/",
    ] {
        assert!(!loads(refused), "{refused} should be refused");
    }
}

#[test]
fn tab_redirect_policy_blocks_cross_origin_downgrade_ssrf_and_exfil_redirects() {
    let policy = TabRedirectPolicy::from_internal_param(&serde_json::json!({
        "httpsOnly": true,
        "blockAllExternal": false,
        "allowedHosts": ["billing.vendor.example"],
        "blockPrivateIps": true,
        "maxQueryOrFragmentLen": 256,
    }))
    .expect("valid redirect policy");

    for allowed in [
        "https://billing.vendor.example/invoices/123",
        "https://www.billing.vendor.example/login",
        "about:blank",
        "about:srcdoc",
    ] {
        assert!(
            policy.allows(&Url::parse(allowed).unwrap()),
            "expected same-origin HTTPS redirect `{allowed}` to be allowed"
        );
    }

    for blocked in [
        "https://evil.example/steal",
        "https://evil.billing.vendor.example/steal",
        "http://billing.vendor.example/downgrade",
        "https://billing.vendor.example:8443/alt-port",
        "https://user:pass@billing.vendor.example/creds",
        "http://169.254.169.254/latest/meta-data/",
        "http://[::ffff:169.254.169.254]/latest/meta-data/",
        "https://localhost/admin",
        "https://api.localhost/",
        "http://[::1]/",
        "https://[::1]/",
        "https://10.0.0.1/internal",
        "https://billing.vendor.example/oauth?redirect_uri=https://evil.example/steal",
        &format!("https://billing.vendor.example/cb?data={}", "x".repeat(300)),
        "data:text/html,<script>alert(1)</script>",
    ] {
        assert!(
            !policy.allows(&Url::parse(blocked).unwrap()),
            "expected redirect target `{blocked}` to be blocked"
        );
    }

    // IPv4-mapped IPv6 cloud metadata endpoints are blocked even on non-policy tabs.
    for metadata_url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://[::ffff:169.254.169.254]/latest/meta-data/",
        "http://[::ffff:169.254.170.2]/v2/credentials",
        "http://[::ffff:100.100.100.200]/latest/meta-data/",
        "http://[fd00:ec2::254]/latest/meta-data/",
    ] {
        assert!(
            !tab_may_load(&Url::parse(metadata_url).unwrap()),
            "expected cloud metadata `{metadata_url}` to be blocked on all tabs"
        );
    }

    // Untainted Offline/AllowlistOnly dev policy (`httpsOnly: false`) still allows bracketed [::1].
    let offline_dev = TabRedirectPolicy::from_internal_param(&serde_json::json!({
        "httpsOnly": false,
        "blockAllExternal": true,
        "allowedHosts": [],
        "blockPrivateIps": true,
    }))
    .expect("offline dev policy");
    assert!(offline_dev.allows(&Url::parse("http://[::1]:3000/dev").unwrap()));
    assert!(offline_dev.allows(&Url::parse("http://localhost:3000/dev").unwrap()));
    assert!(!offline_dev.allows(&Url::parse("https://evil.example/").unwrap()));

    // Combining policies never weakens an existing tainted tab policy.
    let looser = TabRedirectPolicy::from_internal_param(&serde_json::json!({
        "httpsOnly": false,
        "blockAllExternal": false,
        "allowedHosts": ["billing.vendor.example", "evil.example"],
        "blockPrivateIps": false,
    }))
    .expect("looser policy");
    let combined = policy.combine_strictest(&looser);
    assert!(combined.https_only);
    assert!(combined.block_private_ips);
    assert_eq!(combined.max_query_or_fragment_len, Some(256));
    assert!(combined.allows(&Url::parse("https://billing.vendor.example/ok").unwrap()));
    assert!(!combined.allows(&Url::parse("https://evil.example/nope").unwrap()));
    assert!(!combined.allows(&Url::parse("https://localhost/admin").unwrap()));
}

#[test]
fn browser_agent_ids_and_bounds_are_bounded() {
    assert!(validate_agent_id("agent-1:ok_x").is_ok());
    assert!(validate_agent_id("").is_err());
    assert!(validate_agent_id("../x").is_err());
    assert_eq!(label_safe("agent:1/x"), "agent-1-x");
    let good = BrowserBounds {
        x: 10.0,
        y: 20.0,
        width: 300.0,
        height: 200.0,
        clip_left: 40.0,
        clip_right: 0.0,
        holes: vec![BrowserHole {
            x: 0.0,
            y: 150.0,
            width: 120.0,
            height: 34.0,
            radius: 13.0,
        }],
        dim: 0.0,
        opacity: 1.0,
        bottom_radius: 0.0,
        scale: 1.0,
    };
    assert!(validate_bounds(&good).is_ok());
    assert!(validate_bounds(&BrowserBounds {
        opacity: 0.4,
        ..good.clone()
    })
    .is_ok());
    assert!(validate_bounds(&BrowserBounds {
        opacity: -0.1,
        ..good.clone()
    })
    .is_err());
    assert!(validate_bounds(&BrowserBounds {
        dim: 0.2,
        ..good.clone()
    })
    .is_ok());
    assert!(validate_bounds(&BrowserBounds {
        dim: 1.5,
        ..good.clone()
    })
    .is_err());
    assert!(validate_bounds(&BrowserBounds {
        holes: vec![BrowserHole {
            width: 0.0,
            ..good.holes[0]
        }],
        ..good.clone()
    })
    .is_err());
    assert!(validate_bounds(&BrowserBounds {
        clip_left: -1.0,
        ..good.clone()
    })
    .is_err());
    assert!(validate_bounds(&BrowserBounds {
        clip_right: 261.0,
        ..good.clone()
    })
    .is_err());
    assert!(validate_bounds(&BrowserBounds {
        width: 0.0,
        ..good.clone()
    })
    .is_err());
    assert!(validate_bounds(&BrowserBounds {
        x: f64::NAN,
        ..good
    })
    .is_err());
}

struct StubHost;

impl Host for StubHost {
    fn window(&self) -> Result<ParentView, String> {
        Err("no window in test".into())
    }
    fn state_dir(&self) -> Option<PathBuf> {
        None
    }
    fn cache_dir(&self) -> Option<PathBuf> {
        None
    }
    fn videos_dir(&self) -> Option<PathBuf> {
        None
    }
    fn tabs_changed(&self) {}
    fn downloaded(&self, _: &BrowserDownload) {}
    fn acting(&self, _: &str) {}
    fn shortcut(&self, _: BrowserShortcut) {}
}

#[test]
fn collapsed_slide_in_bounds_do_not_clear_desk_coming() {
    let manager = BrowserManager::new(Arc::new(StubHost));
    let agent = "agent-slide";
    manager.announce_acting(agent);
    assert!(manager.agents.locked().get(agent).unwrap().desk_coming);

    let collapsed = BrowserBounds {
        x: 0.0,
        y: 0.0,
        width: 12.0,
        height: 600.0,
        clip_left: 0.0,
        clip_right: 0.0,
        holes: Vec::new(),
        dim: 0.0,
        opacity: 1.0,
        bottom_radius: 0.0,
        scale: 1.0,
    };
    manager.set_bounds(agent, Some(collapsed)).unwrap();
    assert!(manager.agents.locked().get(agent).unwrap().desk_coming);
    assert!(manager.agents.locked().get(agent).unwrap().bounds.is_none());

    let visible = BrowserBounds {
        x: 0.0,
        y: 0.0,
        width: 640.0,
        height: 600.0,
        clip_left: 0.0,
        clip_right: 0.0,
        holes: Vec::new(),
        dim: 0.0,
        opacity: 1.0,
        bottom_radius: 0.0,
        scale: 1.0,
    };
    manager.set_bounds(agent, Some(visible)).unwrap();
    assert!(!manager.agents.locked().get(agent).unwrap().desk_coming);
    assert!(manager.agents.locked().get(agent).unwrap().bounds.is_some());

    manager.set_bounds(agent, None).unwrap();
    manager.announce_acting(agent);
    assert!(manager.agents.locked().get(agent).unwrap().desk_coming);
    manager.set_bounds(agent, None).unwrap();
    assert!(!manager.agents.locked().get(agent).unwrap().desk_coming);
}

#[test]
fn takeover_pin_survives_end_turn_after_redirect_and_clears_leave_be_on_release() {
    let closed_events: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    struct RecordingHost(Arc<Mutex<Vec<(String, String)>>>);
    impl Host for RecordingHost {
        fn window(&self) -> Result<ParentView, String> {
            Err("no window in test".into())
        }
        fn state_dir(&self) -> Option<PathBuf> {
            None
        }
        fn cache_dir(&self) -> Option<PathBuf> {
            None
        }
        fn videos_dir(&self) -> Option<PathBuf> {
            None
        }
        fn tabs_changed(&self) {}
        fn downloaded(&self, _: &BrowserDownload) {}
        fn acting(&self, _: &str) {}
        fn shortcut(&self, _: BrowserShortcut) {}
        fn takeover_tab_closed(&self, owner: &str, tab: &str) {
            self.0.locked().push((owner.to_owned(), tab.to_owned()));
        }
    }

    let manager = BrowserManager::new(Arc::new(RecordingHost(Arc::clone(&closed_events))));
    let worker = "agent-worker";
    let chief = "agent-chief";
    {
        let mut agents = manager.agents.locked();
        let agent = agents.entry(worker.to_owned()).or_default();
        agent.strip.insert(
            "tab-oauth".into(),
            page("https://portal.test/login?state=redirected"),
        );
        agent
            .strip
            .insert("tab-other".into(), page("https://docs.test"));
        agent.strip.kept.insert("tab-oauth".into());
    }

    // Pin by TabId and project onto @Chief's desk: survives end_turn even when non-front
    // and redirected to a different URL than the original ask.
    manager.pin_takeover("tab-oauth");
    manager.project_tab("tab-oauth", chief).unwrap();
    assert_eq!(manager.display_desk("tab-oauth").as_deref(), Some(chief));
    assert_eq!(manager.projected_to("tab-oauth").as_deref(), Some(chief));
    assert_eq!(manager.projected_tabs_for_desk(chief).len(), 1);

    manager.end_turn(worker, &["https://portal.test/login".into()]);
    assert!(manager.page(worker, "tab-oauth").is_some());

    // Simulate person typing (60s leave_be wall) then explicit hand-back.
    crate::person::note_typed_for_test("tab-oauth");
    assert!(crate::person::leave_be("tab-oauth").is_err());
    let url = manager.release_takeover("tab-oauth");
    assert_eq!(
        url.as_deref(),
        Some("https://portal.test/login?state=redirected")
    );
    assert!(crate::person::leave_be("tab-oauth").is_ok());
    assert_eq!(manager.display_desk("tab-oauth").as_deref(), Some(worker));
    assert_eq!(manager.projected_to("tab-oauth"), None);
    assert!(manager.projected_tabs_for_desk(chief).is_empty());
    assert_eq!(
        manager
            .same_site_tab(worker, "https://portal.test/dashboard")
            .as_deref(),
        Some("tab-oauth")
    );

    // Once unpinned, non-front tab is tidied on end_turn.
    manager.end_turn(worker, &[]);
    assert!(manager.page(worker, "tab-oauth").is_none());

    // Manually closing a pinned takeover tab from its projected desk emits takeover_tab_closed.
    manager.pin_takeover("tab-other");
    manager.project_tab("tab-other", chief).unwrap();
    manager.close_tab_by_person(chief, "tab-other").unwrap();
    assert_eq!(
        *closed_events.locked(),
        vec![(worker.to_owned(), "tab-other".to_owned())]
    );
}

#[tokio::test]
async fn staged_uploads_survive_same_load_and_clean_up_on_navigation_close_and_ttl() {
    struct TestHost;
    impl Host for TestHost {
        fn window(&self) -> Result<ParentView, String> {
            Err("headless".into())
        }
        fn state_dir(&self) -> Option<PathBuf> {
            None
        }
        fn cache_dir(&self) -> Option<PathBuf> {
            None
        }
        fn videos_dir(&self) -> Option<PathBuf> {
            None
        }
        fn tabs_changed(&self) {}
        fn downloaded(&self, _: &BrowserDownload) {}
        fn acting(&self, _: &str) {}
        fn shortcut(&self, _: BrowserShortcut) {}
    }

    let dir = tempfile::tempdir().unwrap();
    let make_staged = |nonce: &str, name: &str| {
        let folder = dir.path().join(nonce);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(name);
        std::fs::write(&file, b"secret-doc").unwrap();
        (folder, file)
    };

    let manager = BrowserManager::new(Arc::new(TestHost));
    let agent_id = "agent-upload";
    let tab_nav = "tab-nav";
    let tab_close = "tab-close";
    let tab_ttl = "tab-ttl";
    {
        let mut agents = manager.agents.locked();
        let agent = agents.entry(agent_id.to_owned()).or_default();
        for tab in [tab_nav, tab_close, tab_ttl] {
            agent
                .strip
                .insert(tab.into(), page("https://kyc.test/form"));
        }
    }

    // 1. Same-document load completion does not drop staged files; a new navigation does.
    manager.note_tab_load(tab_nav, true);
    let load_seq = manager.load_seq(tab_nav);
    let (dir_pan, file_pan) = make_staged("nonce-pan", "pan.pdf");
    let (dir_pass, file_pass) = make_staged("nonce-pass", "passport.pdf");
    manager.retain_staged_upload(
        agent_id,
        tab_nav,
        StagedFilesGuard(vec![file_pan.clone()]),
        load_seq,
    );
    manager.retain_staged_upload(
        agent_id,
        tab_nav,
        StagedFilesGuard(vec![file_pass.clone()]),
        load_seq,
    );
    manager.note_tab_load(tab_nav, false);
    assert!(file_pan.is_file());
    assert!(file_pass.is_file());

    // Provisional start of next navigation keeps files alive while a form POST could stream.
    manager.note_tab_load(tab_nav, true);
    assert!(file_pan.is_file());
    assert!(file_pass.is_file());

    // Completion of the next document removes both files and their nonce dirs.
    manager.note_tab_load(tab_nav, false);
    assert!(!file_pan.exists() && !dir_pan.exists());
    assert!(!file_pass.exists() && !dir_pass.exists());

    // 2. Closing a tab immediately cleans up its retained staged files.
    let (dir_close, file_close) = make_staged("nonce-close", "id.pdf");
    manager.retain_staged_upload(
        agent_id,
        tab_close,
        StagedFilesGuard(vec![file_close.clone()]),
        manager.load_seq(tab_close),
    );
    assert!(file_close.is_file());
    manager.close_tab(agent_id, tab_close).unwrap();
    assert!(!file_close.exists() && !dir_close.exists());

    // 3. Bounded TTL cleans up retained staged files even if the tab stays open.
    let (dir_ttl, file_ttl) = make_staged("nonce-ttl", "ttl.pdf");
    manager.retain_staged_upload_for(
        agent_id,
        tab_ttl,
        StagedFilesGuard(vec![file_ttl.clone()]),
        manager.load_seq(tab_ttl),
        Duration::from_millis(40),
    );
    assert!(file_ttl.is_file());
    let deadline = Instant::now() + Duration::from_secs(2);
    while file_ttl.exists() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(!file_ttl.exists() && !dir_ttl.exists());
}

#[tokio::test]
async fn acting_highlight_is_scoped_per_browser_tab_and_never_marks_artifacts() {
    struct TestHost;
    impl Host for TestHost {
        fn window(&self) -> Result<ParentView, String> {
            Err("headless".into())
        }
        fn state_dir(&self) -> Option<PathBuf> {
            None
        }
        fn cache_dir(&self) -> Option<PathBuf> {
            None
        }
        fn videos_dir(&self) -> Option<PathBuf> {
            None
        }
        fn tabs_changed(&self) {}
        fn downloaded(&self, _: &BrowserDownload) {}
        fn acting(&self, _: &str) {}
        fn shortcut(&self, _: BrowserShortcut) {}
    }

    let manager = BrowserManager::new(Arc::new(TestHost));
    let agent = "agent-chief";

    let pages_dir = tempfile::tempdir().unwrap();
    let preview_file = pages_dir
        .path()
        .join("3b6b3e1234567890abcdef1234567890.html");
    std::fs::write(&preview_file, "<!doctype html><title>Evidence</title>").unwrap();
    let preview_url = manager.local_page_url(&preview_file, None, None).unwrap();

    let pinned_file = pages_dir
        .path()
        .join("abcdef1234567890abcdef1234567890.html");
    std::fs::write(&pinned_file, "<!doctype html><title>Pinned</title>").unwrap();
    let pinned_url = manager.local_page_url(&pinned_file, None, None).unwrap();

    {
        let mut agents = manager.agents.locked();
        let entry = agents.entry(agent.to_owned()).or_default();
        entry.strip.insert(
            "tab-colab".into(),
            page("https://colab.research.google.com/notebooks/pro.ipynb"),
        );
        entry
            .strip
            .insert("tab-sibling".into(), page("https://github.com/nodelike"));
        entry.strip.insert(
            "tab-artifact-pinned".into(),
            TabPage {
                title: "Pinned Artifact".into(),
                url: pinned_url,
                pinned: true,
                ..TabPage::default()
            },
        );
        entry.strip.insert(
            "tab-artifact-preview".into(),
            TabPage {
                title: "Evidence-Backed GPU Plan".into(),
                url: preview_url,
                preview: true,
                artifact_group: Some((agent.to_owned(), "Evidence-Backed GPU Plan".into())),
                ..TabPage::default()
            },
        );
    }

    let acting_ids = || -> Vec<String> {
        manager
            .snapshot(agent)
            .unwrap()
            .tabs
            .into_iter()
            .filter(|t| t.acting)
            .map(|t| t.id)
            .collect()
    };

    // Active tab is the preview artifact: implicit and explicit marking must refuse artifacts.
    assert_eq!(
        manager.active_tab_id(agent).as_deref(),
        Some("tab-artifact-preview")
    );
    assert_eq!(manager.mark_acting_tab(agent, None), None);
    assert_eq!(
        manager.mark_acting_tab(agent, Some("tab-artifact-preview")),
        None
    );
    assert_eq!(
        manager.mark_acting_tab(agent, Some("tab-artifact-pinned")),
        None
    );
    assert!(acting_ids().is_empty());

    // Driving tab-colab marks ONLY tab-colab, never sibling browser tab or artifacts.
    let (colab_tab, colab_mark) = manager.mark_acting_tab(agent, Some("tab-colab")).unwrap();
    assert_eq!(colab_tab, "tab-colab");
    assert_eq!(acting_ids(), vec!["tab-colab"]);

    // Parallel per-tab driving marks both driven browser tabs while leaving artifacts clean.
    let (sibling_tab, sibling_mark) = manager.mark_acting_tab(agent, Some("tab-sibling")).unwrap();
    assert_eq!(sibling_tab, "tab-sibling");
    assert_eq!(acting_ids(), vec!["tab-colab", "tab-sibling"]);

    // Even if an artifact tab somehow entered strip.acting, snapshot suppresses acting on it.
    {
        let mut agents = manager.agents.locked();
        let strip = &mut agents.get_mut(agent).unwrap().strip;
        strip.acting.insert("tab-artifact-preview".into(), 999);
        strip.acting.insert("tab-artifact-pinned".into(), 1000);
    }
    assert_eq!(acting_ids(), vec!["tab-colab", "tab-sibling"]);

    // Releasing one tab leaves the other driven tab highlighted.
    {
        let mut agents = manager.agents.locked();
        let strip = &mut agents.get_mut(agent).unwrap().strip;
        assert!(strip.release_acting("tab-sibling", sibling_mark));
    }
    assert_eq!(acting_ids(), vec!["tab-colab"]);

    {
        let mut agents = manager.agents.locked();
        let strip = &mut agents.get_mut(agent).unwrap().strip;
        assert!(strip.release_acting("tab-colab", colab_mark));
    }
    assert!(acting_ids().is_empty());
}

#[tokio::test]
async fn artifact_tabs_disable_history_swipe_and_preserve_identity() {
    struct TestHost;
    impl Host for TestHost {
        fn window(&self) -> Result<ParentView, String> {
            Err("headless".into())
        }
        fn state_dir(&self) -> Option<PathBuf> {
            None
        }
        fn cache_dir(&self) -> Option<PathBuf> {
            None
        }
        fn videos_dir(&self) -> Option<PathBuf> {
            None
        }
        fn tabs_changed(&self) {}
        fn downloaded(&self, _: &BrowserDownload) {}
        fn acting(&self, _: &str) {}
        fn shortcut(&self, _: BrowserShortcut) {}
    }

    let manager = BrowserManager::new(Arc::new(TestHost));
    let agent = "agent-chief";
    let pages_dir = tempfile::tempdir().unwrap();
    let artifact_file = pages_dir
        .path()
        .join("2ea6ad2134567890abcdef1234567890.html");
    std::fs::write(&artifact_file, "<!doctype html><title>Multi-Host</title>").unwrap();
    let artifact_file = sikemux_process::files::real_path(&artifact_file).unwrap();
    let artifact_url = manager.local_page_url(&artifact_file, None, None).unwrap();

    let web_page = page("https://example.com");
    let preview_artifact = TabPage {
        title: "Multi-Host".into(),
        url: artifact_url.clone(),
        preview: true,
        can_go_back: true,
        can_go_forward: true,
        artifact_group: Some((agent.to_owned(), "Multi-Host".into())),
        artifact_file: Some(artifact_file.clone()),
        ..TabPage::default()
    };
    let pinned_artifact = TabPage {
        title: "Pinned".into(),
        url: artifact_url.clone(),
        pinned: true,
        artifact_file: Some(artifact_file.clone()),
        ..TabPage::default()
    };

    assert!(manager.allow_history_swipe_for_page(&web_page));
    assert!(!manager.allow_history_swipe_for_page(&preview_artifact));
    assert!(!manager.allow_history_swipe_for_page(&pinned_artifact));

    {
        let mut agents = manager.agents.locked();
        let entry = agents.entry(agent.to_owned()).or_default();
        entry.strip.insert("tab-web".into(), web_page);
        entry.strip.insert("tab-artifact".into(), preview_artifact);
    }

    // Back/forward navigation on an artifact tab is a no-op rather than navigating WebView history.
    assert!(manager.history_tab(agent, "tab-artifact", -1).is_ok());
    assert!(manager.history_tab(agent, "tab-artifact", 1).is_ok());

    // Even if the loopback share were released, the artifact tab keeps its local_file and clears back/forward.
    manager.local_files.keep_only(&[]);
    let snap = manager.snapshot(agent).unwrap();
    let artifact_tab = snap
        .tabs
        .iter()
        .find(|t| t.id == "tab-artifact")
        .expect("artifact tab present");
    assert!(artifact_tab.is_artifact());
    assert_eq!(
        artifact_tab.local_file.as_deref(),
        Some(artifact_file.as_path())
    );
    assert!(!artifact_tab.can_go_back);
    assert!(!artifact_tab.can_go_forward);
}

#[tokio::test]
async fn open_artifact_never_overwrites_different_or_preserved_tab_and_survives_end_turn() {
    struct TestHost;
    impl Host for TestHost {
        fn window(&self) -> Result<ParentView, String> {
            Err("headless".into())
        }
        fn state_dir(&self) -> Option<PathBuf> {
            None
        }
        fn cache_dir(&self) -> Option<PathBuf> {
            None
        }
        fn videos_dir(&self) -> Option<PathBuf> {
            None
        }
        fn tabs_changed(&self) {}
        fn downloaded(&self, _: &BrowserDownload) {}
        fn acting(&self, _: &str) {}
        fn shortcut(&self, _: BrowserShortcut) {}
    }

    let manager = BrowserManager::new(Arc::new(TestHost));
    let agent = "agent-chief";
    let pages_dir = tempfile::tempdir().unwrap();
    let multi_host_file = pages_dir
        .path()
        .join("2ea6ad2134567890abcdef1234567890.html");
    let dmg_file = pages_dir
        .path()
        .join("787a928f34567890abcdef1234567890.html");
    let multi_host_v2_file = pages_dir
        .path()
        .join("3ea6ad2134567890abcdef1234567890.html");
    std::fs::write(&multi_host_file, "<!doctype html><title>Multi-Host</title>").unwrap();
    std::fs::write(&dmg_file, "<!doctype html><title>DMG Window</title>").unwrap();
    std::fs::write(
        &multi_host_v2_file,
        "<!doctype html><title>Multi-Host</title>",
    )
    .unwrap();

    let multi_host_file = sikemux_process::files::real_path(&multi_host_file).unwrap();
    let dmg_file = sikemux_process::files::real_path(&dmg_file).unwrap();
    let multi_host_v2_file = sikemux_process::files::real_path(&multi_host_v2_file).unwrap();
    let multi_host_url = manager
        .local_page_url(&multi_host_file, None, None)
        .unwrap();
    let dmg_url = manager.local_page_url(&dmg_file, None, None).unwrap();
    let multi_host_v2_url = manager
        .local_page_url(&multi_host_v2_file, None, None)
        .unwrap();

    {
        let mut agents = manager.agents.locked();
        let entry = agents.entry(agent.to_owned()).or_default();
        entry.strip.insert(
            "tab-multihost".into(),
            TabPage {
                title: "Multi-Host Design".into(),
                url: multi_host_url.clone(),
                preview: true,
                artifact_group: Some((agent.to_owned(), "Multi-Host Design".into())),
                artifact_file: Some(multi_host_file.clone()),
                ..TabPage::default()
            },
        );
    }

    // Same page_id updates in place without creating a second tab or stealing focus.
    let reloaded = manager
        .open_artifact(
            agent,
            ArtifactOpen {
                url: &multi_host_url,
                title: "Multi-Host Design",
                group: Some((agent.to_owned(), "Multi-Host Design".into())),
                front: false,
                pin: false,
                update_existing_only: false,
                reuse_preview: false,
                preserve_tab_id: Some("tab-multihost"),
                into_tab: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        reloaded,
        ArtifactOutcome::Shown {
            tab_id: "tab-multihost".into(),
            replaced: true,
        }
    );

    // Opening a different artifact with reuse_preview=false does not overwrite Multi-Host
    // (CreateNew fails in headless TestHost because there is no native window, proving
    // open_artifact chose CreateNew instead of UpdateInPlace on tab-multihost!).
    let different = manager
        .open_artifact(
            agent,
            ArtifactOpen {
                url: &dmg_url,
                title: "DMG Window",
                group: Some((agent.to_owned(), "DMG Window".into())),
                front: false,
                pin: false,
                update_existing_only: false,
                reuse_preview: false,
                preserve_tab_id: Some("tab-multihost"),
                into_tab: None,
            },
        )
        .await;
    assert!(different.is_err());
    assert_eq!(
        manager.page(agent, "tab-multihost").unwrap().url,
        multi_host_url
    );

    // A same-group v2 revision while tab-multihost is preserved also refuses to overwrite it.
    let v2_while_typing = manager
        .open_artifact(
            agent,
            ArtifactOpen {
                url: &multi_host_v2_url,
                title: "Multi-Host Design",
                group: Some((agent.to_owned(), "Multi-Host Design".into())),
                front: false,
                pin: false,
                update_existing_only: false,
                reuse_preview: false,
                preserve_tab_id: Some("tab-multihost"),
                into_tab: None,
            },
        )
        .await;
    assert!(v2_while_typing.is_err());
    assert_eq!(
        manager.page(agent, "tab-multihost").unwrap().url,
        multi_host_url
    );

    // A background artifact tab survives end_turn while a non-front web tab is tidied.
    {
        let mut agents = manager.agents.locked();
        let entry = agents.get_mut(agent).unwrap();
        entry.strip.insert_tab(
            "tab-dmg".into(),
            TabPage {
                title: "DMG Window".into(),
                url: dmg_url.clone(),
                preview: true,
                artifact_group: Some((agent.to_owned(), "DMG Window".into())),
                artifact_file: Some(dmg_file.clone()),
                ..TabPage::default()
            },
            false,
            true,
        );
        entry.strip.insert_tab(
            "tab-web-spare".into(),
            page("https://docs.test"),
            false,
            false,
        );
    }
    manager.end_turn(agent, &[]);
    assert_eq!(
        manager.active_tab_id(agent).as_deref(),
        Some("tab-multihost")
    );
    assert!(manager.page(agent, "tab-dmg").is_some());
    assert!(manager.page(agent, "tab-web-spare").is_none());
    let snap = manager.snapshot(agent).unwrap();
    assert_eq!(
        snap.tabs
            .iter()
            .find(|t| t.id == "tab-multihost")
            .unwrap()
            .local_file
            .as_deref(),
        Some(multi_host_file.as_path())
    );
    assert_eq!(
        snap.tabs
            .iter()
            .find(|t| t.id == "tab-dmg")
            .unwrap()
            .local_file
            .as_deref(),
        Some(dmg_file.as_path())
    );
}

#[tokio::test]
async fn document_ready_unmasks_tab_while_subresources_keep_loading_true() {
    use crate::burst::Burst;
    use crate::tab_events::TabListener;
    use crate::{DocumentEvent, PageLoad, TabEvents, TabStall};

    let manager = BrowserManager::new(Arc::new(StubHost));
    let agent = "agent-artifact";
    let tab_id = "tab-artifact";
    let url = "http://127.0.0.1:4100/pages/14cc51e298c84e87b06f23baaac7f481";
    {
        let mut agents = manager.agents.locked();
        let entry = agents.entry(agent.into()).or_default();
        entry.strip.insert(
            tab_id.into(),
            TabPage {
                url: url.into(),
                loading: true,
                document_ready: false,
                ..TabPage::default()
            },
        );
        entry.strip.revealing.insert(tab_id.into(), 1);
    }

    let listener = TabListener {
        manager: Arc::downgrade(&manager),
        agent_id: agent.into(),
        tab_id: tab_id.into(),
        opened_from: None,
        popups: Mutex::new(Burst::new(POPUP_LIMIT, POPUP_WINDOW)),
        downloads: Mutex::new(Burst::new(DOWNLOAD_LIMIT, DOWNLOAD_WINDOW)),
    };

    // Main navigation starts and commits: still loading, not yet parsed.
    listener.document(DocumentEvent::Started {
        navigation: 1,
        url: url.into(),
    });
    listener.loaded(PageLoad {
        started: true,
        url: url.into(),
        can_go_back: false,
        can_go_forward: false,
    });
    let snap = manager.snapshot(agent).unwrap();
    assert!(snap.tabs[0].loading);
    assert!(!snap.tabs[0].document_ready);

    // DOMContentLoaded fires while remote images are still fetching: document_ready flips true,
    // revealing is released, and loading stays true for regular load/wait bookkeeping.
    listener.document(DocumentEvent::Ready);
    let snap = manager.snapshot(agent).unwrap();
    assert!(snap.tabs[0].loading);
    assert!(snap.tabs[0].document_ready);
    assert!(manager
        .agents
        .locked()
        .get(agent)
        .unwrap()
        .strip
        .revealing
        .is_empty());

    // Once subresources finish, loading clears while document_ready stays true.
    listener.document(DocumentEvent::Finished { navigation: 1 });
    listener.loaded(PageLoad {
        started: false,
        url: url.into(),
        can_go_back: false,
        can_go_forward: false,
    });
    let snap = manager.snapshot(agent).unwrap();
    assert!(!snap.tabs[0].loading);
    assert!(snap.tabs[0].document_ready);

    // A new navigation resets document_ready; a provisional failure settles both flags.
    listener.document(DocumentEvent::Started {
        navigation: 2,
        url: "http://127.0.0.1:4100/pages/next".into(),
    });
    let snap = manager.snapshot(agent).unwrap();
    assert!(snap.tabs[0].loading);
    assert!(!snap.tabs[0].document_ready);

    listener.document(DocumentEvent::Failed {
        navigation: 2,
        url: Some("http://127.0.0.1:4100/pages/next".into()),
        error: "offline".into(),
        provisional: true,
    });
    let snap = manager.snapshot(agent).unwrap();
    assert!(!snap.tabs[0].loading);
    assert!(snap.tabs[0].document_ready);

    // A crash also clears loading and marks document_ready so nothing stays masked.
    listener.document(DocumentEvent::Started {
        navigation: 3,
        url: url.into(),
    });
    listener.health(Some(TabStall::Crashed));
    let snap = manager.snapshot(agent).unwrap();
    assert!(!snap.tabs[0].loading);
    assert!(snap.tabs[0].document_ready);
}

#[tokio::test]
async fn open_artifact_and_reload_tab_at_navigate_on_url_change_and_reload_from_origin_on_same_url()
{
    use super::artifacts::SameDocRefresh;

    let manager = BrowserManager::new(Arc::new(StubHost));
    let agent = "agent-chief";
    let dir = tempfile::tempdir().unwrap();
    let page_file = dir.path().join("44cc51e298c84e87b06f23baaac7f481.html");
    std::fs::write(&page_file, "<!doctype html><p>v1</p>").unwrap();
    let page_file = sikemux_process::files::real_path(&page_file).unwrap();
    let canonical_url = manager.local_page_url(&page_file, None, None).unwrap();
    let stale_url = "http://127.0.0.1:40001/stale-token/44cc51e298c84e87b06f23baaac7f481.html";

    {
        let mut agents = manager.agents.locked();
        let entry = agents.entry(agent.to_owned()).or_default();
        entry.strip.insert(
            "tab-art".into(),
            TabPage {
                title: "Spec".into(),
                url: stale_url.to_owned(),
                preview: true,
                artifact_file: Some(page_file.clone()),
                ..TabPage::default()
            },
        );
    }

    // 1. open_artifact matching the same artifact_file with a new URL must Navigate and update page.url.
    let outcome = manager
        .open_artifact(
            agent,
            ArtifactOpen {
                url: &canonical_url,
                title: "Spec",
                group: None,
                front: false,
                pin: false,
                update_existing_only: true,
                reuse_preview: false,
                preserve_tab_id: None,
                into_tab: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        outcome,
        ArtifactOutcome::Shown {
            tab_id: "tab-art".into(),
            replaced: true,
        }
    );
    assert_eq!(manager.page(agent, "tab-art").unwrap().url, canonical_url);

    // 2. open_artifact with the same URL must use ReloadFromOrigin.
    manager
        .open_artifact(
            agent,
            ArtifactOpen {
                url: &canonical_url,
                title: "Spec",
                group: None,
                front: false,
                pin: false,
                update_existing_only: true,
                reuse_preview: false,
                preserve_tab_id: None,
                into_tab: None,
            },
        )
        .await
        .unwrap();

    // 3. reload_tab_at with same URL (or None) uses ReloadFromOrigin; with a different URL it Navigates.
    manager.reload_tab_at(agent, "tab-art", Some(&canonical_url));
    manager.reload_tab(agent, "tab-art");
    let shifted_url = format!("{canonical_url}?v=2");
    manager.reload_tab_at(agent, "tab-art", Some(&shifted_url));
    assert_eq!(manager.page(agent, "tab-art").unwrap().url, shifted_url);

    let recorded = manager.recorded_refreshes.locked().clone();
    assert_eq!(
        recorded,
        vec![
            (
                "tab-art".to_owned(),
                SameDocRefresh::Navigate,
                canonical_url.clone(),
            ),
            (
                "tab-art".to_owned(),
                SameDocRefresh::ReloadFromOrigin,
                canonical_url.clone(),
            ),
            (
                "tab-art".to_owned(),
                SameDocRefresh::ReloadFromOrigin,
                canonical_url.clone(),
            ),
            (
                "tab-art".to_owned(),
                SameDocRefresh::ReloadFromOrigin,
                canonical_url.clone(),
            ),
            ("tab-art".to_owned(), SameDocRefresh::Navigate, shifted_url,),
        ]
    );

    // 4. Document URL drift check distinguishes hash anchors from pushState / port drift.
    assert!(crate::tab::same_document_url(
        Some(&canonical_url),
        &canonical_url
    ));
    assert!(crate::tab::same_document_url(
        Some(&format!("{canonical_url}#section-2")),
        &canonical_url
    ));
    assert!(!crate::tab::same_document_url(
        Some("http://127.0.0.1:40001/token/pushed-route"),
        &canonical_url
    ));
    assert!(!crate::tab::same_document_url(
        Some(&format!("{canonical_url}?pushed=1")),
        &canonical_url
    ));
    assert!(!crate::tab::same_document_url(None, &canonical_url));
}
