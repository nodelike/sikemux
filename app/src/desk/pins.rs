//! Pins on a desk's pages: a click in snip mode puts a note on one spot, which goes to the
//! desk's agent and stays on the page, drawn by the page itself, until the agent answers it.
//! Pictures of the spot come only from the person's own tab while it shows the page, or for a
//! page this machine serves, from a private view off screen that sees nothing signed in.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use base64::Engine as _;
use gpui_kit::{App, Context, Hsla, Window};
use serde_json::{json, Value};
use sikemux_base::pages::page_id_of;
use sikemux_browser::pins::{self, PinAnswer};
use sikemux_browser::snip;
use sikemux_browser::{BrowserManager, BrowserTab};
use sikemux_calls::call;
use sikemux_view::chat::ELEMENT_URI;
use sikemux_view::pins::{
    Pin, PinAfterParams, PinBy, PinDomEdit, PinNoteParams, PinParams, PinPictureParams, PinState,
    PlacePinParams, PlacePinsParams,
};
use sikemux_wire::protocol::ChatContext;
use tokio::sync::mpsc;

use super::{Desks, Heard};
use crate::theme::Tokens;
use crate::toast;
use crate::workbench::Workbench;

/// How many pictures are kept as data beyond those a page in front shows; the least recently
/// used go first. A picture a page in front shows is never let go, or the two would take turns
/// pushing each other out.
const KEPT_PICTURES: usize = 16;

/// How long a picture the core did not give waits before it is asked for again.
const ASK_AGAIN: std::time::Duration = std::time::Duration::from_secs(30);

/// A numbered draft pin queued in a review batch before sending to the agent.
#[derive(Clone, Debug)]
pub(crate) struct DraftPin {
    pub(crate) id: String,
    pub(crate) url: String,
    pub(crate) title: String,
    pub(crate) artifact_group: Option<(String, String)>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) label: String,
    pub(crate) selector: String,
    pub(crate) html: String,
    pub(crate) note: String,
    pub(crate) before: Option<String>,
}

/// A lightweight direct DOM edit queued for handoff.
#[derive(Clone, Debug)]
pub(crate) struct DraftEdit {
    pub(crate) url: String,
    pub(crate) title: String,
    pub(crate) artifact_group: Option<(String, String)>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) edit: PinDomEdit,
}

/// What the desks keep of the pins they draw.
#[derive(Default)]
pub(crate) struct PinsShown {
    /// What each agent's page in front was last told, so a page is told again only on a change.
    told: HashMap<String, String>,
    /// The desks waiting for the person to answer a pin in the page, each ended by its flag.
    waits: HashMap<String, Arc<AtomicBool>>,
    /// Answered pins whose after picture is being taken.
    taking: HashSet<String>,
    pictures: Pictures,
    /// Queued multi-pin review drafts per agent desk.
    drafts: HashMap<String, Vec<DraftPin>>,
    /// Queued direct DOM edits per agent desk.
    edits: HashMap<String, Vec<DraftEdit>>,
}

impl PinsShown {
    pub(crate) fn forget(&mut self, agent: &str) {
        self.told.remove(agent);
        self.drafts.remove(agent);
        self.edits.remove(agent);
        if let Some(on) = self.waits.remove(agent) {
            on.store(false, Ordering::Relaxed);
        }
    }
}

impl Desks {
    pub(crate) fn draft_pin_count(&self, agent: &str) -> usize {
        self.pins_shown.drafts.get(agent).map_or(0, Vec::len)
    }

    pub(crate) fn draft_edit_count(&self, agent: &str) -> usize {
        self.pins_shown.edits.get(agent).map_or(0, Vec::len)
    }
}

#[derive(Default)]
struct Pictures {
    data: HashMap<String, String>,
    order: VecDeque<String>,
    fetching: HashSet<String>,
    /// Pictures the core did not give, and when: each is asked for again after [`ASK_AGAIN`],
    /// so one lost to a dropped connection comes back once it is up.
    missing: HashMap<String, std::time::Instant>,
}

impl Pictures {
    fn get(&mut self, id: &str) -> Option<String> {
        let data = self.data.get(id).cloned()?;
        self.order.retain(|kept| kept != id);
        self.order.push_back(id.to_owned());
        Some(data)
    }

    fn keep(&mut self, id: String, data: String) {
        self.fetching.remove(&id);
        self.missing.remove(&id);
        self.order.retain(|kept| kept != &id);
        self.order.push_back(id.clone());
        self.data.insert(id, data);
    }

