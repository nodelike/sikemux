//! What reaches a tab's page the way a person's input does, as trusted events,
//! and scripts run inside it. Each engine gives the same few primitives.

use std::time::Duration;

#[cfg(target_os = "linux")]
use crate::linux::dialogs::{answer as answer_on_page, answer_auth as answer_auth_on_page};
#[cfg(target_os = "linux")]
use crate::linux::input;
#[cfg(target_os = "linux")]
use crate::linux::page::{call_async, World};
#[cfg(target_os = "macos")]
use crate::macos::{
    answer_auth as answer_auth_on_page, answer_dialog as answer_on_page, call_async, World,
};
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
use crate::no_engine::{
    answer as answer_on_page, answer_auth as answer_auth_on_page, input,
    page::{call_async, World},
};
#[cfg(windows)]
use crate::windows::{
    dialogs::{answer as answer_on_page, answer_auth as answer_auth_on_page},
    input,
    page::{call_async, World},
};
use crate::Tab;

#[cfg(target_os = "macos")]
use crate::input;

pub use input::Mouse;

pub(crate) const EVAL_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const DOWNLOAD_ASSET_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const EVAL_NAVIGATED: &str = "the page navigated while the script ran";
/// How long a page may take to answer before WebKit is asked whether it hangs.
const SLOW_ANSWER: Duration = Duration::from_secs(1);

pub(crate) fn is_navigated_error(error: &str) -> bool {
    error == EVAL_NAVIGATED
        || error.contains("no longer reachable")
        || error.contains("Execution context was destroyed")
}

pub(crate) fn dialog_blocked_error(dialog: &crate::PageDialog) -> String {
    if let Some(auth) = &dialog.auth {
        let realm = auth
            .realm
            .as_deref()
            .filter(|r| !r.is_empty())
            .map(|r| format!(" (realm \"{r}\")"))
            .unwrap_or_default();
        return format!(
            "blocked by HTTP {} auth challenge on {}{} — answer with vault_fill (ref: \"vault:<id>\") or browser_dialog (text: \"vault:<id>\" or username/password), or cancel with accept: false",
            auth.scheme,
            auth.display_host(),
            realm
        );
    }
    format!(
        "blocked by {} dialog: \"{}\" — handle with browser_dialog or tab.dialog",
        dialog.kind, dialog.message
    )
}

#[cfg(target_os = "macos")]
type PageView = objc2_web_kit::WKWebView;
#[cfg(target_os = "linux")]
type PageView = webkit2gtk::WebView;
#[cfg(windows)]
type PageView = crate::windows::Page;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
type PageView = crate::no_engine::Page;

/// Runs `act` against the tab's native view on the thread that owns it.
async fn on_tab<T: Send + 'static>(
    view: &Tab,
    act: impl FnOnce(&PageView) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    match tokio::time::timeout(EVAL_TIMEOUT, view.ask(act)).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(error),
        Err(_) => Err(
            "the tab took over 10 s to answer; wait for it with browser_wait and try again".into(),
        ),
    }
}

pub async fn mouse(view: &Tab, kind: Mouse, x: f64, y: f64, clicks: isize) -> Result<(), String> {
    on_tab(view, move |tab| input::mouse(tab, kind, x, y, clicks)).await
}

pub async fn scroll(view: &Tab, x: f64, y: f64, delta_x: f64, delta_y: f64) -> Result<(), String> {
    on_tab(view, move |tab| input::scroll(tab, x, y, delta_x, delta_y)).await
}

#[cfg(target_os = "macos")]
pub async fn key(view: &Tab, name: &str) -> Result<(), String> {
    let stroke = input::parse_key(name)?;
    on_tab(view, move |tab| input::key(tab, &stroke)).await
}

#[cfg(not(target_os = "macos"))]
pub async fn key(view: &Tab, name: &str) -> Result<(), String> {
    crate::keys::parse(name)?;
    let name = name.to_owned();
    on_tab(view, move |tab| input::key(tab, &name)).await
}

pub async fn insert_text(view: &Tab, text: &str) -> Result<(), String> {
    let text = text.to_owned();
    on_tab(view, move |tab| input::insert_text(tab, &text)).await
}

