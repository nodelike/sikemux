//! A link in a message: an HTML file the agent named opens as a page on its desk, another
//! file shows in Finder, or in the editor when the agent runs on another host; a web page
//! opens on the agent's desk, a pull request there as the Git tab shows one, or with ⌘ held
//! where the system opens it; an artifact opens on the desk and host of the chat that links
//! it, and Sikemux's other links are followed here. Any other link, or a web address carrying
//! a password, goes nowhere, so a link an agent wrote cannot start another app.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use gpui_kit::{App, WeakEntity, Window};
use url::Url;

use crate::icons::Icon;
use crate::workbench::Workbench;

/// The mark of what a link leads to: an artifact, or a web service a plugin speaks for.
pub fn service_mark(href: &str) -> Option<Icon> {
    if crate::links::artifact_link(href).is_some() {
        return Some(Icon::Presentation);
    }
    let url = Url::parse(href).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    let on = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    Some(if on("github.com") {
        Icon::Github
    } else if on("bitbucket.org") {
        Icon::Bitbucket
    } else if on("atlassian.net") {
        Icon::Jira
    } else if on("gitlab.com") {
        Icon::Gitlab
    } else if on("codeberg.org") {
        Icon::Forgejo
    } else if on("gitea.com") {
        Icon::Gitea
    } else if on("linear.app") {
        Icon::Linear
    } else if on("vercel.com") || on("vercel.app") {
        Icon::Vercel
    } else if on("cloudflare.com") || on("pages.dev") || on("workers.dev") {
        Icon::Cloudflare
    } else if on("slack.com") {
        Icon::Slack
    } else if on("aws.amazon.com") || on("amazonaws.com") {
        Icon::Aws
    } else if on("grok.com") {
        Icon::Grok
    } else if on("antigravity.google") {
        Icon::Antigravity
    } else if on("empryo.com") {
        Icon::Empryo
    } else if on("apple.com") {
        Icon::Apple
    } else if on("play.google.com") {
        Icon::Googleplay
    } else {
        return None;
    })
}

/// Whether the file is an HTML page, which opens in a desk tab rather than as source.
pub fn is_page(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

fn decode_path(raw: &str) -> Cow<'_, str> {
    percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .unwrap_or(Cow::Borrowed(raw))
}

/// The file a link names, when it names one on this host.
pub fn local_path(href: &str) -> Option<PathBuf> {
    if href.starts_with('/') {
        return Some(PathBuf::from(decode_path(href).as_ref()));
    }
    #[cfg(windows)]
    if sikemux_markdown::paths::is_windows_drive(href) {
        return Some(PathBuf::from(decode_path(href).as_ref()));
    }
    let url = Url::parse(href).ok().filter(|url| url.scheme() == "file")?;
    url.to_file_path().ok()
}

pub fn local_path_in(href: &str, cwd: &str, home: Option<&str>) -> Option<PathBuf> {
    if let Some(path) = local_path(href) {
        return Some(path);
    }
    let trimmed = href.trim();
    if trimmed.is_empty()
        || trimmed.starts_with(['#', '?'])
        || sikemux_markdown::paths::has_scheme(trimmed)
    {
        return None;
    }
    let decoded = decode_path(trimmed);
    if let Some(rest) = decoded
        .strip_prefix('~')
        .filter(|rest| rest.starts_with(['/', '\\']))
    {
        let home = home?;
        return Some(PathBuf::from(format!("{home}{rest}")));
    }
    if cwd.is_empty() {
        return None;
    }
    let rest = decoded.strip_prefix("./").unwrap_or(&decoded);
    Some(Path::new(cwd).join(rest))
}

