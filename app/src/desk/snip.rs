//! Snip mode on a desk's pages: each box dragged or element clicked on the page in front goes to
//! the project's front chat as a picture at its draft's caret, with what the page holds there.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{Context, Window};
use serde_json::Value;
use sikemux_browser::snip::{self, Snip, SnipMode, Snipped};
use sikemux_browser::BrowserManager;
use tokio::sync::{mpsc, Notify};

use super::{Desks, Heard};
use crate::chat::{Made, SNIP_NAME};
use crate::theme::Tokens;
use crate::toast;
use crate::workbench::Workbench;

/// How long a desk in snip mode waits before trying its page again after the page could not
/// take a box, as while it loads.
const RETRY: Duration = Duration::from_secs(1);

/// One desk's active review overlay mode (snip, pin, or direct edit), which ends when dropped.
pub(crate) struct Snipper {
    mode: SnipMode,
    on: Arc<AtomicBool>,
    poke: Arc<Notify>,
}

impl Drop for Snipper {
    fn drop(&mut self) {
        self.on.store(false, Ordering::Relaxed);
        self.poke.notify_one();
    }
}

impl Desks {
    pub(crate) fn snip_mode(&self, agent: &str) -> Option<SnipMode> {
        self.snips.get(agent).map(|snipper| snipper.mode)
    }

    pub(crate) fn snipping(&self, agent: &str) -> bool {
        self.snip_mode(agent) == Some(SnipMode::Snip)
    }

    pub(crate) fn pinning(&self, agent: &str) -> bool {
        self.snip_mode(agent) == Some(SnipMode::Pin)
    }

    pub(crate) fn editing(&self, agent: &str) -> bool {
        self.snip_mode(agent) == Some(SnipMode::Edit)
    }

    pub(crate) fn stop_review_mode(&mut self, agent: &str, cx: &mut Context<Self>) {
        if self.snips.remove(agent).is_some() {
            cx.notify();
        }
    }

    fn toggle_review_mode(&mut self, agent: &str, mode: SnipMode, cx: &mut Context<Self>) {
        let same = self.snip_mode(agent) == Some(mode);
        self.snips.remove(agent);
        if !same {
            let Some(engine) = self.engine.clone() else {
                cx.notify();
                return;
            };
            let snipper = Snipper {
                mode,
                on: Arc::new(AtomicBool::new(true)),
                poke: Arc::new(Notify::new()),
            };
            let accent = Tokens::get(cx).accent.to_rgb();
            let accent = format!(
                "#{:02x}{:02x}{:02x}",
                (accent.r * 255.).round() as u8,
                (accent.g * 255.).round() as u8,
                (accent.b * 255.).round() as u8
            );
            super::spawn(waiting(
                engine,
                agent.to_owned(),
                mode,
                accent,
                snipper.on.clone(),
                snipper.poke.clone(),
                self.told.clone(),
            ));
            self.snips.insert(agent.to_owned(), snipper);
        }
        cx.notify();
    }

    /// Has each desk in snip mode put its page in front back in it, after its tabs changed.
    pub(crate) fn rearm_snips(&self) {
        for snipper in self.snips.values() {
            snipper.poke.notify_one();
        }
    }
}

/// Keeps the page in front of `agent`'s desk waiting for review actions while `on`.
async fn waiting(
    engine: Arc<BrowserManager>,
    agent: String,
    mode: SnipMode,
    accent: String,
    on: Arc<AtomicBool>,
    poke: Arc<Notify>,
    told: mpsc::UnboundedSender<Heard>,
) {
    let mut armed: Option<String> = None;
    let mut taken: Option<Value> = None;
    while on.load(Ordering::Relaxed) {
        let shown = engine
            .snapshot(&agent)
            .ok()
            .and_then(|strip| strip.active_tab_id);
        if let Some(left) = armed.take().filter(|tab| Some(tab) != shown.as_ref()) {
            snip::stop(&engine, &agent, &left).await;
            taken = None;
        }
        armed = shown;
        let flash = taken.take();
        let waited = tokio::select! {
            waited = snip::wait(&engine, &agent, mode, flash.as_ref(), &accent) => Some(waited),
            () = poke.notified() => None,
        };
        match waited {
            Some(Ok(Snipped::Boxed { tab_id, page })) => {
                if let Ok(snip) = snip::take(&engine, &agent, tab_id, page).await {
                    taken = Some(snip.area());
                    let _ = told.send(Heard::Snipped(snip));
                }
            }
            Some(Ok(Snipped::Pinned { tab_id, pin })) => {
                let _ = told.send(Heard::Pinned(agent.clone(), tab_id, pin));
            }
            Some(Ok(Snipped::DraftPinned { tab_id, pin })) => {
                let _ = told.send(Heard::DraftPinned(agent.clone(), tab_id, pin));
            }
            Some(Ok(Snipped::ElementPicked { tab_id, element })) => {
                let _ = told.send(Heard::ElementPicked(agent.clone(), tab_id, element));
            }
            Some(Ok(Snipped::DomEdited { tab_id, edit })) => {
                let _ = told.send(Heard::DomEdited(agent.clone(), tab_id, edit));
            }
            Some(Ok(Snipped::Ended)) => {
                let _ = told.send(Heard::SnipEnded(agent));
                return;
            }
            Some(Ok(Snipped::Nothing)) | None => {}
            Some(Err(_)) => {
                let _ = tokio::time::timeout(RETRY, poke.notified()).await;
            }
        }
    }
    if let Some(tab) = armed {
        snip::stop(&engine, &agent, &tab).await;
    }
}