    /// Lets go of the least recently used pictures past the bound, keeping every one in `shown`.
    fn trim(&mut self, shown: &HashSet<String>) {
        let mut spare = self.order.len().saturating_sub(shown.len() + KEPT_PICTURES);
        let data = &mut self.data;
        self.order.retain(|id| {
            let drop = spare > 0 && !shown.contains(id);
            if drop {
                spare -= 1;
                data.remove(id);
            }
            !drop
        });
    }

    fn forget(&mut self, id: &str) {
        self.data.remove(id);
        self.order.retain(|kept| kept != id);
    }
}

/// The page a pin belongs to: its address without the query or the fragment.
fn page_of(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

/// Resolves the canonical `(agent_id, title)` artifact group of `tab`, if it shows an artifact.
fn artifact_group_of(bench: &Workbench, tab: &BrowserTab) -> Option<(String, String)> {
    if let Some(group) = tab
        .artifact_group
        .as_ref()
        .filter(|(agent, title)| !agent.is_empty() && !title.is_empty())
    {
        return Some(group.clone());
    }
    let id = page_id_of(tab.local_file.as_deref()?)?;
    let page = bench.pages.page(id)?;
    (!page.agent_id.is_empty() && !page.title.is_empty())
        .then(|| (page.agent_id.clone(), page.title.clone()))
}

fn matches_tab(
    pin_group: &Option<(String, String)>,
    pin_url: &str,
    front_group: &Option<(String, String)>,
    front_url: &str,
) -> bool {
    if let (Some(a), Some(b)) = (pin_group, front_group) {
        if a == b {
            return true;
        }
    }
    page_of(pin_url) == page_of(front_url)
}

/// What decides how a pin is drawn, so a page is told again only when one of these moves.
fn key_of(pin: &Pin, pictures: &Pictures) -> String {
    let has = |id: &Option<String>| id.as_ref().is_some_and(|id| pictures.data.contains_key(id));
    format!(
        "{}:{:?}:{}:{}:{}:{}:{}:{}:{}",
        pin.id,
        pin.state,
        pin.reopened,
        pin.working,
        pin.stopped,
        pin.since,
        pin.notes.len(),
        has(&pin.before),
        has(&pin.after),
    )
}

/// One page's pin as the page draws it.
fn drawn(pin: &Pin, pictures: &mut Pictures) -> Value {
    let who = pin
        .agent_name
        .as_ref()
        .map_or_else(|| t!("The agent").to_owned(), |name| format!("@{name}"));
    let notes: Vec<Value> = (pin.notes.iter())
        .map(|note| {
            let by = match note.by {
                PinBy::Agent => "agent",
                _ => "person",
            };
            json!({ "by": by, "words": note.words })
        })
        .collect();
    let answered = pin.state == PinState::Answered;
    let mut data = |id: &Option<String>| answered.then(|| pictures.get(id.as_deref()?)).flatten();
    json!({
        "id": pin.id,
        "label": pin.label,
        "selector": pin.selector,
        "state": if answered { "answered" } else { "open" },
        "reopened": pin.reopened,
        "working": pin.working,
        "stopped": pin.stopped,
        "since": pin.since,
        "who": who,
        "notes": notes,
        "beforeData": data(&pin.before),
        "afterData": data(&pin.after),
    })
}

fn hex(color: Hsla) -> String {
    let rgb = color.to_rgb();
    let channel = |value: f32| (value * 255.).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(rgb.r),
        channel(rgb.g),
        channel(rgb.b)
    )
}

fn encoded(jpeg: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(jpeg)
}