pub fn open(href: &str, agent: &str, bench: &WeakEntity<Workbench>, window: &Window, cx: &mut App) {
    if let Some((page, None)) = crate::links::artifact_link(href) {
        bench
            .update(cx, |bench, cx| {
                let at = bench.chat_target(agent);
                bench.open_page(&page, Some(agent), at, cx);
            })
            .ok();
        return;
    }
    if href.starts_with("sikemux://") {
        bench
            .update(cx, |bench, cx| crate::links::follow(bench, href, cx))
            .ok();
        return;
    }
    if let Some(path) = local_path(href) {
        let elsewhere = bench.upgrade().is_some_and(|bench| {
            *bench.read(cx).chat_target(agent).place() != crate::hosts::Place::This
        });
        if elsewhere {
            bench
                .update(cx, |bench, cx| bench.open_file(&path, cx))
                .ok();
        } else if is_page(&path) {
            bench
                .update(cx, |bench, cx| bench.open_html_in_tab(agent, path, cx))
                .ok();
        } else {
            cx.reveal_path(&path);
        }
        return;
    }
    let web = Url::parse(href).ok().is_some_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
    });
    if !web {
        return;
    }
    if !window.modifiers().platform {
        let shown = bench
            .update(cx, |bench, cx| bench.open_on_desk(agent, href, cx))
            .unwrap_or(false);
        if shown {
            return;
        }
    }
    cx.open_url(href);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_path_handles_plain_file_uri_and_percent_encoded_spaces() {
        assert_eq!(
            local_path("/tmp/chart.png"),
            Some(PathBuf::from("/tmp/chart.png"))
        );
        let file_uris = if cfg!(windows) {
            [
                ("file:///C:/tmp/chart.png", r"C:\tmp\chart.png"),
                ("file://localhost/C:/tmp/chart.png", r"C:\tmp\chart.png"),
                (
                    "file:///C:/Users/foo/Screenshot%202026.png",
                    r"C:\Users\foo\Screenshot 2026.png",
                ),
            ]
        } else {
            [
                ("file:///tmp/chart.png", "/tmp/chart.png"),
                ("file://localhost/tmp/chart.png", "/tmp/chart.png"),
                (
                    "file:///Users/foo/Screenshot%202026.png",
                    "/Users/foo/Screenshot 2026.png",
                ),
            ]
        };
        for (uri, expected) in file_uris {
            assert_eq!(local_path(uri), Some(PathBuf::from(expected)));
        }
        assert_eq!(
            local_path("/Users/foo/Screenshot%202026.png"),
            Some(PathBuf::from("/Users/foo/Screenshot 2026.png"))
        );
        assert_eq!(
            local_path("/Users/foo/Screenshot%202026%20at%204.50.00%E2%80%AFAM.png"),
            Some(PathBuf::from(
                "/Users/foo/Screenshot 2026 at 4.50.00\u{202f}AM.png"
            ))
        );
        assert_eq!(
            local_path("/tmp/100%_pass.png"),
            Some(PathBuf::from("/tmp/100%_pass.png"))
        );
        assert_eq!(local_path("https://example.com/chart.png"), None);
        assert_eq!(local_path("docs/arch.png"), None);
    }

    #[test]
    fn local_path_in_resolves_relative_and_home_paths_without_catching_urls() {
        assert_eq!(
            local_path_in("docs/arch.png", "/Users/foo/repo", Some("/Users/foo")),
            Some(PathBuf::from("/Users/foo/repo/docs/arch.png"))
        );
        assert_eq!(
            local_path_in(
                "./docs/arch%20v2.png",
                "/Users/foo/repo",
                Some("/Users/foo")
            ),
            Some(PathBuf::from("/Users/foo/repo/docs/arch v2.png"))
        );
        assert_eq!(
            local_path_in(
                "~/Desktop/Screenshot%202026.png",
                "/Users/foo/repo",
                Some("/Users/foo")
            ),
            Some(PathBuf::from("/Users/foo/Desktop/Screenshot 2026.png"))
        );
        assert_eq!(
            local_path_in("https://example.com/a.png", "/Users/foo/repo", None),
            None
        );
        assert_eq!(local_path_in("docs/arch.png", "", Some("/Users/foo")), None);
    }
}