/// Reloads skipping the cache, so a stale script or stylesheet is fetched again.
#[cfg(target_os = "macos")]
pub async fn reload_from_origin(view: &Tab) -> Result<(), String> {
    on_tab(view, |webview| {
        // SAFETY: `on_tab` runs this on the main thread with the live webview.
        let _ = unsafe { webview.reloadFromOrigin() };
        Ok(())
    })
    .await
}

/// Reloads skipping the cache, so a stale script or stylesheet is fetched again.
#[cfg(target_os = "linux")]
pub async fn reload_from_origin(view: &Tab) -> Result<(), String> {
    on_tab(view, |webview| {
        webkit2gtk::WebViewExt::reload_bypass_cache(webview);
        Ok(())
    })
    .await
}

/// Reloads skipping the cache, so a stale script or stylesheet is fetched again.
#[cfg(windows)]
pub async fn reload_from_origin(view: &Tab) -> Result<(), String> {
    on_tab(view, |page| {
        crate::windows::devtools(
            page,
            "Page.reload",
            &serde_json::json!({ "ignoreCache": true }),
            |_| {},
        );
        Ok(())
    })
    .await
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub async fn reload_from_origin(view: &Tab) -> Result<(), String> {
    on_tab(view, |page| match *page {}).await
}

pub async fn answer_dialog(
    view: &Tab,
    tab_id: &str,
    accept: bool,
    text: Option<String>,
) -> Result<(), String> {
    let tab_id = tab_id.to_owned();
    on_tab(view, move |_| {
        answer_on_page(&tab_id, accept, text.as_deref())
    })
    .await
}

pub async fn answer_auth(
    view: &Tab,
    tab_id: &str,
    credentials: Option<(String, String)>,
) -> Result<(), String> {
    let tab_id = tab_id.to_owned();
    on_tab(view, move |_| {
        let creds = credentials
            .as_ref()
            .map(|(user, pass)| (user.as_str(), pass.as_str()));
        answer_auth_on_page(&tab_id, creds)
    })
    .await
}

/// Runs `body` in the tab's page without waiting for its answer.
pub(crate) fn run_unanswered(view: &Tab, body: &str) {
    let body = body.to_owned();
    view.run(move |webview| call_async(webview, &body, World::Page, Box::new(|_| {})));
}

/// An empty error means the script ran out of time.
pub async fn run_script(view: &Tab, body: &str, limit: Duration) -> Result<String, String> {
    run_in(view, body, World::Page, limit)
        .await
        .map_err(Option::unwrap_or_default)
}

/// Runs `body` in the tab's helper world, which sees the page's DOM but none
/// of its scripts.
pub(crate) async fn run_helper(view: &Tab, body: &str) -> Result<String, String> {
    match run_in(view, body, World::Helper, EVAL_TIMEOUT).await {
        Err(None) => Err("the page took over 10 s to answer, so a script is busy or a dialog holds it: answer any dialog with browser_dialog, or wait and try again".into()),
        other => other.map_err(Option::unwrap_or_default),
    }
}

/// Runs `body` in the tab's helper world for as long as `limit`, for a script that waits on the
/// person; None when it ran out of time.
pub(crate) async fn wait_helper(
    view: &Tab,
    body: &str,
    limit: Duration,
) -> Result<Option<String>, String> {
    match run_in(view, body, World::Helper, limit).await {
        Ok(answer) => Ok(Some(answer)),
        Err(None) => Ok(None),
        Err(Some(error)) => Err(error),
    }
}

pub(crate) async fn download_asset(
    view: &Tab,
    url: &str,
    dir: std::path::PathBuf,
    filename: Option<String>,
    max_bytes: u64,
) -> Option<Result<crate::downloads::DownloadedAsset, String>> {
    #[cfg(target_os = "macos")]
    {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let url = url.to_owned();
        view.run(move |webview| {
            crate::macos::download_asset(
                webview,
                &url,
                dir,
                filename,
                max_bytes,
                Box::new(move |result| {
                    let _ = sender.send(result);
                }),
            );
        });
        Some(
            match tokio::time::timeout(DOWNLOAD_ASSET_TIMEOUT, receiver).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err("download was abandoned".into()),
                Err(_) => Err("download timed out after 30 s".into()),
            },
        )
    }
    #[cfg(target_os = "linux")]
    {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let url = url.to_owned();
        view.run(move |webview| {
            crate::linux::page::download_asset(
                webview,
                &url,
                dir,
                filename,
                max_bytes,
                Box::new(move |result| {
                    let _ = sender.send(result);
                }),
            );
        });
        Some(
            match tokio::time::timeout(DOWNLOAD_ASSET_TIMEOUT, receiver).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err("download was abandoned".into()),
                Err(_) => Err("download timed out after 30 s".into()),
            },
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (view, url, dir, filename, max_bytes);
        None
    }
}