/// Hears the person answer pins on the page in front of `agent`'s desk while `on`.
async fn waiting(
    engine: Arc<BrowserManager>,
    agent: String,
    on: Arc<AtomicBool>,
    told: mpsc::UnboundedSender<Heard>,
) {
    while on.load(Ordering::Relaxed) {
        match pins::wait(&engine, &agent).await {
            Ok(PinAnswer::Nothing) => {}
            Ok(answer) => {
                let _ = told.send(Heard::PinAnswered(answer));
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
        }
    }
}

impl Workbench {
    /// Draws each desk's pins over its page in front, fetching the pictures an answered pin
    /// shows, and takes the after picture of an answered pin its page in front shows.
    pub(crate) fn show_pins(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let Some(view) = self.this_view() else {
            return;
        };
        let has_drafts = self
            .desks
            .read(cx)
            .pins_shown
            .drafts
            .values()
            .any(|list| !list.is_empty());
        if view.pins.is_empty() && !has_drafts && self.desks.read(cx).pins_shown.told.is_empty() {
            return;
        }
        let pins: Vec<Pin> = view.pins.clone();
        let t = Tokens::get(cx).clone();
        for pin in pins.iter().filter(|pin| {
            pin.state == PinState::Answered && pin.after.is_none() && pin.after_private
        }) {
            self.take_after_privately(pin, &engine, cx);
        }
        let fronts: Vec<(String, Option<BrowserTab>)> = (self.desks.read(cx).strips.iter())
            .map(|(agent, strip)| {
                (
                    agent.clone(),
                    strip.tabs.iter().find(|tab| tab.active).cloned(),
                )
            })
            .collect();
        let mut in_sight = HashSet::new();
        for (agent, front) in fronts {
            let Some(front) = front.filter(|front| !front.loading) else {
                self.desks
                    .update(cx, |desks, _| desks.pins_shown.told.remove(&agent));
                continue;
            };
            let front_group = artifact_group_of(self, &front);
            let to = self
                .agent_by_id(&agent)
                .and_then(|row| row.handle().map(|name| format!("@{name}")));
            let mine: Vec<&Pin> = (pins.iter())
                .filter(|pin| {
                    pin.agent_id == agent
                        && matches_tab(&pin.artifact_group, &pin.url, &front_group, &front.url)
                })
                .collect();
            let wanted: Vec<String> = (mine.iter())
                .filter(|pin| pin.state == PinState::Answered)
                .flat_map(|pin| pin.before.iter().chain(&pin.after).cloned())
                .collect();
            for id in wanted {
                in_sight.insert(id.clone());
                self.fetch_pin_picture(id, cx);
            }
            let (told, has_any_pins) = self.desks.update(cx, |desks, _| {
                let shown = &mut desks.pins_shown;
                let draft_mine: Vec<(usize, &DraftPin)> = shown
                    .drafts
                    .get(&agent)
                    .into_iter()
                    .flatten()
                    .filter(|draft| {
                        matches_tab(&draft.artifact_group, &draft.url, &front_group, &front.url)
                    })
                    .enumerate()
                    .map(|(idx, draft)| (idx + 1, draft))
                    .collect();
                let has_any = !mine.is_empty() || !draft_mine.is_empty();
                let mut key = format!(
                    "{}|{}|{front_group:?}|{to:?}",
                    front.id,
                    page_of(&front.url)
                );
                for pin in &mine {
                    key.push('|');
                    key.push_str(&key_of(pin, &shown.pictures));
                }
                for (num, draft) in &draft_mine {
                    key.push_str(&format!(
                        "|d:{num}:{}:{}:{}",
                        draft.id, draft.selector, draft.note
                    ));
                }
                if shown.told.get(&agent) == Some(&key) {
                    return (None, has_any);
                }
                shown.told.insert(agent.clone(), key);
                let draft_values: Vec<Value> = draft_mine
                    .iter()
                    .map(|(num, draft)| {
                        json!({
                            "id": draft.id,
                            "number": num,
                            "selector": draft.selector,
                            "label": draft.label,
                            "note": draft.note,
                        })
                    })
                    .collect();
                let list: Vec<Value> = (mine.iter())
                    .map(|pin| drawn(pin, &mut shown.pictures))
                    .collect();
                let look = pins::look(
                    &hex(t.accent),
                    &hex(t.surface_overlay),
                    &hex(t.text_primary),
                    &hex(t.text_tertiary),
                    &hex(t.border),
                    to.as_deref(),
                );
                (
                    Some((Value::Array(list), look, Value::Array(draft_values))),
                    has_any,
                )
            });
            if let Some((list, look, drafts)) = told {
                let (engine, agent) = (engine.clone(), agent.clone());
                super::spawn(async move {
                    let _ = pins::show(&engine, &agent, &list, &look, &drafts).await;
                });
            }
            self.keep_pin_wait(&agent, has_any_pins, &engine, cx);
            for pin in mine.iter().filter(|pin| {
                pin.state == PinState::Answered && pin.after.is_none() && pin.after_by_hand
            }) {
                self.take_after_by_hand(pin, &engine, cx);
            }
        }
        self.desks
            .update(cx, |desks, _| desks.pins_shown.pictures.trim(&in_sight));
    }

    /// Asks the core for picture `id`, off the window's thread, unless it is kept or on its way.
    fn fetch_pin_picture(&mut self, id: String, cx: &mut Context<Self>) {
        let wanted = self.desks.update(cx, |desks, _| {
            let pictures = &mut desks.pins_shown.pictures;
            !pictures.data.contains_key(&id)
                && pictures
                    .missing
                    .get(&id)
                    .is_none_or(|at| at.elapsed() >= ASK_AGAIN)
                && pictures.fetching.insert(id.clone())
        });
        if !wanted {
            return;
        }
        let fetched = crate::core::Target::here(&self.asks)
            .request_typed::<call::PinPicture>(PinPictureParams { id: id.clone() });
        cx.spawn(async move |bench, cx| {
            let fetched = fetched.await;
            bench
                .update(cx, |bench, cx| {
                    bench.desks.update(cx, |desks, _| {
                        let pictures = &mut desks.pins_shown.pictures;
                        match fetched {
                            Ok(picture) => pictures.keep(
                                id,
                                format!("data:{};base64,{}", picture.mime_type, picture.data),
                            ),
                            Err(_) => {
                                pictures.fetching.remove(&id);
                                pictures.missing.insert(id, std::time::Instant::now());
                            }
                        }
                    });
                    bench.show_pins(cx);
                })
                .ok();
        })
        .detach();
    }

    fn keep_pin_wait(
        &mut self,
        agent: &str,
        wanted: bool,
        engine: &Arc<BrowserManager>,
        cx: &mut Context<Self>,
    ) {
        self.desks.update(cx, |desks, _| {
            let running = desks.pins_shown.waits.contains_key(agent);
            match (wanted, running) {
                (true, false) => {
                    let on = Arc::new(AtomicBool::new(true));
                    super::spawn(waiting(
                        engine.clone(),
                        agent.to_owned(),
                        on.clone(),
                        desks.told.clone(),
                    ));
                    desks.pins_shown.waits.insert(agent.to_owned(), on);
                }
                (false, true) => {
                    if let Some(on) = desks.pins_shown.waits.remove(agent) {
                        on.store(false, Ordering::Relaxed);
                    }
                }
                _ => {}
            }
        });
    }

    /// The after picture of a page this machine serves, from the private view off screen. When
    /// it cannot be had there, the core is told, and the person's own tab takes it later.
    fn take_after_privately(
        &mut self,
        pin: &Pin,
        engine: &Arc<BrowserManager>,
        cx: &mut Context<Self>,
    ) {
        let fresh = self.desks.update(cx, |desks, _| {
            desks.pins_shown.taking.insert(pin.id.clone())
        });
        if !fresh {
            return;
        }
        let Ok(fixed) = sikemux_browser::viewport::Viewport::sized(pin.width, pin.height) else {
            return;
        };
        let (engine, agent, url, selector) = (
            engine.clone(),
            pin.agent_id.clone(),
            pin.url.clone(),
            pin.selector.clone(),
        );
        let target = crate::core::Target::here(&self.asks);
        let id = pin.id.clone();
        super::spawn(async move {
            let taken = engine
                .private_picture_of(&agent, &url, fixed, &selector)
                .await
                .ok();
            target.call_typed::<call::PinAfter>(PinAfterParams {
                id,
                after: taken.map(|jpeg| encoded(&jpeg)),
            });
        });
    }

    /// The after picture from the person's own tab, which shows the pin's page now, when the
    /// element is in sight there.
    fn take_after_by_hand(
        &mut self,
        pin: &Pin,
        engine: &Arc<BrowserManager>,
        cx: &mut Context<Self>,
    ) {
        let hand = format!("hand:{}", pin.id);
        let fresh = self
            .desks
            .update(cx, |desks, _| desks.pins_shown.taking.insert(hand.clone()));
        if !fresh {
            return;
        }
        let (engine, id, agent, selector) = (
            engine.clone(),
            pin.id.clone(),
            pin.agent_id.clone(),
            pin.selector.clone(),
        );
        let target = crate::core::Target::here(&self.asks);
        cx.spawn(async move |bench, cx| {
            let taken = super::run(async move { pins::snapshot(&engine, &agent, &selector).await })
                .await
                .and_then(Result::ok)
                .flatten();
            match taken {
                Some(jpeg) => target.call_typed::<call::PinAfter>(PinAfterParams {
                    id,
                    after: Some(encoded(&jpeg)),
                }),
                None => {
                    bench
                        .update(cx, |bench, cx| {
                            bench
                                .desks
                                .update(cx, |desks, _| desks.pins_shown.taking.remove(&hand))
                        })
                        .ok();
                }
            }
        })
        .detach();
    }

    fn active_artifact_group(
        &self,
        agent: &str,
        tab_id: &str,
        cx: &App,
    ) -> Option<(String, String)> {
        let desks = self.desks.read(cx);
        let tab = desks
            .live_tab(agent, tab_id)
            .or_else(|| desks.displayed_page(agent).map(|p| p.tab()))?;
        artifact_group_of(self, tab)
    }

    /// Adds a numbered draft pin to `agent`'s review batch without immediately firing a turn.
    pub(crate) fn draft_pinned(
        &mut self,
        agent: &str,
        tab_id: String,
        pin: Value,
        cx: &mut Context<Self>,
    ) {
        let text = |key: &str| {
            (pin.get(key).and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned()
        };
        let size = |key: &str| {
            (pin.get("viewport").and_then(|viewport| viewport.get(key)))
                .and_then(Value::as_f64)
                .unwrap_or(0.)
                .round() as u32
        };
        let note = text("note");
        if note.trim().is_empty() {
            return;
        }
        let artifact_group = self.active_artifact_group(agent, &tab_id, cx);
        let id = format!("draft-{}", uuid::Uuid::new_v4().simple());
        let draft = DraftPin {
            id: id.clone(),
            url: text("url"),
            title: text("page"),
            artifact_group,
            width: size("width"),
            height: size("height"),
            label: text("label"),
            selector: text("selector"),
            html: text("html"),
            note,
            before: None,
        };
        let count = self.desks.update(cx, |desks, cx| {
            let list = desks.pins_shown.drafts.entry(agent.to_owned()).or_default();
            list.push(draft);
            let len = list.len();
            cx.notify();
            len
        });
        self.show_pins(cx);
        self.parts.redraw_stage(cx);
        self.notify(
            toast::info(t!(
                "Added pin #{count} — click Send when ready",
                count = count
            )),
            cx,
        );
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            let (owner, area) = (
                agent.to_owned(),
                pin.get("rect").cloned().unwrap_or_default(),
            );
            cx.spawn(async move |bench, cx| {
                let spot_owner = owner.clone();
                let taken = super::run(async move {
                    pins::spot(&engine, &spot_owner, tab_id, &area).await.ok()
                })
                .await
                .flatten()
                .map(|jpeg| encoded(&jpeg));
                if let Some(before) = taken {
                    let _ = bench.update(cx, |bench, cx| {
                        bench.desks.update(cx, |desks, _| {
                            if let Some(list) = desks.pins_shown.drafts.get_mut(&owner) {
                                if let Some(item) = list.iter_mut().find(|item| item.id == id) {
                                    item.before = Some(before);
                                }
                            }
                        });
                    });
                }
            })
            .detach();
        }
    }

    /// Records a lightweight direct DOM edit (inline text or hide) on `agent`'s active preview.
    pub(crate) fn dom_edited(
        &mut self,
        agent: &str,
        tab_id: String,
        edit: Value,
        cx: &mut Context<Self>,
    ) {
        let text = |key: &str| {
            (edit.get(key).and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned()
        };
        let size = |key: &str| {
            (edit.get("viewport").and_then(|viewport| viewport.get(key)))
                .and_then(Value::as_f64)
                .unwrap_or(0.)
                .round() as u32
        };
        let kind = text("kind");
        let selector = text("selector");
        if kind.is_empty() || selector.is_empty() {
            return;
        }
        let label = text("label");
        let artifact_group = self.active_artifact_group(agent, &tab_id, cx);
        let entry = DraftEdit {
            url: text("url"),
            title: text("page"),
            artifact_group,
            width: size("width"),
            height: size("height"),
            edit: PinDomEdit {
                kind: kind.clone(),
                selector: selector.clone(),
                label: label.clone(),
                before: text("before"),
                after: text("after"),
                html: text("html"),
            },
        };
        let count = self.desks.update(cx, |desks, cx| {
            let list = desks.pins_shown.edits.entry(agent.to_owned()).or_default();
            if let Some(existing) = list
                .iter_mut()
                .find(|item| item.edit.selector == selector && item.edit.kind == kind)
            {
                existing.edit.after = entry.edit.after;
                existing.edit.html = entry.edit.html;
            } else {
                list.push(entry);
            }
            let len = list.len();
            cx.notify();
            len
        });
        self.parts.redraw_stage(cx);
        let what = if kind == "hide" {
            t!(
                "Hid {label} ({count} pending)",
                label = label,
                count = count
            )
        } else {
            t!(
                "Edited {label} ({count} pending)",
                label = label,
                count = count
            )
        };
        self.notify(toast::info(what), cx);
    }

    /// Attaches a picked artifact/page DOM element as a crisp chip in the agent's composer.
    pub(crate) fn element_picked(
        &mut self,
        agent: &str,
        _tab_id: String,
        element: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = |key: &str| {
            (element.get(key).and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned()
        };
        let num = |pointer: &str| {
            element
                .pointer(pointer)
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .round() as i64
        };
        let tag = text("tag");
        let label = text("label");
        let snippet = text("text");
        let selector = text("selector");
        let html = text("html");
        let page = text("page");
        let url = text("url");
        let title_label = if !label.is_empty() && label != tag {
            format!("<{tag}> {label}")
        } else if !snippet.is_empty() {
            format!("<{tag}> {snippet}")
        } else if !selector.is_empty() {
            selector.clone()
        } else {
            format!("<{tag}>")
        };
        let detail = format!(
            "Attached element from \"{page}\" ({url}):\n\
             - Tag: <{tag}>\n\
             - Label: {label}\n\
             - Text: {snippet}\n\
             - Selector: `{selector}`\n\
             - Box: {}×{} at {},{} in {}×{} viewport\n\
             - Markup: {html}",
            num("/rect/width"),
            num("/rect/height"),
            num("/rect/left"),
            num("/rect/top"),
            num("/viewport/width"),
            num("/viewport/height"),
        );
        let context = ChatContext {
            uri: format!("{ELEMENT_URI}{}", uuid::Uuid::new_v4().simple()),
            title: title_label.clone(),
            text: detail,
        };
        self.attach_context(agent, context, window, cx);
        let to = self
            .agent_by_id(agent)
            .and_then(|row| row.handle().map(|name| format!("@{name}")))
            .unwrap_or_else(|| t!("the agent").to_owned());
        self.notify(
            toast::success(t!("Attached {el} to {to}", el = title_label, to = to)),
            cx,
        );
    }

    /// Sends all queued draft pins and/or direct DOM edits for `agent` in one unified turn.
    pub(crate) fn send_review_batch(&mut self, agent: &str, cx: &mut Context<Self>) {
        let (drafts, edits) = self.desks.update(cx, |desks, cx| {
            let drafts = desks.pins_shown.drafts.remove(agent).unwrap_or_default();
            let edits = desks.pins_shown.edits.remove(agent).unwrap_or_default();
            desks.stop_review_mode(agent, cx);
            cx.notify();
            (drafts, edits)
        });
        self.show_pins(cx);
        self.parts.redraw_stage(cx);
        if drafts.is_empty() && edits.is_empty() {
            return;
        }
        let pin_count = drafts.len();
        let edit_count = edits.len();
        let first_url = drafts
            .first()
            .map(|d| d.url.clone())
            .or_else(|| edits.first().map(|e| e.url.clone()))
            .unwrap_or_default();
        let first_title = drafts
            .first()
            .map(|d| d.title.clone())
            .or_else(|| edits.first().map(|e| e.title.clone()))
            .unwrap_or_default();
        let first_group = drafts
            .iter()
            .find_map(|d| d.artifact_group.clone())
            .or_else(|| edits.iter().find_map(|e| e.artifact_group.clone()));
        let first_width = drafts
            .first()
            .map(|d| d.width)
            .or_else(|| edits.first().map(|e| e.width))
            .unwrap_or(0);
        let first_height = drafts
            .first()
            .map(|d| d.height)
            .or_else(|| edits.first().map(|e| e.height))
            .unwrap_or(0);
        let pins: Vec<PlacePinParams> = drafts
            .into_iter()
            .map(|d| PlacePinParams {
                agent_id: agent.to_owned(),
                url: d.url,
                title: d.title,
                artifact_group: d.artifact_group,
                width: d.width,
                height: d.height,
                label: d.label,
                selector: d.selector,
                html: d.html,
                before: d.before,
                note: d.note,
            })
            .collect();
        let dom_edits: Vec<PinDomEdit> = edits.into_iter().map(|e| e.edit).collect();
        let params = PlacePinsParams {
            agent_id: agent.to_owned(),
            url: first_url,
            title: first_title,
            artifact_group: first_group,
            width: first_width,
            height: first_height,
            pins,
            edits: dom_edits,
        };
        let to = self
            .agent_by_id(agent)
            .and_then(|row| row.handle().map(|name| format!("@{name}")))
            .unwrap_or_else(|| t!("the agent").to_owned());
        let target = self.chat_target(agent);
        let bench = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let placed = target.request_typed::<call::PlacePins>(params).await;
            cx.update(|cx| {
                let note = match placed {
                    Ok(_) => match (pin_count, edit_count) {
                        (1, 0) => toast::success(t!("Pin sent to {to}", to = to)),
                        (p, 0) => toast::success(t!("Sent {p} pins to {to}", p = p, to = to)),
                        (0, e) => toast::success(t!("Sent {e} edits to {to}", e = e, to = to)),
                        (p, e) => toast::success(t!(
                            "Sent {p} pins and {e} edits to {to}",
                            p = p,
                            e = e,
                            to = to
                        )),
                    },
                    Err(error) => {
                        toast::error(t!("Review batch did not go: {error}", error = error))
                    }
                };
                toast::show(&bench, note, cx);
            })
        })
        .detach();
    }

    /// Discards queued draft pins and restores any temporary direct DOM edits on `agent`'s desk.
    pub(crate) fn clear_review_batch(&mut self, agent: &str, cx: &mut Context<Self>) {
        let had_edits = self.desks.update(cx, |desks, cx| {
            desks.pins_shown.drafts.remove(agent);
            let had_edits = desks
                .pins_shown
                .edits
                .remove(agent)
                .is_some_and(|list| !list.is_empty());
            cx.notify();
            had_edits
        });
        if had_edits {
            if let Some(engine) = self.desks.read(cx).engine.clone() {
                let owner = agent.to_owned();
                super::spawn(async move {
                    snip::reset_edits(&engine, &owner).await;
                });
            }
        }
        self.show_pins(cx);
        self.parts.redraw_stage(cx);
        self.notify(toast::info(t!("Cleared review draft")), cx);
    }

    /// The person clicked an element in snip/pin mode and chose immediate send: a picture of the
    /// spot is taken from their own tab, and the pin (plus any queued drafts/edits) goes in one turn.
    pub(crate) fn pinned(
        &mut self,
        agent: &str,
        tab_id: String,
        pin: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let text = |key: &str| {
            (pin.get(key).and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned()
        };
        let size = |key: &str| {
            (pin.get("viewport").and_then(|viewport| viewport.get(key)))
                .and_then(Value::as_f64)
                .unwrap_or(0.)
                .round() as u32
        };
        let artifact_group = self.active_artifact_group(agent, &tab_id, cx);
        let has_queued = self.desks.read(cx).draft_pin_count(agent) > 0
            || self.desks.read(cx).draft_edit_count(agent) > 0;
        let mut params = PlacePinParams {
            agent_id: agent.to_owned(),
            url: text("url"),
            title: text("page"),
            artifact_group,
            width: size("width"),
            height: size("height"),
            label: text("label"),
            selector: text("selector"),
            html: text("html"),
            before: None,
            note: text("note"),
        };
        let to = self
            .agent_by_id(agent)
            .and_then(|row| row.handle().map(|name| format!("@{name}")))
            .unwrap_or_else(|| t!("the agent").to_owned());
        let target = self.chat_target(agent);
        let bench = cx.weak_entity();
        let (owner, area) = (
            agent.to_owned(),
            pin.get("rect").cloned().unwrap_or_default(),
        );
        if has_queued {
            let (drafts, edits) = self.desks.update(cx, |desks, cx| {
                let drafts = desks.pins_shown.drafts.remove(agent).unwrap_or_default();
                let edits = desks.pins_shown.edits.remove(agent).unwrap_or_default();
                desks.stop_review_mode(agent, cx);
                cx.notify();
                (drafts, edits)
            });
            self.show_pins(cx);
            self.parts.redraw_stage(cx);
            let mut all_pins: Vec<PlacePinParams> = drafts
                .into_iter()
                .map(|d| PlacePinParams {
                    agent_id: owner.clone(),
                    url: d.url,
                    title: d.title,
                    artifact_group: d.artifact_group,
                    width: d.width,
                    height: d.height,
                    label: d.label,
                    selector: d.selector,
                    html: d.html,
                    before: d.before,
                    note: d.note,
                })
                .collect();
            let dom_edits: Vec<PinDomEdit> = edits.into_iter().map(|e| e.edit).collect();
            let edit_count = dom_edits.len();
            cx.spawn(async move |_, cx| {
                let taken =
                    super::run(
                        async move { pins::spot(&engine, &owner, tab_id, &area).await.ok() },
                    )
                    .await
                    .flatten();
                params.before = taken.map(|jpeg| encoded(&jpeg));
                let fallback_url = params.url.clone();
                let fallback_title = params.title.clone();
                let fallback_group = params.artifact_group.clone();
                let fallback_w = params.width;
                let fallback_h = params.height;
                let agent_id = params.agent_id.clone();
                all_pins.push(params);
                let pin_count = all_pins.len();
                let placed = target
                    .request_typed::<call::PlacePins>(PlacePinsParams {
                        agent_id,
                        url: fallback_url,
                        title: fallback_title,
                        artifact_group: fallback_group,
                        width: fallback_w,
                        height: fallback_h,
                        pins: all_pins,
                        edits: dom_edits,
                    })
                    .await;
                cx.update(|cx| {
                    let note = match placed {
                        Ok(_) if edit_count > 0 => toast::success(t!(
                            "Sent {p} pins and {e} edits to {to}",
                            p = pin_count,
                            e = edit_count,
                            to = to
                        )),
                        Ok(_) => {
                            toast::success(t!("Sent {p} pins to {to}", p = pin_count, to = to))
                        }
                        Err(error) => {
                            toast::error(t!("The pin did not go: {error}", error = error))
                        }
                    };
                    toast::show(&bench, note, cx);
                })
            })
            .detach();
            return;
        }
        cx.spawn(async move |_, cx| {
            let taken =
                super::run(async move { pins::spot(&engine, &owner, tab_id, &area).await.ok() })
                    .await
                    .flatten();
            params.before = taken.map(|jpeg| encoded(&jpeg));
            let placed = target.request_typed::<call::PlacePin>(params).await;
            cx.update(|cx| {
                let note = match placed {
                    Ok(_) => toast::success(t!("Pin sent to {to}", to = to)),
                    Err(error) => toast::error(t!("The pin did not go: {error}", error = error)),
                };
                toast::show(&bench, note, cx);
            })
        })
        .detach();
    }

    /// Lets go of the pictures of pin `id`, which leaves the page.
    fn forget_pin_pictures(&mut self, id: &str, cx: &mut Context<Self>) {
        let ids: Vec<String> = (self.this_view())
            .and_then(|view| view.pins.iter().find(|pin| pin.id == id))
            .map(|pin| pin.before.iter().chain(&pin.after).cloned().collect())
            .unwrap_or_default();
        self.desks.update(cx, |desks, _| {
            for picture in &ids {
                desks.pins_shown.pictures.forget(picture);
            }
        });
    }

    /// The person answered a pin in the page's float.
    pub(crate) fn pin_answered(&mut self, answer: PinAnswer, cx: &mut Context<Self>) {
        let target = crate::core::Target::here(&self.asks);
        let bench = cx.weak_entity();
        type Asked = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>>>>;
        let (asked, done): (Asked, &str) = match answer {
            PinAnswer::Note { id, words } => (
                Box::pin(target.request_typed::<call::NotePin>(PinNoteParams { id, words })),
                t!("Sent back to the agent"),
            ),
            PinAnswer::LooksRight { id } => {
                self.forget_pin_pictures(&id, cx);
                (
                    Box::pin(target.request_typed::<call::PinLooksRight>(PinParams { id })),
                    "",
                )
            }
            PinAnswer::RemoveDraft { agent_id, id } => {
                self.desks.update(cx, |desks, cx| {
                    if let Some(list) = desks.pins_shown.drafts.get_mut(&agent_id) {
                        list.retain(|item| item.id != id);
                        if list.is_empty() {
                            desks.pins_shown.drafts.remove(&agent_id);
                        }
                    }
                    cx.notify();
                });
                self.show_pins(cx);
                self.parts.redraw_stage(cx);
                return;
            }
            PinAnswer::UpdateDraft { agent_id, id, note } => {
                self.desks.update(cx, |desks, cx| {
                    if let Some(list) = desks.pins_shown.drafts.get_mut(&agent_id) {
                        if let Some(item) = list.iter_mut().find(|item| item.id == id) {
                            item.note = note;
                        }
                    }
                    cx.notify();
                });
                self.show_pins(cx);
                return;
            }
            PinAnswer::Nothing => return,
        };
        cx.spawn(async move |_, cx| {
            let said = match asked.await {
                Ok(()) if done.is_empty() => return,
                Ok(()) => toast::success(done),
                Err(error) => toast::error(error),
            };
            cx.update(|cx| toast::show(&bench, said, cx))
        })
        .detach();
    }
}
