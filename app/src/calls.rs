//! Calls: decisions put to the person, as each host's core lists them in its view. A call is
//! answered on its desk's Calls page and in the title bar's popover; the chats the core places it
//! in keep it folded to one row that opens the page.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    ScrollHandle, SharedString, Styled, Subscription, WeakEntity, Window,
};
use gpui_transcript::DocSelect;
use sikemux_calls::call;
use sikemux_view::calls::{
    AnswerCallParams, CallOption, CallPage, CallResult, CallState, PersonCall,
};

use crate::chat::{PillFace, Press};
use crate::core::Target;
use crate::desk::open_from;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{self, radius_2, radius_4, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3};
use crate::ui::{self, Button, Variant};
use crate::workbench::Workbench;

mod actions;
pub(crate) mod answered;
mod card;
mod in_work;
pub(crate) mod list;
mod page;
mod popover;
mod prose;
pub(crate) mod reply;
mod updating;
pub(crate) use actions::AskWanted;
use card::*;
pub(crate) use card::{artifact_by, page_row};
pub(crate) use in_work::also_row;
pub(crate) use page::{composer_column, project_of, takes_files, waiting_on_desk, Foot, Page};
pub use popover::InChat;
use popover::*;
pub(crate) use popover::{chip, goes};
pub(crate) use prose::{install, plain_line, AskProse, Put};

/// Whether agent `agent`'s chat lists `call`, as the core places it.
pub(crate) fn listed_in(call: &PersonCall, agent: &str) -> bool {
    call.shown_in.iter().any(|chat| chat == agent)
}

/// Of `calls`, those actively waiting on the person that agent `agent`'s chat lists, newest first.
fn open_in<'a>(calls: &'a [PersonCall], agent: &str) -> Vec<&'a PersonCall> {
    let mut open: Vec<&PersonCall> = (calls.iter())
        .filter(|call| {
            call.state == CallState::Open
                && !call.snoozed()
                && !call.is_forwarded()
                && listed_in(call, agent)
        })
        .collect();
    sikemux_base::sort::by_key(&mut open, |call| std::cmp::Reverse(call.raised_at));
    open
}

/// Of `calls`, those forwarded to a teammate that agent `agent`'s chat lists, most recently sent first.
fn forwarded_in<'a>(calls: &'a [PersonCall], agent: &str) -> Vec<&'a PersonCall> {
    let mut forwarded: Vec<&PersonCall> = (calls.iter())
        .filter(|call| call.is_forwarded() && listed_in(call, agent))
        .collect();
    sikemux_base::sort::by_key(&mut forwarded, |call| {
        std::cmp::Reverse(call.forwarded.as_ref().map_or(call.raised_at, |fwd| fwd.at))
    });
    forwarded
}

/// Of `calls`, those snoozed out of active asks that agent `agent`'s chat lists, soonest to
/// resurface first (newest first on ties).
fn snoozed_in<'a>(calls: &'a [PersonCall], agent: &str) -> Vec<&'a PersonCall> {
    let mut snoozed: Vec<&PersonCall> = (calls.iter())
        .filter(|call| call.snoozed() && listed_in(call, agent))
        .collect();
    sikemux_base::sort::by_key(&mut snoozed, |call| {
        (call.snoozed_until, std::cmp::Reverse(call.raised_at))
    });
    snoozed
}

pub(crate) fn ask_mark(cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    ui::icon(Icon::Bell, 13.)
        .text_color(t.text_tertiary)
        .flex_none()
        .into_any_element()
}

pub(crate) fn short_option_label(option: &CallOption) -> String {
    let trimmed = option.label.trim();
    match trimmed.char_indices().nth(26) {
        Some((cut, _)) => format!("{}…", trimmed.get(..cut).unwrap_or(trimmed).trim_end()),
        None => trimmed.to_owned(),
    }
}

const CARD_WIDTH: f32 = 452.;
const ROW_HEIGHT: f32 = 34.;
const FACE: f32 = 20.;
const STRIP_HEIGHT: f32 = 132.;
const STRIP_LEAD: f32 = 286.;
const EVIDENCE_HEIGHT: f32 = 148.;
/// The width inside a card's picture frame: the card less its panel's and its own padding and
/// the frame's edges.
const EVIDENCE_WIDTH: f32 = CARD_WIDTH - 2. * 6. - 2. - 2. * 10. - 2.;
const PICTURE_SIZE: f32 = 800.;
const MAX_RATIOS: usize = 256;
const MAX_PAGE_PICTURES: usize = 64;
const PICTURE_RETRY_AFTER: Duration = Duration::from_secs(30);
/// Safety bound for an optimistically answered call whose `DeviceView` removal never arrived.
const OPTIMISTIC_TTL: Duration = Duration::from_secs(5);