pub(crate) enum StreamCapture {
    Unchanged {
        hash: u64,
        width: u32,
        height: u32,
    },
    Changed {
        jpeg: Vec<u8>,
        hash: u64,
        width: u32,
        height: u32,
    },
}

pub(crate) fn frame_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for chunk in bytes.chunks(8) {
        let mut word = [0u8; 8];
        if let Some(dst) = word.get_mut(..chunk.len()) {
            dst.copy_from_slice(chunk);
        }
        hash ^= u64::from_le_bytes(word);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^ (bytes.len() as u64)
}

pub(crate) async fn snapshot_stream(
    view: &Tab,
    max_width: Option<f64>,
    quality: f64,
    last_hash: Option<u64>,
) -> Result<StreamCapture, String> {
    #[cfg(target_os = "macos")]
    {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        view.run(move |webview| {
            crate::macos::snapshot_stream_jpeg(
                webview,
                max_width,
                quality,
                last_hash,
                Box::new(move |result| {
                    let _ = sender.send(result);
                }),
            );
        });
        match tokio::time::timeout(EVAL_TIMEOUT, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("the tab went away".into()),
            Err(_) => Err("snapshot timed out".into()),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (max_width, quality);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        view.run(move |webview| {
            #[cfg(target_os = "linux")]
            let size = {
                use gtk::prelude::WidgetExt as _;
                use webkit2gtk::WebViewExt as _;
                let alloc = webview.allocation();
                let zoom = webview.zoom_level().max(0.01);
                (
                    (f64::from(alloc.width()) / zoom).round().max(1.0) as u32,
                    (f64::from(alloc.height()) / zoom).round().max(1.0) as u32,
                )
            };
            #[cfg(not(target_os = "linux"))]
            let size = (1200u32, 800u32);
            #[cfg(target_os = "linux")]
            crate::linux::page::snapshot_jpeg(
                webview,
                None,
                Box::new(move |result| {
                    let _ = sender.send((result, size));
                }),
            );
            #[cfg(windows)]
            crate::windows::page::snapshot_jpeg(
                webview,
                None,
                Box::new(move |result| {
                    let _ = sender.send((result, size));
                }),
            );
            #[cfg(not(any(target_os = "linux", windows)))]
            crate::no_engine::page::snapshot_jpeg(
                webview,
                None,
                Box::new(move |result| {
                    let _ = sender.send((result, size));
                }),
            );
        });
        let (result, (width, height)) = match tokio::time::timeout(EVAL_TIMEOUT, receiver).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => return Err("the tab went away".into()),
            Err(_) => return Err("snapshot timed out".into()),
        };
        let jpeg = result?;
        let hash = frame_hash(&jpeg);
        if last_hash == Some(hash) {
            Ok(StreamCapture::Unchanged {
                hash,
                width,
                height,
            })
        } else {
            Ok(StreamCapture::Changed {
                jpeg,
                hash,
                width,
                height,
            })
        }
    }
}

/// `Err(None)` when the script ran out of time.
async fn run_in(
    view: &Tab,
    body: &str,
    world: World,
    limit: Duration,
) -> Result<String, Option<String>> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let body = body.to_owned();
    view.run(move |webview| {
        call_async(
            webview,
            &body,
            world,
            Box::new(move |result| {
                let _ = sender.send(result);
            }),
        );
    });
    let mut receiver = receiver;
    match tokio::time::timeout(SLOW_ANSWER.min(limit), &mut receiver).await {
        Ok(Ok(result)) => return result.map_err(Some),
        Ok(Err(_)) => return Err(Some("the tab went away".into())),
        Err(_) => {
            // Nudges WebKit into checking whether the tab's page still answers.
            let _ = on_tab(view, input::probe_responsiveness).await;
        }
    }
    match tokio::time::timeout(limit.saturating_sub(SLOW_ANSWER), receiver).await {
        Ok(Ok(result)) => result.map_err(Some),
        Ok(Err(_)) => Err(Some("the tab went away".into())),
        Err(_) => Err(None),
    }
}
