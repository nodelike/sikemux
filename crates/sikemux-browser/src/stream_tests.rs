use std::path::PathBuf;

use super::*;
use crate::host::Host;
use crate::{BrowserDownload, BrowserShortcut, ParentView, TabPage};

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

fn page(url: &str, title: &str) -> TabPage {
    TabPage {
        title: title.to_owned(),
        url: url.to_owned(),
        ..TabPage::default()
    }
}

#[tokio::test]
async fn artifact_tabs_are_excluded_while_localhost_dev_tabs_are_kept() {
    let manager = Arc::new(BrowserManager::new(Arc::new(StubHost)));
    let agent = "agent-mobile";

    let pages_dir = tempfile::tempdir().unwrap();
    let page_file = pages_dir
        .path()
        .join("3b6b3e1234567890abcdef1234567890.html");
    std::fs::write(&page_file, "<!doctype html><title>Option A</title>").unwrap();
    let artifact_url = manager.local_page_url(&page_file, None, None).unwrap();

    let pinned_file = pages_dir
        .path()
        .join("abcdef1234567890abcdef1234567890.html");
    std::fs::write(&pinned_file, "<!doctype html><title>Pinned</title>").unwrap();
    let pinned_artifact_url = manager.local_page_url(&pinned_file, None, None).unwrap();

    {
        let mut agents = manager.agents.locked();
        let entry = agents.entry(agent.to_owned()).or_default();
        entry
            .strip
            .insert("tab-dev".into(), page("http://127.0.0.1:3000", "Local Dev"));
        entry.strip.insert(
            "tab-vite".into(),
            page("http://localhost:5173/app", "Vite App"),
        );
        entry.strip.insert(
            "tab-artifact-pinned".into(),
            TabPage {
                title: "Pinned Artifact".into(),
                url: pinned_artifact_url,
                pinned: true,
                ..TabPage::default()
            },
        );
        entry.strip.insert(
            "tab-artifact-shown".into(),
            TabPage {
                title: "Option A".into(),
                url: artifact_url,
                preview: true,
                artifact_group: Some((agent.to_owned(), "Option A".into())),
                ..TabPage::default()
            },
        );
    }

    // The active desktop tab is the artifact, yet stream::tabs and resolve_target skip it.
    assert_eq!(
        manager.active_tab_id(agent).as_deref(),
        Some("tab-artifact-shown")
    );

    let listed = tabs(&manager, agent);
    let ids: Vec<&str> = listed.tabs.iter().map(|tab| tab.id.as_str()).collect();
    assert_eq!(ids, vec!["tab-dev", "tab-vite"]);
    assert_eq!(listed.active_tab_id.as_deref(), Some("tab-vite"));

    assert_eq!(
        resolve_target(&manager, None, Some(agent)).unwrap(),
        (agent.to_owned(), "tab-vite".to_owned())
    );
    assert_eq!(
        resolve_target(&manager, Some("tab-dev"), Some(agent)).unwrap(),
        (agent.to_owned(), "tab-dev".to_owned())
    );
    assert!(resolve_target(&manager, Some("tab-artifact-shown"), Some(agent)).is_err());
    assert!(resolve_target(&manager, Some("tab-artifact-pinned"), Some(agent)).is_err());

    let close_err = execute(
        &manager,
        "browser.stream.closeTab",
        serde_json::json!({ "agentId": agent, "tabId": "tab-artifact-shown" }),
    )
    .await;
    assert!(close_err.is_err());
    assert!(manager.page(agent, "tab-artifact-shown").is_some());
}

#[tokio::test]
async fn agent_with_only_artifact_tabs_reports_empty_and_refuses_auto_attach() {
    let manager = Arc::new(BrowserManager::new(Arc::new(StubHost)));
    let agent = "agent-artifacts-only";

    let pages_dir = tempfile::tempdir().unwrap();
    let page_file = pages_dir
        .path()
        .join("3b6b3e1234567890abcdef1234567890.html");
    std::fs::write(&page_file, "<!doctype html><title>Artifact</title>").unwrap();
    let artifact_url = manager.local_page_url(&page_file, None, None).unwrap();

    {
        let mut agents = manager.agents.locked();
        let entry = agents.entry(agent.to_owned()).or_default();
        entry.strip.insert(
            "tab-artifact".into(),
            TabPage {
                title: "Artifact".into(),
                url: artifact_url,
                preview: true,
                artifact_group: Some((agent.to_owned(), "Artifact".into())),
                ..TabPage::default()
            },
        );
    }

    let listed = tabs(&manager, agent);
    assert!(listed.tabs.is_empty());
    assert_eq!(listed.active_tab_id, None);
    assert!(resolve_target(&manager, None, Some(agent)).is_err());
}
