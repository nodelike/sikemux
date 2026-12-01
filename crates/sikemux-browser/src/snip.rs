//! Snip mode: the person drags a box or clicks an element on an agent's page, and what it covers
//! comes back as a picture with the page's address and the elements under it, for the agent's chat.

use std::time::Duration;

use serde_json::{json, Value};

use crate::manager::BrowserManager;
use crate::tools::{active, call, screenshot, wait_page_helper};

/// How long one wait for a box lasts before the next takes over.
const WAIT: Duration = Duration::from_secs(60);

/// A region or clicked element the person snipped on a page.
pub struct Snip {
    pub jpeg: Vec<u8>,
    /// Where the box sat in the page's viewport, the page's address and title, and the
    /// elements mostly inside it, or the one holding it, as the page described them.
    pub page: Value,
}

impl Snip {
    /// The box in the viewport, which the next wait flashes once the picture is taken.
    pub fn area(&self) -> Value {
        let side = |key: &str| self.page.get(key).cloned().unwrap_or_default();
        json!({
            "left": side("left"),
            "top": side("top"),
            "width": side("width"),
            "height": side("height"),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnipMode {
    Snip,
    Pin,
    Edit,
}

impl SnipMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SnipMode::Snip => "snip",
            SnipMode::Pin => "pin",
            SnipMode::Edit => "edit",
        }
    }
}

pub enum Snipped {
    /// The person dragged a box or clicked an element on tab `tab_id`; `page` is what the page said of it.
    Boxed { tab_id: String, page: Value },
    /// The person clicked an element in pin mode on tab `tab_id` and chose immediate send.
    Pinned { tab_id: String, pin: Value },
    /// The person added a numbered draft pin to the review batch without sending yet.
    DraftPinned { tab_id: String, pin: Value },
    /// The person picked an element to attach as a chip in the chat composer.
    ElementPicked { tab_id: String, element: Value },
    /// The person made a direct lightweight DOM edit (inline text or hide) on the preview.
    DomEdited { tab_id: String, edit: Value },
    /// The person pressed Escape on the page.
    Ended,
    /// The wait ran out, or another took it over.
    Nothing,
}

/// Puts the agent's shown page in `mode` (`snip`, `pin`, or `edit`), drawn in `accent` (`#rrggbb`),
/// and waits for the person's next interaction, flashing `taken`, the box taken last, first.
pub async fn wait(
    manager: &BrowserManager,
    agent_id: &str,
    mode: SnipMode,
    taken: Option<&Value>,
    accent: &str,
) -> Result<Snipped, String> {
    let (tab_id, view) = active(manager, agent_id)?;
    let mode_arg = Value::from(mode.as_str());
    let taken = taken.map_or_else(|| "null".to_owned(), Value::to_string);
    let accent = Value::from(accent);
    let expr =
        format!("JSON.stringify(await window.__sikemux.snip({mode_arg}, {taken}, {accent}))");
    let Some(answer) = wait_page_helper(&view, &expr, WAIT).await? else {
        return Ok(Snipped::Nothing);
    };
    let page: Value = serde_json::from_str(&answer)
        .map_err(|_| "the page returned an unreadable answer".to_string())?;
    if page.is_null() {
        return Ok(Snipped::Nothing);
    }
    if page.get("ended").and_then(Value::as_bool) == Some(true) {
        return Ok(Snipped::Ended);
    }
    if let Some(pin) = page.get("pin").filter(|pin| pin.is_object()) {
        return Ok(Snipped::Pinned {
            tab_id,
            pin: pin.clone(),
        });
    }
    if let Some(pin) = page.get("draftPin").filter(|pin| pin.is_object()) {
        return Ok(Snipped::DraftPinned {
            tab_id,
            pin: pin.clone(),
        });
    }
    if let Some(element) = page.get("element").filter(|el| el.is_object()) {
        return Ok(Snipped::ElementPicked {
            tab_id,
            element: element.clone(),
        });
    }
    if let Some(edit) = page.get("domEdit").filter(|ed| ed.is_object()) {
        return Ok(Snipped::DomEdited {
            tab_id,
            edit: edit.clone(),
        });
    }
    Ok(Snipped::Boxed { tab_id, page })
}

/// Restores all temporary direct DOM edits made on the active tab.
pub async fn reset_edits(manager: &BrowserManager, agent_id: &str) {
    if let Ok((_, view)) = active(manager, agent_id) {
        let _ = call(&view, "resetEdits", &[]).await;
    }
}

/// The picture of a box [`wait`] brought back.
pub async fn take(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: String,
    page: Value,
) -> Result<Snip, String> {
    let view = manager
        .loaded_view(agent_id, &tab_id)
        .ok_or("the tab closed before its picture was taken")?;
    let side = |key: &str| page.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let area = (side("left"), side("top"), side("width"), side("height"));
    let jpeg = screenshot(&view, None, Some(area)).await?;
    Ok(Snip { jpeg, page })
}

/// Takes tab `tab_id` out of snip mode.
pub async fn stop(manager: &BrowserManager, agent_id: &str, tab_id: &str) {
    if let Some(view) = manager.loaded_view(agent_id, tab_id) {
        let _ = call(&view, "snip", &[json!(false)]).await;
    }
}