impl Workbench {
    pub(crate) fn toggle_snip(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.desks.update(cx, |desks, cx| {
            desks.toggle_review_mode(agent, SnipMode::Snip, cx)
        });
        self.parts.redraw_stage(cx);
    }

    pub(crate) fn toggle_pin_mode(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.desks.update(cx, |desks, cx| {
            desks.toggle_review_mode(agent, SnipMode::Pin, cx)
        });
        self.parts.redraw_stage(cx);
    }

    pub(crate) fn toggle_edit_mode(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.desks.update(cx, |desks, cx| {
            desks.toggle_review_mode(agent, SnipMode::Edit, cx)
        });
        self.parts.redraw_stage(cx);
    }

    /// Snip mode on the front agent's pages, on or off.
    pub fn toggle_front_snip(&mut self, cx: &mut Context<Self>) {
        match self.front_pages(cx) {
            Some(agent) => self.toggle_snip(&agent, cx),
            None => self.notify(toast::info(t!("Open a page on the desk to snip it")), cx),
        }
    }

    pub(crate) fn snip_ended(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.desks.update(cx, |desks, cx| {
            desks.snips.remove(agent);
            cx.notify();
        });
    }

    /// Hands a box the person took to the project's front chat, starting one when none is open.
    pub(crate) fn snipped(&mut self, snip: Snip, window: &mut Window, cx: &mut Context<Self>) {
        let page = snip.page;
        let made = Made {
            name: format!(
                "{SNIP_NAME}{}.jpg",
                chrono::Local::now().format("%Y%m%d-%H%M%S%3f")
            ),
            mime: "image/jpeg",
            bytes: snip.jpeg,
            about: Box::new(move |path| about(path, &page)),
        };
        self.hand_to_front_chat(made, "snips", window, cx);
    }
}

/// What the agent alone is told about the snip kept at `path`, as a title and text: the page it
/// came from, where the box sat, and the elements in it.
fn about(path: &Path, page: &Value) -> (String, String) {
    let file = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let text_of = |key: &str| page[key].as_str().unwrap_or_default();
    let number = |value: Option<&Value>| value.and_then(Value::as_f64).unwrap_or(0.0).round();
    let mut text = format!(
        "{file} is the part of {} (\"{}\") I boxed: {} × {} at {}, {} in its {} × {} view.",
        text_of("url"),
        text_of("title"),
        number(page.get("width")),
        number(page.get("height")),
        number(page.get("left")),
        number(page.get("top")),
        number(page.pointer("/viewport/width")),
        number(page.pointer("/viewport/height")),
    );
    let element = |text: &mut String, element: &Value| {
        let field = |key: &str| element[key].as_str().unwrap_or_default();
        text.push_str(&format!(
            "\n- <{}> `{}` \"{}\"\n  {}",
            field("tag"),
            field("selector"),
            field("text"),
            field("html")
        ));
    };
    if let Some(elements) = page["elements"].as_array() {
        text.push_str("\n\nElements in the box:");
        for each in elements {
            element(&mut text, each);
        }
        if let Some(more) = page["more"].as_u64() {
            text.push_str(&format!("\n- and {more} more"));
        }
    } else if page["holder"].is_object() {
        text.push_str("\n\nThe element holding the box:");
        element(&mut text, &page["holder"]);
    }
    (format!("Snip {file}"), text)
}