/// What the person has done on each open call's card, so the chat and the popover show the same
/// choice and the same words while the call waits.
#[derive(Default)]
pub struct Cards {
    held: HashMap<String, Held>,
    /// The options explicitly chosen by the person on each call (never pre-bound to the agent's pick).
    chosen: HashMap<String, Vec<String>>,
    /// The update each call was answered through anyway, by when that update began.
    answering_anyway: HashMap<String, u64>,
    /// The calls whose command, run on a yes, shows.
    actions_open: HashSet<String>,
    /// The calls whose whole evidence shows, past the first lines of it.
    evidence_open: HashSet<String>,
    /// Calls answered locally whose authoritative `DeviceView` removal has not yet arrived.
    optimistic: HashMap<String, OptimisticAnswer>,
    session_outcomes: Vec<DeckOutcome>,
    /// The call picked in the popover, shown open there and answered by its agent's chat; with
    /// none picked the popover shows the newest and a chat answers its agent's oldest.
    opened: Option<String>,
    /// Whether the collapsed Snoozed section in the popover is expanded.
    snoozed_open: bool,
    /// Each evidence picture's width over its height, read once off the UI thread (LRU bounded).
    ratios: HashMap<String, Option<f32>>,
    ratios_order: VecDeque<String>,
    ratios_loading: HashSet<String>,
    /// The top of each page a call links, as its tab shows it, asked of the core once (LRU bounded).
    page_pictures: HashMap<String, Option<std::sync::Arc<gpui_kit::Image>>>,
    page_pictures_order: VecDeque<String>,
    /// In-flight `ReadPage` thumbnail loads keyed by `picture_key`, storing each load's
    /// monotonic generation so invalidation only cancels matching keys.
    page_pictures_loading: HashMap<String, u64>,
    page_pictures_failed: HashMap<String, Instant>,
    next_page_picture_gen: u64,
    popover_rendered: Option<Rc<prose::RenderedCall>>,
    popover_select: DocSelect,
    popover_focus: Option<FocusHandle>,
    popover_scroll: ScrollHandle,
}

struct Held {
    field: Entity<InputState>,
    _typed: Subscription,
}

struct OptimisticAnswer {
    call: PersonCall,
    in_flight: bool,
    settled_at: Instant,
}

#[derive(Clone, Debug)]
pub(crate) struct DeckOutcome {
    pub id: String,
    pub title: String,
    pub later: bool,
    pub place: Place,
}

/// Return in a card's field: answer the call with what the card holds.
pub struct GoWith(pub String);

impl EventEmitter<GoWith> for Cards {}

impl Cards {
    /// Whether `call`'s choices wait for its agent to finish updating it.
    pub(crate) fn waits_for_update(&self, call: &PersonCall) -> bool {
        call.is_updating()
            && (call.updating.as_ref())
                .is_some_and(|updating| self.answering_anyway.get(&call.id) != Some(&updating.at))
    }

    pub(crate) fn answer_anyway(&mut self, call: &PersonCall, cx: &mut Context<Self>) {
        if let Some(updating) = &call.updating {
            self.answering_anyway.insert(call.id.clone(), updating.at);
            cx.notify();
        }
    }

    pub(crate) fn chosen(&self, call: &PersonCall) -> Vec<String> {
        if self.waits_for_update(call) {
            return Vec::new();
        }
        self.chosen.get(&call.id).cloned().unwrap_or_default()
    }

    pub(crate) fn effective_pick<'a>(&self, call: &'a PersonCall) -> Option<&'a CallOption> {
        if let Some(id) = self.chosen.get(&call.id).and_then(|v| v.first()) {
            if let Some(opt) = call.options.iter().find(|opt| &opt.id == id) {
                return Some(opt);
            }
        }
        if let Some(pick) = call.pick.as_deref() {
            if let Some(opt) = call.options.iter().find(|opt| opt.id == pick) {
                return Some(opt);
            }
        }
        // Never auto-arm option 0 on a gated action approval without an explicit choice.
        if call.action.is_some() {
            return None;
        }
        call.options.first()
    }

    pub(crate) fn set_chosen(&mut self, id: &str, option: String, cx: &mut Context<Self>) {
        self.chosen.insert(id.to_owned(), vec![option]);
        cx.notify();
    }

    pub(crate) fn is_answered_optimistically(&self, id: &str) -> bool {
        self.optimistic.contains_key(id)
    }

    pub(crate) fn optimistic_answer(&self, id: &str) -> Option<&PersonCall> {
        self.optimistic.get(id).map(|entry| &entry.call)
    }

    pub(crate) fn optimistic_insert(&mut self, id: String, call: PersonCall) {
        self.optimistic.insert(
            id,
            OptimisticAnswer {
                call,
                in_flight: true,
                settled_at: Instant::now(),
            },
        );
    }

    pub(crate) fn optimistic_confirmed(&mut self, id: &str) {
        if let Some(entry) = self.optimistic.get_mut(id) {
            entry.in_flight = false;
            entry.settled_at = Instant::now();
        }
    }

    pub(crate) fn optimistic_rollback(&mut self, id: &str) -> bool {
        self.optimistic.remove(id).is_some()
    }

    pub(crate) fn record_outcome(&mut self, outcome: DeckOutcome, cx: &mut Context<Self>) {
        self.session_outcomes.retain(|item| item.id != outcome.id);
        self.session_outcomes.push(outcome);
        cx.notify();
    }

    fn field_focused(&self, id: &str, window: &Window, cx: &App) -> bool {
        (self.held.get(id))
            .is_some_and(|held| held.field.read(cx).focus_handle(cx).is_focused(window))
    }

    /// A key on the card of `call`, as today's question rows take them: a number chooses its
    /// row, and the arrows move the chosen row. Says whether it took it.
    fn press(&mut self, call: &PersonCall, press: Press, cx: &mut Context<Self>) -> bool {
        let count = call.options.len();
        if count == 0 || self.waits_for_update(call) {
            return false;
        }
        let position = |id: &String| call.options.iter().position(|option| &option.id == id);
        let chosen = self.chosen(call).first().and_then(position);
        let at = match press {
            Press::Choose(ix) if ix < count => ix,
            Press::Up => chosen.map_or(count - 1, |at| (at + count - 1) % count),
            Press::Down => chosen.map_or(0, |at| (at + 1) % count),
            _ => return false,
        };
        let Some(option) = call.options.get(at) else {
            return false;
        };
        self.chosen.insert(call.id.clone(), vec![option.id.clone()]);
        cx.notify();
        true
    }

    fn action_open(&self, id: &str) -> bool {
        self.actions_open.contains(id)
    }

    fn toggle_action(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.actions_open.remove(id) {
            self.actions_open.insert(id.to_owned());
        }
        cx.notify();
    }

    fn evidence_open(&self, id: &str) -> bool {
        self.evidence_open.contains(id)
    }

    fn toggle_evidence(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.evidence_open.remove(id) {
            self.evidence_open.insert(id.to_owned());
        }
        cx.notify();
    }

    fn sending(&self, id: &str) -> bool {
        self.optimistic.get(id).is_some_and(|entry| entry.in_flight)
    }

    /// Chooses an option, or clears the one chosen.
    fn choose(&mut self, call: &PersonCall, option: &str, cx: &mut Context<Self>) {
        if self.waits_for_update(call) {
            return;
        }
        self.toggle(call, option);
        cx.notify();
    }

    fn toggle(&mut self, call: &PersonCall, option: &str) {
        let chosen = match self.chosen(call).iter().any(|id| id == option) {
            true => Vec::new(),
            false => vec![option.to_owned()],
        };
        self.chosen.insert(call.id.clone(), chosen);
    }

    /// The card's field, made the first time the card draws.
    fn field(
        &mut self,
        call: &PersonCall,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(held) = self.held.get(&call.id) {
            return held.field.clone();
        }
        let field = cx.new(|cx| InputState::new(window, cx));
        let id = call.id.clone();
        let typed = cx.subscribe(&field, move |_, _, event: &InputEvent, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => cx.emit(GoWith(id.clone())),
            _ => {}
        });
        self.held.insert(
            call.id.clone(),
            Held {
                field: field.clone(),
                _typed: typed,
            },
        );
        field
    }

    fn held_field(&self, id: &str) -> Option<Entity<InputState>> {
        self.held.get(id).map(|held| held.field.clone())
    }

    fn ratio_cached(&self, path: &str) -> Option<f32> {
        self.ratios.get(path).copied().flatten()
    }

    fn needs_ratio(&self, path: &str) -> bool {
        !self.ratios.contains_key(path) && !self.ratios_loading.contains(path)
    }

    fn keep_ratio(&mut self, path: String, ratio: Option<f32>) {
        self.ratios_loading.remove(&path);
        self.ratios_order.retain(|kept| kept != &path);
        while self.ratios.len() >= MAX_RATIOS {
            let Some(oldest) = self.ratios_order.pop_front() else {
                break;
            };
            self.ratios.remove(&oldest);
        }
        self.ratios_order.push_back(path.clone());
        self.ratios.insert(path, ratio);
    }

    fn load_ratio(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.needs_ratio(path) {
            return;
        }
        let path = path.to_owned();
        self.ratios_loading.insert(path.clone());
        let reading = path.clone();
        cx.spawn(async move |cards, cx| {
            let ratio = cx
                .background_executor()
                .spawn(async move {
                    let (width, height) =
                        crate::picture::file_dimensions(std::path::Path::new(&reading))?;
                    (height > 0).then(|| width as f32 / height as f32)
                })
                .await;
            let _ = cards.update(cx, |cards, cx| {
                cards.keep_ratio(path, ratio);
                if ratio.is_some() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn page_picture_cached(&self, page: &CallPage) -> Option<std::sync::Arc<gpui_kit::Image>> {
        self.page_pictures
            .get(&picture_key(page))
            .cloned()
            .flatten()
    }

    fn needs_page_picture(&self, page: &CallPage) -> bool {
        let id = picture_key(page);
        let id = id.as_str();
        !self.page_pictures.contains_key(id)
            && !self.page_pictures_loading.contains_key(id)
            && self
                .page_pictures_failed
                .get(id)
                .is_none_or(|at| at.elapsed() >= PICTURE_RETRY_AFTER)
    }

    fn begin_page_picture_load(&mut self, id: String) -> u64 {
        self.next_page_picture_gen = self.next_page_picture_gen.wrapping_add(1);
        let gen = self.next_page_picture_gen;
        self.page_pictures_loading.insert(id, gen);
        gen
    }

    fn finish_page_picture_load(
        &mut self,
        id: String,
        gen: u64,
        picture: Option<std::sync::Arc<gpui_kit::Image>>,
    ) -> bool {
        if self.page_pictures_loading.get(&id).copied() != Some(gen) {
            return false;
        }
        match picture {
            Some(picture) => {
                self.keep_page_picture(id, Some(picture));
                true
            }
            None => {
                // Picture capture may still be running after overwrite; retry on the
                // follow-up `Topic::Pages` invalidation or after backoff instead of
                // caching `None` permanently.
                self.page_pictures_loading.remove(&id);
                self.page_pictures_failed.insert(id, Instant::now());
                false
            }
        }
    }

    fn keep_page_picture(&mut self, id: String, picture: Option<std::sync::Arc<gpui_kit::Image>>) {
        self.page_pictures_loading.remove(&id);
        self.page_pictures_failed.remove(&id);
        self.page_pictures_order.retain(|kept| kept != &id);
        while self.page_pictures.len() >= MAX_PAGE_PICTURES {
            let Some(oldest) = self.page_pictures_order.pop_front() else {
                break;
            };
            self.page_pictures.remove(&oldest);
        }
        self.page_pictures_order.push_back(id.clone());
        self.page_pictures.insert(id, picture);
    }

    /// Evicts cached Ask-card page thumbnails for overwritten artifact ids so cards re-fetch
    /// fresh previews once `keep_picture` finishes writing them.
    pub(crate) fn invalidate_page_pictures(&mut self, ids: &[String], cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        let matches = |key: &str| {
            ids.iter().any(|id| {
                key == id
                    || key
                        .strip_prefix(id.as_str())
                        .is_some_and(|rest| rest.starts_with('@'))
            })
        };
        let before = (
            self.page_pictures.len(),
            self.page_pictures_loading.len(),
            self.page_pictures_failed.len(),
        );
        self.page_pictures.retain(|key, _| !matches(key));
        self.page_pictures_order.retain(|key| !matches(key));
        self.page_pictures_loading.retain(|key, _| !matches(key));
        self.page_pictures_failed.retain(|key, _| !matches(key));
        let after = (
            self.page_pictures.len(),
            self.page_pictures_loading.len(),
            self.page_pictures_failed.len(),
        );
        if before != after {
            cx.notify();
        }
    }

    fn load_page_picture(&mut self, page: &CallPage, target: &Target, cx: &mut Context<Self>) {
        if !self.needs_page_picture(page) {
            return;
        }
        let id = picture_key(page);
        let gen = self.begin_page_picture_load(id.clone());
        let answer = target.request_typed::<call::ReadPage>(
            sikemux_calls::harness::PageParams::new(&page.id).without_html(),
        );
        cx.spawn(async move |cards, cx| {
            let Ok(answer) = answer.await else {
                let _ = cards.update(cx, |cards, _| {
                    cards.finish_page_picture_load(id, gen, None);
                });
                return;
            };
            let picture = match answer.picture {
                Some(encoded) => {
                    cx.background_executor()
                        .spawn(async move { crate::picture::decode("image/jpeg", &encoded) })
                        .await
                }
                None => None,
            };
            let _ = cards.update(cx, |cards, cx| {
                if cards.finish_page_picture_load(id, gen, picture) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// What answers the call as the card stands: the option chosen with the note, or the
    /// person's own words alone.
    fn answer(&self, call: &PersonCall, cx: &App) -> Option<AnswerCallParams> {
        let held = self.held.get(&call.id)?;
        let typed = held.field.read(cx).value().trim().to_owned();
        self.answer_with(call, (!typed.is_empty()).then_some(typed), Vec::new())
    }

    /// What answers `call` with the option chosen on it and `typed` as its note, or with `typed`
    /// alone. Files only go along with one of the two.
    fn answer_with(
        &self,
        call: &PersonCall,
        typed: Option<String>,
        paths: Vec<String>,
    ) -> Option<AnswerCallParams> {
        let id = call.id.clone();
        let chosen = self.chosen(call);
        // A notice has one answer; a request must be given one, as words alone read as a yes.
        let only = (call.work.as_ref())
            .filter(|_| !call.is_work_request())
            .and_then(|_| call.options.first().map(|option| &option.id));
        match chosen.first().or(only) {
            None if call.settles_on_a_pick() => None,
            None => typed.map(|words| AnswerCallParams {
                id,
                words: Some(words),
                paths,
                ..AnswerCallParams::default()
            }),
            Some(option) => Some(AnswerCallParams {
                id,
                option: Some(option.clone()),
                note: typed,
                paths,
                ..AnswerCallParams::default()
            }),
        }
    }

    /// Opens call `id` on the Calls page and in the popover.
    pub(crate) fn open(&mut self, id: &str, cx: &mut Context<Self>) {
        self.opened = Some(id.to_owned());
        cx.notify();
    }

    fn popover_prose(
        &mut self,
        call: &PersonCall,
        cx: &mut Context<Self>,
    ) -> (
        Rc<prose::RenderedCall>,
        DocSelect,
        FocusHandle,
        ScrollHandle,
    ) {
        let (rendered, changed) =
            prose::RenderedCall::sync(&mut self.popover_rendered, call, drawn_options(call));
        if changed {
            self.popover_select.clear();
        }
        let focus = self
            .popover_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        (
            rendered,
            self.popover_select.clone(),
            focus,
            self.popover_scroll.clone(),
        )
    }

    /// Lets go of what was held for calls no longer open anywhere.
    pub(crate) fn keep(&mut self, open: &HashSet<&str>) {
        self.optimistic.retain(|id, entry| {
            open.contains(id.as_str())
                && (entry.in_flight || entry.settled_at.elapsed() < OPTIMISTIC_TTL)
        });
        self.held.retain(|id, _| open.contains(id.as_str()));
        self.chosen.retain(|id, _| open.contains(id.as_str()));
        self.answering_anyway
            .retain(|id, _| open.contains(id.as_str()));
        self.actions_open.retain(|id| open.contains(id.as_str()));
        self.evidence_open.retain(|id| open.contains(id.as_str()));
        if self.opened.as_deref().is_some_and(|id| !open.contains(id)) {
            self.opened = None;
        }
        if self
            .popover_rendered
            .as_ref()
            .is_some_and(|kept| !open.contains(kept.id()))
        {
            self.popover_rendered = None;
            self.popover_select.clear();
        }
    }
}

/// A page's picture is kept per version, so a new version draws its own.
fn picture_key(page: &CallPage) -> String {
    format!("{}@{}", page.id, page.version.unwrap_or_default())
}

#[derive(Default)]
pub(crate) struct CallsOf {
    pub open: Vec<PersonCall>,
    pub settled: Vec<PersonCall>,
}

/// Whether agent `agent` asks `call`, or waits on it beside its asker.
fn waits(call: &PersonCall, agent: &str) -> bool {
    call.asker.agent_id == agent || call.joined.iter().any(|joined| joined.agent_id == agent)
}

/// When what a settled call's notice says became true: the answer, or an outcome that says
/// more than that the asker heard it. The core marks an answer heard only after handing it to
/// the asker, so a notice dated by that would look newer than the answer's own row in the chat.
pub(crate) fn settled_at(call: &PersonCall) -> u64 {
    let answered = call.answer.as_ref().map(|answer| answer.at);
    let came = (call.outcome.as_ref()).map(|outcome| (outcome.result, outcome.at));
    match (came, answered) {
        (
            Some((CallResult::Heard | CallResult::HandedBack | CallResult::Unknown, _)),
            Some(answered),
        ) => answered,
        (Some((_, came)), _) => came,
        (None, Some(answered)) => answered,
        (None, None) => call.raised_at,
    }
}

/// Whether a settled call's notice still stands under a chat whose last row is from `last_row`.
/// A row as late as the notice's news already says it: the answer's own row among them.
pub(crate) fn stands_after(call: &PersonCall, last_row: u64) -> bool {
    settled_at(call) > last_row
}

#[cfg(test)]
mod popover_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::calls::CallTab;

    fn call(id: &str, asker: &str, about: &str, shown_in: &[&str]) -> PersonCall {
        let agent = |id: &str| serde_json::json!({ "agentId": id, "name": id, "cli": "claude" });
        serde_json::from_value(serde_json::json!({
            "id": id,
            "project": "/sikemux",
            "kind": "taste",
            "asker": agent(asker),
            "about": agent(about),
            "question": "?",
            "options": [],
            "canHandBack": false,
            "state": "open",
            "raisedAt": 1,
            "shownIn": shown_in,
        }))
        .unwrap()
    }

    fn answered(at: u64, came: Option<(&str, u64)>) -> PersonCall {
        let mut call = call("ask", "chief", "chief", &["chief"]);
        call.state = CallState::Answered;
        call.answer = serde_json::from_value(serde_json::json!({
            "option": "merge",
            "by": { "kind": "app" },
            "at": at,
            "waitedMs": 0,
        }))
        .unwrap();
        call.outcome = came.map(|(result, at)| {
            serde_json::from_value(serde_json::json!({ "result": result, "at": at })).unwrap()
        });
        call
    }

    /// The person answers at 100, the answer reaches the asker's chat as a row at 140, and only
    /// then does the core mark the call heard, at 153: the row is the answer, drawn once.
    #[test]
    fn an_answered_call_leaves_the_chat_foot_once_its_answer_is_a_row() {
        let (asked, answered_at, answer_row, heard) = (60, 100, 140, 153);
        let waiting = answered(answered_at, None);
        assert!(stands_after(&waiting, asked));
        assert!(!stands_after(&waiting, answer_row));

        let came = answered(answered_at, Some(("heard", heard)));
        assert!(stands_after(&came, asked));
        assert!(!stands_after(&came, answer_row));
        assert!(!stands_after(&came, answered_at));
    }

    #[test]
    fn what_came_of_an_answer_stands_after_rows_older_than_it() {
        let shipped = answered(100, Some(("shipped", 900)));
        assert!(stands_after(&shipped, 140));
        assert!(!stands_after(&shipped, 950));
    }

    #[test]
    fn a_chiefs_call_about_another_tree_stays_out_of_a_leads_desk() {
        let calls = [
            call("github", "hazamada", "verdia", &["hazamada", "chief"]),
            call("nexus", "chief", "rui", &["chief", "rui"]),
        ];
        let ids = |agent| {
            open_in(&calls, agent)
                .iter()
                .map(|call| call.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("hazamada"), ["github"]);
        assert_eq!(ids("rui"), ["nexus"]);
        assert_eq!(ids("chief"), ["github", "nexus"]);
    }

    #[test]
    fn a_choice_tapped_on_the_asks_page_is_kept_without_a_card_field() {
        let gate: PersonCall = serde_json::from_value(serde_json::json!({
            "id": "gate",
            "project": "/sikemux",
            "kind": "access",
            "asker": { "agentId": "worker", "name": "worker", "cli": "claude" },
            "question": "Change Production with this work?",
            "options": [
                { "id": "allow", "label": "Change Production" },
                { "id": "refuse", "label": "Not now" },
            ],
            "action": "deploy --prod",
            "canHandBack": false,
            "state": "open",
            "raisedAt": 1,
        }))
        .unwrap();
        let mut cards = Cards::default();
        assert!(cards.chosen(&gate).is_empty());
        assert!(cards.effective_pick(&gate).is_none());

        cards.toggle(&gate, "allow");
        assert_eq!(cards.chosen(&gate), ["allow"]);
        assert_eq!(
            cards.effective_pick(&gate).map(|opt| opt.id.as_str()),
            Some("allow")
        );

        cards.toggle(&gate, "allow");
        assert!(cards.chosen(&gate).is_empty());
        assert!(cards.effective_pick(&gate).is_none());
    }

    #[test]
    fn same_site_as_tab_dedupes_same_host_variants_and_preserves_different_sites() {
        let tab = |url: &str| CallTab {
            agent_id: "worker".into(),
            tab_id: "tab-1".into(),
            profile_id: None,
            url: url.into(),
        };

        assert!(same_site_as_tab(
            &tab("https://developer.apple.com/"),
            None,
            "https://developer.apple.com/contact/file-upload/?case=123#submit",
        ));
        assert!(same_site_as_tab(
            &tab("https://developer.apple.com/contact/file-upload"),
            None,
            "https://developer.apple.com/contact/file-upload/",
        ));
        assert!(same_site_as_tab(
            &tab("http://WWW.Developer.Apple.com:80/account"),
            None,
            "https://developer.apple.com:443/contact/file-upload",
        ));
        assert!(same_site_as_tab(
            &tab("https://www.apple.com/support"),
            None,
            "https://apple.com/",
        ));
        assert!(same_site_as_tab(
            &tab("http://localhost:3000/login"),
            None,
            "http://localhost:3000/dashboard?tab=billing",
        ));

        assert!(same_site_as_tab(
            &tab("https://idmsa.apple.com/IDMSWebAuth/signin"),
            Some("https://developer.apple.com/contact/file-upload/?step=2"),
            "https://developer.apple.com/contact/file-upload/",
        ));
        assert!(same_site_as_tab(
            &tab("https://developer.apple.com/contact/file-upload/"),
            Some("https://idmsa.apple.com/IDMSWebAuth/signin"),
            "https://developer.apple.com/contact/file-upload/",
        ));

        assert!(!same_site_as_tab(
            &tab("https://developer.apple.com/contact/file-upload/"),
            None,
            "https://github.com/nodelike/sikemux",
        ));
        assert!(!same_site_as_tab(
            &tab("https://app.sikemux.com/billing"),
            None,
            "https://docs.sikemux.com/billing",
        ));
        assert!(!same_site_as_tab(
            &tab("http://localhost:3000/login"),
            None,
            "http://localhost:5173/docs",
        ));
        assert!(!same_site_as_tab(
            &tab("https://developer.apple.com/"),
            None,
            "sikemux://settings/vault",
        ));
        assert!(!same_site_as_tab(
            &tab("https://www.com/"),
            None,
            "https://com/",
        ));
    }

    #[test]
    fn optimistic_answer_hides_call_across_rpc_confirmation_until_view_catches_up() {
        let mut cards = Cards::default();
        let settled = answered(250, None);
        cards.optimistic_insert("ask".into(), settled.clone());

        assert!(cards.is_answered_optimistically("ask"));
        assert!(cards.sending("ask"));
        assert_eq!(cards.optimistic_answer("ask"), Some(&settled));
        assert!(stands_after(&settled, 200));

        // RPC completes before the authoritative DeviceView removes "ask" from open calls:
        // keep() must not drop the optimistic entry early and flash the ask back into the list.
        cards.optimistic_confirmed("ask");
        assert!(!cards.sending("ask"));
        assert!(cards.is_answered_optimistically("ask"));
        let still_open: HashSet<&str> = ["ask"].into_iter().collect();
        cards.keep(&still_open);
        assert!(cards.is_answered_optimistically("ask"));

        // Once DeviceView drops "ask" from open calls, keep() retires the optimistic entry.
        let now_closed: HashSet<&str> = HashSet::new();
        cards.keep(&now_closed);
        assert!(!cards.is_answered_optimistically("ask"));

        // Failed RPC rolls back immediately so the ask reappears.
        cards.optimistic_insert("ask-2".into(), settled);
        assert!(cards.optimistic_rollback("ask-2"));
        assert!(!cards.is_answered_optimistically("ask-2"));
    }

    #[gpui::test]
    fn invalidate_page_pictures_evicts_matching_keys_and_allows_immediate_refetch(
        cx: &mut gpui::TestAppContext,
    ) {
        let page_v1 = CallPage {
            id: "page-a".into(),
            title: "Plan".into(),
            version: Some(1),
            updated_at: None,
        };
        let page_v2 = CallPage {
            id: "page-a".into(),
            title: "Plan".into(),
            version: Some(2),
            updated_at: None,
        };
        let other = CallPage {
            id: "page-b".into(),
            title: "Other".into(),
            version: Some(1),
            updated_at: None,
        };
        let cards = cx.new(|_| {
            let mut cards = Cards::default();
            cards.keep_page_picture(picture_key(&page_v1), None);
            cards
                .page_pictures_failed
                .insert(picture_key(&page_v2), Instant::now());
            cards.begin_page_picture_load(picture_key(&page_v2));
            cards.keep_page_picture(picture_key(&other), None);
            cards
        });
        cx.update(|cx| {
            assert!(!cards.read(cx).needs_page_picture(&page_v1));
            assert!(!cards.read(cx).needs_page_picture(&page_v2));
            assert!(!cards.read(cx).needs_page_picture(&other));

            cards.update(cx, |cards, cx| {
                cards.invalidate_page_pictures(&["page-a".to_owned()], cx);
            });

            let state = cards.read(cx);
            assert!(state.needs_page_picture(&page_v1));
            assert!(state.needs_page_picture(&page_v2));
            assert!(!state.needs_page_picture(&other));
        });
    }

    #[gpui::test]
    fn unrelated_in_flight_page_picture_survives_invalidation_while_stale_load_is_ignored(
        cx: &mut gpui::TestAppContext,
    ) {
        let page_a = CallPage {
            id: "page-a".into(),
            title: "Plan A".into(),
            version: Some(1),
            updated_at: None,
        };
        let page_b = CallPage {
            id: "page-b".into(),
            title: "Plan B".into(),
            version: Some(1),
            updated_at: None,
        };
        let page_c = CallPage {
            id: "page-c".into(),
            title: "Plan C".into(),
            version: Some(1),
            updated_at: None,
        };
        let key_a = picture_key(&page_a);
        let key_b = picture_key(&page_b);
        let key_c = picture_key(&page_c);
        let img_old = std::sync::Arc::new(gpui_kit::Image::from_bytes(
            gpui_kit::ImageFormat::Jpeg,
            vec![1, 2, 3],
        ));
        let img_fresh = std::sync::Arc::new(gpui_kit::Image::from_bytes(
            gpui_kit::ImageFormat::Jpeg,
            vec![4, 5, 6],
        ));
        let img_b = std::sync::Arc::new(gpui_kit::Image::from_bytes(
            gpui_kit::ImageFormat::Jpeg,
            vec![7, 8, 9],
        ));

        let cards = cx.new(|_| Cards::default());
        cx.update(|cx| {
            let (gen_a1, gen_b1, gen_c1) = cards.update(cx, |cards, _| {
                (
                    cards.begin_page_picture_load(key_a.clone()),
                    cards.begin_page_picture_load(key_b.clone()),
                    cards.begin_page_picture_load(key_c.clone()),
                )
            });

            // Overwriting page-a must only invalidate page-a, leaving page-b and page-c in flight.
            cards.update(cx, |cards, cx| {
                cards.invalidate_page_pictures(&["page-a".to_owned()], cx);
            });
            {
                let state = cards.read(cx);
                assert!(state.needs_page_picture(&page_a));
                assert!(!state.needs_page_picture(&page_b));
                assert!(!state.needs_page_picture(&page_c));
            }

            // A stale completion for the invalidated page-a load must be ignored.
            let stale_committed = cards.update(cx, |cards, _| {
                cards.finish_page_picture_load(key_a.clone(), gen_a1, Some(img_old.clone()))
            });
            assert!(!stale_committed);
            assert!(cards.read(cx).page_picture_cached(&page_a).is_none());
            assert!(cards.read(cx).needs_page_picture(&page_a));

            // Starting a fresh reload for page-a must not be clobbered by a late stale failure
            // or stale image from gen_a1, and commits cleanly when gen_a2 completes.
            let gen_a2 = cards.update(cx, |cards, _| cards.begin_page_picture_load(key_a.clone()));
            assert_ne!(gen_a1, gen_a2);
            cards.update(cx, |cards, _| {
                assert!(!cards.finish_page_picture_load(key_a.clone(), gen_a1, None));
                assert!(!cards.finish_page_picture_load(
                    key_a.clone(),
                    gen_a1,
                    Some(img_old.clone()),
                ));
                assert!(cards.finish_page_picture_load(
                    key_a.clone(),
                    gen_a2,
                    Some(img_fresh.clone()),
                ));
            });
            assert_eq!(
                cards
                    .read(cx)
                    .page_picture_cached(&page_a)
                    .map(|img| img.bytes.clone()),
                Some(img_fresh.bytes.clone())
            );

            // Unrelated in-flight page-b commits cleanly and page-c clears its loading entry on
            // failure instead of staying permanently wedged.
            cards.update(cx, |cards, _| {
                assert!(cards.finish_page_picture_load(
                    key_b.clone(),
                    gen_b1,
                    Some(img_b.clone()),
                ));
                assert!(!cards.finish_page_picture_load(key_c.clone(), gen_c1, None));
            });
            let state = cards.read(cx);
            assert_eq!(
                state
                    .page_picture_cached(&page_b)
                    .map(|img| img.bytes.clone()),
                Some(img_b.bytes.clone())
            );
            assert!(!state.page_pictures_loading.contains_key(&key_b));
            assert!(!state.page_pictures_loading.contains_key(&key_c));
            assert!(state.page_pictures_failed.contains_key(&key_c));
        });
    }
}
