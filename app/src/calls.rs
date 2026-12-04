//! Calls: decisions put to the person, as each host's core lists them in its view. A call is
//! answered on its desk's Calls page and in the title bar's popover; the chats the core places it
//! in keep it folded to one row that opens the page.

use crate::ui::Clicks;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::{Button as BaseButton, Popover};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, img, px, relative, Anchor, AnyElement, App, AppContext, Context, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, ObjectFit,
    ParentElement, Render, ScrollHandle, SharedString, Styled, StyledImage, Subscription,
    WeakEntity, Window,
};
use gpui_transcript::DocSelect;
use sikemux_calls::call;
use sikemux_view::calls::{
    AnswerCallParams, CallAnswer, CallClient, CallKind, CallOption, CallResult, CallState, CallTab,
    CallWhy, PersonCall, SnoozeCallParams, DO_DONE, DO_NOT_DOING, LOOK_SEEN,
};
use sikemux_view::device::DeviceView;

use crate::chat::Press;
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::picture::Picture;
use crate::theme::{self, radius_2, radius_4, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3};
use crate::ui::{self, selectable, Button, Variant};
use crate::workbench::Workbench;

pub(crate) mod list;
mod page;
mod prose;
pub(crate) mod reply;
pub(crate) use page::{project_of, waiting_on_desk, Foot, Page};
pub(crate) use prose::{install, plain_line, plain_name};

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
    open.sort_by_key(|call| std::cmp::Reverse(call.raised_at));
    open
}

/// Of `calls`, those forwarded to a teammate that agent `agent`'s chat lists, most recently sent first.
fn forwarded_in<'a>(calls: &'a [PersonCall], agent: &str) -> Vec<&'a PersonCall> {
    let mut forwarded: Vec<&PersonCall> = (calls.iter())
        .filter(|call| call.is_forwarded() && listed_in(call, agent))
        .collect();
    forwarded.sort_by_key(|call| {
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
    snoozed.sort_by_key(|call| (call.snoozed_until, std::cmp::Reverse(call.raised_at)));
    snoozed
}

/// The mark of a call of `kind`, as its tab shows it.
pub(crate) fn kind_mark(kind: CallKind, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let (icon, color) = match kind {
        CallKind::Taste => (Icon::Eye, t.text_tertiary),
        CallKind::Money => (Icon::CreditCard, t.text_tertiary),
        CallKind::Access => (Icon::Key, t.text_tertiary),
        CallKind::Do => (Icon::Hand, t.text_tertiary),
        CallKind::Look => (Icon::Window, t.text_tertiary),
        CallKind::Unknown => (Icon::Bell, t.text_tertiary),
    };
    ui::icon(icon, 13.)
        .text_color(color)
        .flex_none()
        .into_any_element()
}

pub(crate) fn is_gated(call: &PersonCall) -> bool {
    matches!(call.kind, CallKind::Money | CallKind::Access)
}

pub(crate) fn option_requires_hold(call: &PersonCall, option: Option<&CallOption>) -> bool {
    if !is_gated(call) {
        return false;
    }
    let Some(opt) = option else {
        return true;
    };
    let id = opt.id.trim().to_ascii_lowercase();
    if matches!(
        id.as_str(),
        "hold" | "cancel" | "no" | "decline" | "skip" | "keep" | "none"
    ) {
        return false;
    }
    let label = opt.label.trim().to_ascii_lowercase();
    if label.starts_with("hold ")
        || label.starts_with("cancel")
        || label.starts_with("don't ")
        || label.starts_with("do not ")
        || label.starts_with("no ")
        || label.starts_with("keep ")
        || label.contains("$0")
    {
        return false;
    }
    true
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

/// What the person has done on each open call's card, so the chat and the popover show the same
/// choice and the same words while the call waits.
#[derive(Default)]
pub struct Cards {
    held: HashMap<String, Held>,
    /// The options explicitly chosen by the person on each call (never pre-bound to the agent's pick).
    chosen: HashMap<String, Vec<String>>,
    sending: HashSet<String>,
    pending: HashMap<String, PendingCommit>,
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
    page_pictures_loading: HashSet<String>,
    page_pictures_failed: HashMap<String, Instant>,
    popover_rendered: Option<Rc<prose::RenderedCall>>,
    popover_select: DocSelect,
    popover_focus: Option<FocusHandle>,
    popover_scroll: ScrollHandle,
}

struct Held {
    field: Entity<InputState>,
    /// What runs on a yes shows.
    action_open: bool,
    _typed: Subscription,
}

struct PendingCommit {
    _timer: gpui_kit::Task<()>,
}

#[derive(Clone, Debug)]
pub(crate) struct DeckOutcome {
    pub id: String,
    pub title: String,
    pub label: String,
    pub later: bool,
    pub place: Place,
}

/// Return in a card's field: answer the call with what the card holds.
pub struct GoWith(pub String);

impl EventEmitter<GoWith> for Cards {}

impl Cards {
    pub(crate) fn chosen(&self, call: &PersonCall) -> Vec<String> {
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
        match call.kind {
            CallKind::Taste | CallKind::Money | CallKind::Access => call.options.first(),
            _ => None,
        }
    }

    pub(crate) fn set_chosen(&mut self, id: &str, option: String, cx: &mut Context<Self>) {
        self.chosen.insert(id.to_owned(), vec![option]);
        cx.notify();
    }

    pub(crate) fn clear_chosen(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.chosen.remove(id).is_some() {
            cx.notify();
        }
    }

    pub(crate) fn is_pending(&self, id: &str) -> bool {
        self.pending.contains_key(id)
    }

    pub(crate) fn session_outcomes(&self) -> &[DeckOutcome] {
        &self.session_outcomes
    }

    pub(crate) fn record_outcome(&mut self, outcome: DeckOutcome, cx: &mut Context<Self>) {
        self.session_outcomes.retain(|item| item.id != outcome.id);
        self.session_outcomes.push(outcome);
        cx.notify();
    }

    pub(crate) fn clear_session_outcomes(&mut self, cx: &mut Context<Self>) {
        if !self.session_outcomes.is_empty() {
            self.session_outcomes.clear();
            cx.notify();
        }
    }

    fn field_focused(&self, id: &str, window: &Window, cx: &App) -> bool {
        (self.held.get(id))
            .is_some_and(|held| held.field.read(cx).focus_handle(cx).is_focused(window))
    }

    /// A key on the card of `call`, as today's question rows take them: a number chooses its
    /// row, and the arrows move the chosen row. Says whether it took it.
    fn press(&mut self, call: &PersonCall, press: Press, cx: &mut Context<Self>) -> bool {
        let count = call.options.len();
        if count == 0 {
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
        self.held.get(id).is_some_and(|held| held.action_open)
    }

    fn sending(&self, id: &str) -> bool {
        self.sending.contains(id)
    }

    /// Chooses an option, or clears the one chosen.
    fn choose(&mut self, call: &PersonCall, option: &str, cx: &mut Context<Self>) {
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
        let field = cx.new(|cx| InputState::new(window, cx).masked(call.secret));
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
                action_open: false,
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
                    let (width, height) = image::image_dimensions(&reading).ok()?;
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

    fn page_picture_cached(&self, id: &str) -> Option<std::sync::Arc<gpui_kit::Image>> {
        self.page_pictures.get(id).cloned().flatten()
    }

    fn needs_page_picture(&self, id: &str) -> bool {
        !self.page_pictures.contains_key(id)
            && !self.page_pictures_loading.contains(id)
            && self
                .page_pictures_failed
                .get(id)
                .is_none_or(|at| at.elapsed() >= PICTURE_RETRY_AFTER)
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

    fn load_page_picture(&mut self, id: &str, target: &Target, cx: &mut Context<Self>) {
        if !self.needs_page_picture(id) {
            return;
        }
        let id = id.to_owned();
        self.page_pictures_loading.insert(id.clone());
        let answer =
            target.request_typed::<call::ReadPage>(sikemux_calls::harness::PageParams::new(&id));
        cx.spawn(async move |cards, cx| {
            let Ok(answer) = answer.await else {
                let _ = cards.update(cx, |cards, _| {
                    cards.page_pictures_loading.remove(&id);
                    cards.page_pictures_failed.insert(id, Instant::now());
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
                let redraw = picture.is_some();
                cards.keep_page_picture(id, picture);
                if redraw {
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
        let typed = (!typed.is_empty()).then_some(typed);
        let id = call.id.clone();
        match self.chosen(call).first() {
            None => typed.map(|words| AnswerCallParams {
                id,
                words: Some(words),
                ..AnswerCallParams::default()
            }),
            Some(option) => Some(AnswerCallParams {
                id,
                option: Some(option.clone()),
                note: typed,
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
        let (rendered, changed) = prose::RenderedCall::sync(&mut self.popover_rendered, call);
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
        self.held.retain(|id, _| open.contains(id.as_str()));
        self.chosen.retain(|id, _| open.contains(id.as_str()));
        self.sending.retain(|id| open.contains(id.as_str()));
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

impl Workbench {
    /// Each core's view this window holds, with where it is.
    pub(crate) fn views(&self) -> impl Iterator<Item = (Place, &DeviceView)> {
        let this = (self.feeds.this.view.as_ref()).map(|view| (Place::This, view));
        let hosts = (self.feeds.hosts())
            .filter_map(|(key, feed)| Some((Place::Account(key.clone()), feed.view.as_ref()?)));
        this.into_iter().chain(hosts)
    }

    pub(crate) fn linked_host_of(&self, agent: &str) -> Option<String> {
        self.views().find_map(|(place, view)| match place {
            Place::Account(host) if view.workspace.agents.iter().any(|held| held.id == agent) => {
                Some(host)
            }
            _ => None,
        })
    }

    pub(crate) fn call_at(&self, id: &str) -> Option<(Place, &PersonCall)> {
        self.views().find_map(|(place, view)| {
            let call = view.calls.iter().find(|call| call.id == id)?;
            Some((place, call))
        })
    }

    /// The agent whose desk shows `call` at `place`: the one in front when its chat lists it, else
    /// the first whose chat does.
    pub(crate) fn desk_showing(&self, place: &Place, call: &PersonCall) -> String {
        (self.front_agent().map(|(.., agent)| agent))
            .filter(|agent| *place == self.place() && listed_in(call, agent))
            .unwrap_or_else(|| call.desk().to_owned())
    }

    /// Opens artifact `page` of call `id` on the desk that shows the call, with its choices at
    /// the foot.
    pub(crate) fn open_call_page(&mut self, id: &str, page: &str, cx: &mut Context<Self>) {
        let Some((place, call)) = self.call_at(id) else {
            return;
        };
        let agent = self.desk_showing(&place, call);
        self.open_call_page_on(&agent, id, page, place, cx);
    }

    /// Opens artifact `page` of call `id` on the call's first desk, whatever is in front, as when
    /// the person comes from outside the window.
    pub(crate) fn open_call_page_on_its_desk(
        &mut self,
        id: &str,
        page: &str,
        cx: &mut Context<Self>,
    ) {
        let Some((place, call)) = self.call_at(id) else {
            return;
        };
        let desk = call.desk().to_owned();
        self.open_call_page_on(&desk, id, page, place, cx);
    }

    fn open_call_page_on(
        &mut self,
        agent: &str,
        id: &str,
        page: &str,
        place: Place,
        cx: &mut Context<Self>,
    ) {
        self.calls.update(cx, |cards, cx| cards.open(id, cx));
        let at = Target::new(&self.asks, place);
        self.open_page(page, Some(agent), at, cx);
    }

    /// Opens what a notification about agent `agent` of this core told of: the artifact of the
    /// latest ask its chat holds, else its chat.
    pub(crate) fn open_notified(&mut self, agent: &str, cx: &mut Context<Self>) {
        let asked = (self.open_calls(&Place::This, agent).into_iter().next())
            .filter(|call| call.kind != CallKind::Look)
            .and_then(|call| Some((call.id.clone(), call.page.as_ref()?.id.clone())));
        match asked {
            Some((call, page)) => self.open_call_page_on_its_desk(&call, &page, cx),
            None => self.open_agent(agent, cx),
        }
    }

    /// The calls actively waiting on the person on every core this window reaches, each with where
    /// it waits, newest first.
    pub(crate) fn calls_everywhere(&self) -> Vec<(Place, &PersonCall)> {
        let mut open: Vec<(Place, &PersonCall)> = (self.reached_views())
            .flat_map(|(place, view)| {
                (view.calls.iter())
                    .filter(|call| {
                        call.state == CallState::Open && !call.snoozed() && !call.is_forwarded()
                    })
                    .map(move |call| (place.clone(), call))
            })
            .collect();
        open.sort_by_key(|(_, call)| std::cmp::Reverse(call.raised_at));
        open
    }

    /// The snoozed calls on every core this window reaches, soonest to resurface first (newest
    /// first on ties).
    pub(crate) fn snoozed_everywhere(&self) -> Vec<(Place, &PersonCall)> {
        let mut snoozed: Vec<(Place, &PersonCall)> = (self.reached_views())
            .flat_map(|(place, view)| {
                (view.calls.iter())
                    .filter(|call| call.snoozed())
                    .map(move |call| (place.clone(), call))
            })
            .collect();
        snoozed.sort_by_key(|(_, call)| (call.snoozed_until, std::cmp::Reverse(call.raised_at)));
        snoozed
    }

    /// How many active calls wait on the person on every core this window reaches.
    fn count_everywhere(&self) -> usize {
        (self.reached_views())
            .flat_map(|(_, view)| &view.calls)
            .filter(|call| call.state == CallState::Open && !call.snoozed() && !call.is_forwarded())
            .count()
    }

    /// How many calls are snoozed on every core this window reaches.
    fn snoozed_count_everywhere(&self) -> usize {
        (self.reached_views())
            .flat_map(|(_, view)| &view.calls)
            .filter(|call| call.snoozed())
            .count()
    }

    pub(crate) fn reached_views(&self) -> impl Iterator<Item = (Place, &DeviceView)> {
        self.views().filter(|(place, _)| self.feeds.reaches(place))
    }

    /// Where `call` waits, as a card names it: its project, and its host when that is not this one.
    fn call_place(&self, place: &Place, call: &PersonCall) -> CallPlace {
        let project = (self.view_at(place).into_iter())
            .flat_map(|view| &view.workspace.projects)
            .find(|project| project.path.to_string_lossy() == call.project)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| {
                let path = std::path::Path::new(&call.project);
                (path.file_name()).map_or_else(
                    || call.project.clone(),
                    |name| name.to_string_lossy().into_owned(),
                )
            });
        let host = match place {
            Place::This => None,
            Place::Account(host) => Some(self.host_name(host).to_string()),
        };
        CallPlace {
            project,
            host,
            host_kind: self.host_kind_at(place),
        }
    }

    /// The calls on the host at `place` that actively wait on the person and that agent `agent`'s
    /// chat lists, newest first.
    pub(crate) fn open_calls(&self, place: &Place, agent: &str) -> Vec<&PersonCall> {
        self.view_at(place)
            .map_or_else(Vec::new, |view| open_in(&view.calls, agent))
    }

    /// The snoozed calls on the host at `place` that agent `agent`'s chat lists, soonest first.
    pub(crate) fn snoozed_calls(&self, place: &Place, agent: &str) -> Vec<&PersonCall> {
        self.view_at(place)
            .map_or_else(Vec::new, |view| snoozed_in(&view.calls, agent))
    }

    /// The forwarded calls on the host at `place` waiting on teammates that agent `agent`'s chat lists.
    pub(crate) fn forwarded_calls(&self, place: &Place, agent: &str) -> Vec<&PersonCall> {
        self.view_at(place)
            .map_or_else(Vec::new, |view| forwarded_in(&view.calls, agent))
    }

    /// The calls agent `agent`'s chat lists, as the core places them, newest first, and those
    /// answered since its chat's last row.
    pub(crate) fn calls_of(&self, place: &Place, agent: &str, last_row: u64) -> CallsOf {
        let Some(view) = self.view_at(place) else {
            return CallsOf::default();
        };
        let mut of = CallsOf::default();
        for call in (view.calls.iter()).filter(|call| listed_in(call, agent)) {
            match call.state {
                CallState::Open if !call.snoozed() && !call.is_forwarded() => {
                    of.open.push(call.clone())
                }
                CallState::Open => {}
                _ if settled_at(call) >= last_row => of.settled.push(call.clone()),
                _ => {}
            }
        }
        of.open
            .sort_by_key(|call| std::cmp::Reverse(call.raised_at));
        of.settled.sort_by_key(settled_at);
        of
    }

    /// The call agent `agent`'s chat answers when the person presses a key there, on the
    /// host at `place`: the one chosen in the title bar's list while it waits on the agent, else the
    /// oldest, drawn nearest the composer.
    pub(crate) fn waiting_call(&self, place: &Place, agent: &str, cx: &App) -> Option<&PersonCall> {
        let opened = self.calls.read(cx).opened.clone();
        let open = (self.view_at(place)?.calls.iter()).filter(|call| {
            call.state == CallState::Open
                && !call.snoozed()
                && !call.is_forwarded()
                && waits(call, agent)
        });
        answered_in_chat(open, opened.as_deref())
    }

    /// The calls on the host at `place` that agent `agent` actively waits on or its chat lists.
    pub(crate) fn calls_held<'a>(
        &'a self,
        place: &Place,
        agent: &'a str,
    ) -> impl Iterator<Item = &'a PersonCall> {
        (self.view_at(place).into_iter())
            .flat_map(|view| &view.calls)
            .filter(move |call| {
                call.state == CallState::Open
                    && !call.snoozed()
                    && !call.is_forwarded()
                    && (waits(call, agent) || listed_in(call, agent))
            })
    }

    /// The call `id` on the host at `place` that agent `agent` waits on, when its own chat does
    /// not list it.
    pub(crate) fn waits_elsewhere(
        &self,
        place: &Place,
        id: &str,
        agent: &str,
    ) -> Option<&PersonCall> {
        (self.view_at(place)?.calls.iter())
            .find(|call| call.id == id && waits(call, agent) && !listed_in(call, agent))
    }

    /// Lets go of the cards and the composers of calls answered or gone, and of the composers of
    /// desks gone, once a core's view says so.
    pub(crate) fn keep_cards(&mut self, cx: &mut Context<Self>) {
        let open: HashSet<&str> = (self.views())
            .flat_map(|(_, view)| view.calls.iter())
            .filter(|call| call.state == CallState::Open)
            .map(|call| call.id.as_str())
            .collect();
        self.calls.update(cx, |cards, _| cards.keep(&open));
        let closed: Vec<String> = (self.chats.replies.keys())
            .filter(|owner| match reply::About::of(owner) {
                Some(reply::About::Call(id)) => !open.contains(id),
                Some(reply::About::Page { agent, .. }) => self.agent_by_id(agent).is_none(),
                None => true,
            })
            .cloned()
            .collect();
        for owner in closed {
            self.chats.replies.remove(&owner);
        }
    }

    /// A key on call `id`'s card. Return answers it, as Go with this does; the rest choose its
    /// rows, unless its field holds the keys. Says whether the card took it.
    pub(crate) fn press_call(
        &mut self,
        id: &str,
        press: Press,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, call)) = self.call_at(id) else {
            return false;
        };
        let call = call.clone();
        let cards = self.calls.clone();
        if press == Press::Pick {
            self.go_with(id, cx);
            return true;
        }
        if cards.read(cx).field_focused(id, window, cx) {
            return false;
        }
        cards.update(cx, |cards, cx| cards.press(&call, press, cx))
    }

    /// Answers call `id` with what its card holds.
    pub(crate) fn go_with(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((_, call)) = self.call_at(id) else {
            return;
        };
        let Some(params) = self.calls.read(cx).answer(call, cx) else {
            return;
        };
        self.send_answer(params, cx);
    }

    /// Clears each open look call that shows page `id`, now the person has opened it.
    pub(crate) fn saw_page(&mut self, id: &str, cx: &mut Context<Self>) {
        let looks: Vec<String> = (self.calls_everywhere().into_iter())
            .filter(|(_, call)| call.kind == CallKind::Look)
            .filter(|(_, call)| call.pages().any(|page| page.id == id))
            .map(|(_, call)| call.id.clone())
            .collect();
        for look in looks {
            self.seen_look(&look, cx);
        }
    }

    /// Answers look call `id` as seen.
    pub(crate) fn seen_look(&mut self, id: &str, cx: &mut Context<Self>) {
        let params = AnswerCallParams {
            id: id.to_owned(),
            option: Some(LOOK_SEEN.to_owned()),
            ..AnswerCallParams::default()
        };
        self.send_answer(params, cx);
    }

    /// Answers a do call `id` as done.
    pub(crate) fn answer_call_done(&mut self, id: &str, cx: &mut Context<Self>) {
        let params = AnswerCallParams {
            id: id.to_owned(),
            option: Some(DO_DONE.to_owned()),
            ..AnswerCallParams::default()
        };
        self.send_answer(params, cx);
    }

    /// Opens the page look call `id` shows, which clears it.
    pub(crate) fn open_look(&mut self, id: &str, cx: &mut Context<Self>) {
        let shown = (self.call_at(id)).and_then(|(_, call)| Some(call.page.as_ref()?.id.clone()));
        match shown {
            Some(page) => self.open_call_page(id, &page, cx),
            None => self.seen_look(id, cx),
        }
    }

    /// Sends the answer `params` holds with a 3-second Undo window before dispatching to the core.
    pub(crate) fn commit_call_undoable(
        &mut self,
        params: AnswerCallParams,
        outcome_label: String,
        toast_msg: String,
        cx: &mut Context<Self>,
    ) {
        let id = params.id.clone();
        let Some((place, call)) = self.call_at(&id) else {
            return;
        };
        let title = prose::plain_name(call);
        let cards = self.calls.clone();
        if cards.read(cx).sending(&id) || cards.read(cx).is_pending(&id) {
            return;
        }
        let dispatch_id = id.clone();
        let dispatch_params = params.clone();
        let timer = cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = bench.update(cx, |bench, cx| {
                let still_pending = bench.calls.update(cx, |cards, cx| {
                    let removed = cards.pending.remove(&dispatch_id).is_some();
                    if removed {
                        cx.notify();
                    }
                    removed
                });
                if still_pending {
                    bench.send_answer(dispatch_params, cx);
                }
            });
        });
        cards.update(cx, |cards, cx| {
            cards
                .pending
                .insert(id.clone(), PendingCommit { _timer: timer });
            cards.record_outcome(
                DeckOutcome {
                    id: id.clone(),
                    title,
                    label: outcome_label,
                    later: false,
                    place: place.clone(),
                },
                cx,
            );
        });
        let (handle, undo_id) = (cx.entity().downgrade(), id);
        self.notify(
            crate::toast::undoable(toast_msg, move |_, cx| {
                let _ = handle.update(cx, |bench, cx| bench.undo_call(&undo_id, cx));
            }),
            cx,
        );
    }

    pub(crate) fn undo_call(&mut self, id: &str, cx: &mut Context<Self>) {
        let (cancelled_pending, snoozed_outcome) = self.calls.update(cx, |cards, cx| {
            let cancelled = cards.pending.remove(id).is_some();
            let outcome = cards
                .session_outcomes
                .iter()
                .position(|item| item.id == id)
                .map(|ix| cards.session_outcomes.remove(ix));
            if cancelled || outcome.is_some() {
                cards.opened = Some(id.to_owned());
                cx.notify();
            }
            (cancelled, outcome)
        });
        if cancelled_pending {
            self.notify(crate::toast::info(t!("Undone")), cx);
            return;
        }
        if let Some(outcome) = snoozed_outcome.filter(|item| item.later) {
            self.snooze_call_at(outcome.place, outcome.id, None, false, cx);
            self.notify(
                crate::toast::info(t!("{title} is back on the deck", title = outcome.title)),
                cx,
            );
            return;
        }
        self.notify(crate::toast::info(t!("Already sent")), cx);
    }

    /// Snoozes call `id` from the Story Deck, recording it in the deck session for All clear + Undo.
    pub(crate) fn snooze_call_deck(
        &mut self,
        id: &str,
        until: u64,
        label: String,
        toast_msg: String,
        cx: &mut Context<Self>,
    ) {
        let Some((place, call)) = self.call_at(id) else {
            return;
        };
        let title = prose::plain_name(call);
        let id_owned = id.to_owned();
        self.calls.update(cx, |cards, cx| {
            cards.record_outcome(
                DeckOutcome {
                    id: id_owned.clone(),
                    title,
                    label,
                    later: true,
                    place: place.clone(),
                },
                cx,
            );
        });
        self.snooze_call_at(place, id_owned.clone(), Some(until), false, cx);
        let handle = cx.entity().downgrade();
        self.notify(
            crate::toast::undoable(toast_msg, move |_, cx| {
                let _ = handle.update(cx, |bench, cx| bench.undo_call(&id_owned, cx));
            }),
            cx,
        );
    }

    /// Sends the answer `params` holds, once, its card sending until the core replies.
    fn send_answer(&mut self, params: AnswerCallParams, cx: &mut Context<Self>) {
        let id = params.id.clone();
        let Some((place, _)) = self.call_at(&id) else {
            return;
        };
        let cards = self.calls.clone();
        if cards.read(cx).sending(&id) {
            return;
        }
        cards.update(cx, |cards, cx| {
            cards.sending.insert(id.clone());
            cx.notify();
        });
        let asked = Target::new(&self.asks, place).request_typed::<call::AnswerCall>(params);
        cx.spawn(async move |bench, cx| {
            let failed = asked.await.err();
            bench
                .update(cx, |bench, cx| {
                    bench.calls.update(cx, |cards, cx| {
                        cards.sending.remove(&id);
                        cx.notify();
                    });
                    if let Some(error) = failed {
                        bench.notify(crate::toast::error(error), cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Snoozes call `id` until `until`, or unsnoozes it immediately with none.
    pub(crate) fn snooze_call(&mut self, id: &str, until: Option<u64>, cx: &mut Context<Self>) {
        let Some((place, _)) = self.call_at(id) else {
            return;
        };
        self.snooze_call_at(place, id.to_owned(), until, true, cx);
    }

    fn snooze_call_at(
        &mut self,
        place: Place,
        id: String,
        until: Option<u64>,
        notify: bool,
        cx: &mut Context<Self>,
    ) {
        if until.is_some() && self.calls.read(cx).opened.as_deref() == Some(id.as_str()) {
            self.calls.update(cx, |cards, cx| {
                cards.opened = None;
                cx.notify();
            });
        }
        let asked = Target::new(&self.asks, place.clone()).request_typed::<call::SnoozeCall>(
            SnoozeCallParams {
                id: id.clone(),
                until,
            },
        );
        if notify {
            match until {
                Some(until) => {
                    let (handle, undo_place, undo_id) =
                        (cx.entity().downgrade(), place.clone(), id.clone());
                    self.notify(
                        crate::toast::undoable(
                            t!("Snoozed until {time}", time = ui::time::clock(until)),
                            move |_, cx| {
                                let _ = handle.update(cx, |bench, cx| {
                                    bench.snooze_call_at(
                                        undo_place.clone(),
                                        undo_id.clone(),
                                        None,
                                        false,
                                        cx,
                                    );
                                });
                            },
                        ),
                        cx,
                    );
                }
                None => self.notify(crate::toast::info(t!("Unsnoozed")), cx),
            }
        }
        cx.spawn(async move |bench, cx| {
            if let Err(error) = asked.await {
                bench
                    .update(cx, |bench, cx| {
                        bench.notify(crate::toast::error(error), cx);
                    })
                    .ok();
            }
        })
        .detach();
    }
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

fn settled_at(call: &PersonCall) -> u64 {
    (call.outcome.as_ref().map(|outcome| outcome.at))
        .or(call.answer.as_ref().map(|answer| answer.at))
        .unwrap_or(call.raised_at)
}

/// The asker's own face, or its agent's mark; the chief wears Sikemux's.
fn asker_mark(bench: &Workbench, call: &PersonCall, size: f32, cx: &App) -> AnyElement {
    if call.asker.chief {
        return ui::chief_mark(size);
    }
    match bench.agent_by_id(&call.asker.agent_id) {
        Some(agent) => agent.mark(size, cx),
        None => ui::mark(&call.asker.cli, size, cx),
    }
}

/// What a card answers through: the core of its call, the cards' store and the window's store.
#[derive(Clone, Copy)]
struct Through<'a> {
    target: &'a Target,
    cards: &'a Entity<Cards>,
    bench: &'a WeakEntity<Workbench>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TabTakeoverState {
    Waiting,
    Projected,
    Remote(String, sikemux_view::device::HostKind),
}

fn tab_takeover_state(
    bench: &Workbench,
    place: &Place,
    tab: &CallTab,
    cx: &App,
) -> TabTakeoverState {
    match place {
        Place::Account(host) => TabTakeoverState::Remote(
            bench.host_name(host).to_string(),
            bench.host_kind_by_key(host),
        ),
        Place::This => match bench.desks.read(cx).projected_to(&tab.tab_id) {
            Some(_) => TabTakeoverState::Projected,
            None => TabTakeoverState::Waiting,
        },
    }
}

fn normalized_web_site(raw: &str) -> Option<(String, Option<u16>)> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let host = host
        .strip_prefix("www.")
        .filter(|rest| rest.contains('.'))
        .unwrap_or(&host)
        .to_owned();
    (!host.is_empty()).then_some((host, parsed.port()))
}

fn same_site_url(a: &str, b: &str) -> bool {
    match (normalized_web_site(a), normalized_web_site(b)) {
        (Some(site_a), Some(site_b)) => site_a == site_b,
        _ => a.trim() == b.trim(),
    }
}

fn same_site_as_tab(tab: &CallTab, live_url: Option<&str>, link_url: &str) -> bool {
    same_site_url(&tab.url, link_url)
        || live_url
            .filter(|url| !url.trim().is_empty())
            .is_some_and(|url| same_site_url(url, link_url))
}

fn live_tab_url(tab: &CallTab, through: Through, cx: &App) -> Option<String> {
    if !matches!(through.target.place(), Place::This) {
        return None;
    }
    let workbench = through.bench.upgrade()?;
    let live = workbench
        .read(cx)
        .desks
        .read(cx)
        .live_tab(&tab.agent_id, &tab.tab_id)?;
    (!live.url.is_empty()).then(|| live.url.clone())
}

fn tab_host_label(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| {
            let host = parsed.host_str()?;
            let path = parsed.path();
            if path.is_empty() || path == "/" {
                Some(host.to_owned())
            } else {
                Some(format!("{host}{path}"))
            }
        })
        .unwrap_or_else(|| url.to_owned())
}

fn profile_badge(name: String, t: &Tokens) -> gpui_kit::Div {
    div()
        .h(px(19.))
        .px(px(6.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .rounded(radius_2())
        .bg(t.surface_hover)
        .border(crate::theme::border())
        .border_color(t.border)
        .text_size(theme::ui_text(11.))
        .text_color(t.text_secondary)
        .child(ui::icon(Icon::User, 10.).text_color(t.text_tertiary))
        .child(name)
}

/// Option A live tab tile shared by the Calls page and the title-bar popover card.
fn tab_tile(
    id: SharedString,
    call: &PersonCall,
    tab: &CallTab,
    dismiss: Option<&crate::ui::list_picker::Dismiss>,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let (state, title, url, profile) = through
        .bench
        .upgrade()
        .map(|workbench| {
            let bench = workbench.read(cx);
            let state = tab_takeover_state(bench, through.target.place(), tab, cx);
            let live = matches!(through.target.place(), Place::This)
                .then(|| bench.desks.read(cx).live_tab(&tab.agent_id, &tab.tab_id))
                .flatten();
            let url = live
                .map(|live| live.url.clone())
                .filter(|url| !url.is_empty())
                .unwrap_or_else(|| tab.url.clone());
            let title = live
                .map(|live| live.title.clone())
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| tab_host_label(&url));
            let profile_id = live
                .and_then(|live| live.profile_id.as_deref())
                .or(tab.profile_id.as_deref());
            let profile = bench.non_default_profile_name(profile_id);
            (state, title, url, profile)
        })
        .unwrap_or_else(|| {
            (
                TabTakeoverState::Waiting,
                tab_host_label(&tab.url),
                tab.url.clone(),
                None,
            )
        });
    let host = tab_host_label(&url);
    let show_host = host != title;
    let mark = crate::chat::link::service_mark(&url).unwrap_or(Icon::Globe);
    let status = match &state {
        TabTakeoverState::Waiting => div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_tertiary)
            .child(div().size(px(6.)).rounded_full().bg(t.warn))
            .child(t!("Waiting"))
            .into_any_element(),
        TabTakeoverState::Projected => div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_secondary)
            .child(div().size(px(6.)).rounded_full().bg(t.live))
            .child(t!("On your desk now"))
            .into_any_element(),
        TabTakeoverState::Remote(host_name, kind) => div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_tertiary)
            .child(ui::icon(crate::hosts::host_icon(*kind), 11.).text_color(t.text_tertiary))
            .child(t!("On {host}", host = host_name))
            .into_any_element(),
    };
    let row = div()
        .w_full()
        .min_h(px(40.))
        .px(px(12.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(theme::radius_3())
        .border(crate::theme::border())
        .border_color(t.border)
        .bg(t.surface_composer)
        .child(ui::icon(mark, 14.).text_color(t.text_secondary).flex_none())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(SPACE_2)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(title),
                )
                .when(show_host, |row| {
                    row.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::ui_text(11.5))
                            .text_color(t.text_tertiary)
                            .child(host),
                    )
                }),
        )
        .children(profile.map(|name| profile_badge(name, t)))
        .child(status);
    if matches!(state, TabTakeoverState::Remote(..)) {
        return row.into_any_element();
    }
    let hover = t.surface_hover;
    let bench = through.bench.clone();
    let call_id = call.id.clone();
    let dismiss = dismiss.cloned();
    BaseButton::new(id)
        .w_full()
        .rounded(theme::radius_3())
        .hover(move |style| style.bg(hover))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            if let Some(dismiss) = &dismiss {
                dismiss(window, cx);
            }
            bench
                .update(cx, |bench, cx| bench.take_over_call_tab(&call_id, cx))
                .ok();
        })
        .child(row)
        .into_any_element()
}

/// The pages a call names, as the rows a chat shows for pages, framed under `id`: a click opens
/// one on the desk in front and closes the popover that held the row, if `dismiss` is how.
fn linked_page(
    id: SharedString,
    call: &PersonCall,
    dismiss: Option<&crate::ui::list_picker::Dismiss>,
    through: Through,
    cx: &mut App,
) -> Option<AnyElement> {
    let Through {
        target,
        cards,
        bench,
    } = through;
    let owner = call.about.as_ref().unwrap_or(&call.asker);
    let rows: Vec<AnyElement> = (call.pages().enumerate())
        .map(|(at, page)| {
            let (picture, load) = {
                let cards = cards.read(cx);
                (
                    cards.page_picture_cached(&page.id),
                    cards.needs_page_picture(&page.id),
                )
            };
            if load {
                let (cards, id, target) = (cards.clone(), page.id.clone(), target.clone());
                cx.defer(move |cx| {
                    cards.update(cx, |cards, cx| cards.load_page_picture(&id, &target, cx));
                });
            }
            let place = t!("@{name}'s artifact", name = owner.name).into();
            let open: crate::chat::page::Opens = {
                let (bench, call, page) = (bench.clone(), call.id.clone(), page.id.clone());
                let dismiss = dismiss.cloned();
                std::rc::Rc::new(move |window, cx| {
                    if let Some(dismiss) = &dismiss {
                        dismiss(window, cx);
                    }
                    let _ = bench.update(cx, |bench, cx| bench.open_call_page(&call, &page, cx));
                })
            };
            let page = sikemux_view::chat::PageRef {
                id: page.id.clone(),
                title: page.title.clone(),
            };
            crate::chat::page::tab_row(&page, picture, place, at > 0, open, cx)
        })
        .collect();
    (!rows.is_empty()).then(|| crate::chat::page::tab_frame(id, rows, cx))
}

/// The card of `call`: who asks, the question, its context and pictures, the options with the
/// field under them, the point against, and the footer that answers it.
fn card(
    call: &PersonCall,
    dismiss: crate::ui::list_picker::Dismiss,
    through: Through,
    prose: &prose::Prose<'_>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Through {
        target,
        cards,
        bench,
    } = through;
    let t = Tokens::get(cx).clone();
    let (field, chosen, sending) = {
        let cards = cards.read(cx);
        (
            cards.held_field(&call.id),
            cards.chosen(call),
            cards.sending(&call.id),
        )
    };
    if field.is_none() {
        let (cards, call) = (cards.clone(), call.clone());
        window.defer(cx, move |window, cx| {
            cards.update(cx, |cards, cx| {
                if cards.held_field(&call.id).is_none() {
                    cards.field(&call, window, cx);
                    cx.notify();
                }
            });
        });
    }
    let typed = field
        .as_ref()
        .is_some_and(|field| !field.read(cx).value().trim().is_empty());
    let who = who(
        call,
        through,
        snoozed_pill(call, &t).map(|pill| div().ml_auto().child(pill).into_any_element()),
        cx,
    );
    let question = prose
        .question("call", &call.id, SPACE_2, None, window, cx)
        .mt(SPACE_2)
        .mb(px(3.));
    let pages = SharedString::from(format!("call-pages-{}", call.id));
    let page = linked_page(pages, call, Some(&dismiss), through, cx)
        .map(|page| div().mt(SPACE_3_PX).child(page));
    let tab_row = call.tab.as_ref().map(|tab| {
        div().mt(SPACE_2).child(tab_tile(
            SharedString::from(format!("call-tab-{}", call.id)),
            call,
            tab,
            Some(&dismiss),
            through,
            &t,
            cx,
        ))
    });
    let context = prose.rendered.context.as_ref().map(|context| {
        prose
            .selectable(prose::block(
                prose.pen.markdown(
                    SharedString::from(format!("call-context-{}", call.id)),
                    context,
                    window,
                    cx,
                ),
                None,
            ))
            .when(prose.rendered.body.is_some(), |box_| box_.mt(SPACE_1))
    });
    let evidence_lines: Vec<gpui_kit::Div> = prose
        .rendered
        .evidence
        .iter()
        .enumerate()
        .map(|(ix, evidence)| {
            prose
                .selectable(prose::block(
                    prose.pen.markdown_with(
                        &prose.styles.evidence,
                        SharedString::from(format!("call-evidence-{ix}-{}", call.id)),
                        evidence,
                        window,
                        cx,
                    ),
                    None,
                ))
                .mt(SPACE_1)
        })
        .collect();
    let options_pictured =
        !call.secret && call.options.iter().any(|option| option.picture.is_some());
    let pictures = match options_pictured {
        true => Some(strip(call, &chosen, cards, bench, &t)),
        false => {
            let shown: Vec<(&str, String)> = (call.evidence.iter())
                .filter_map(|evidence| Some((evidence.picture.as_deref()?, evidence.what.clone())))
                .take(2)
                .collect();
            let width = match shown.len() > 1 {
                true => (EVIDENCE_WIDTH - 6.) / 2.,
                false => EVIDENCE_WIDTH,
            };
            (!shown.is_empty()).then(|| {
                div()
                    .w_full()
                    .h(px(EVIDENCE_HEIGHT))
                    .flex()
                    .gap(px(6.))
                    .children(shown.into_iter().enumerate().map(|(ix, (path, what))| {
                        let (ratio, load) = {
                            let cards = cards.read(cx);
                            (cards.ratio_cached(path), cards.needs_ratio(path))
                        };
                        if load {
                            let (cards, path) = (cards.clone(), path.to_owned());
                            cx.defer(move |cx| {
                                cards.update(cx, |cards, cx| cards.load_ratio(&path, cx));
                            });
                        }
                        let fill = match ratio {
                            Some(ratio) => Fill::Top(ratio, width),
                            None => Fill::Cover,
                        };
                        let label = label_words(&what).map(picture_label);
                        picture(
                            SharedString::from(format!("call-evidence-{}-{ix}", call.id)),
                            path,
                            what,
                            fill,
                            bench,
                            &t,
                        )
                        .w(px(width))
                        .h_full()
                        .children(label)
                    }))
                    .into_any_element()
            })
        }
    };
    let rows =
        (call.options.iter()).map(|option| option_row(call, option, &chosen, sending, cards, &t));
    let hint = note_hint(call, &chosen);
    let note = match &field {
        Some(field) => {
            let focused = field.read(cx).focus_handle(cx).is_focused(window);
            note_row(field, hint, focused || typed, !call.options.is_empty(), &t).into_any_element()
        }
        None => div()
            .h(px(crate::theme::dense(ROW_HEIGHT)))
            .bg(t.surface_sunken)
            .into_any_element(),
    };
    let block = answers(rows, note, &t);
    let kept = kept_line(call, &t);
    let against = prose.against_row(
        SharedString::from(format!("call-against-{}", call.id)),
        window,
        cx,
    );
    let action_open = cards.read(cx).action_open(&call.id);
    let runs = call
        .action
        .as_ref()
        .map(|action| what_runs(call, action, action_open, cards, &t));
    let ready = !chosen.is_empty() || typed;
    let not_doing_picked = chosen.iter().any(|id| id == DO_NOT_DOING);
    let takeover_state = call.tab.as_ref().and_then(|tab| {
        bench
            .upgrade()
            .map(|strong| tab_takeover_state(strong.read(cx), target.place(), tab, cx))
    });
    let go = go_button(
        call,
        t!("Go with this").into(),
        ready,
        sending,
        bench,
        Workbench::go_with,
    );
    let (owner, bench_chat, agent) = (target.clone(), bench.clone(), call.desk().to_owned());
    let open_chat = {
        let dismiss = dismiss.clone();
        Button::new(
            SharedString::from(format!("call-chat-{}", call.id)),
            t!("Open chat"),
            Variant::Ghost,
        )
        .icon(Icon::Message)
        .sized(26., 9., 12.)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            dismiss(window, cx);
            bench_chat
                .update(cx, |bench, cx| {
                    bench.open_agent_from(&agent, owner.clone(), cx)
                })
                .ok();
        })
    };
    let buttons = match (call.kind, call.tab.as_ref(), takeover_state) {
        (CallKind::Do, Some(_), Some(TabTakeoverState::Waiting)) if !not_doing_picked => {
            let (bench_take, id_take, dismiss_take) =
                (bench.clone(), call.id.clone(), dismiss.clone());
            let take_over = Button::new(
                SharedString::from(format!("call-takeover-{}", call.id)),
                t!("Take over tab"),
                Variant::Primary,
            )
            .icon(Icon::Hand)
            .sized(26., 11., 12.)
            .disabled(sending)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                dismiss_take(window, cx);
                bench_take
                    .update(cx, |bench, cx| bench.take_over_call_tab(&id_take, cx))
                    .ok();
            });
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .child(open_chat)
                .child(take_over)
        }
        (CallKind::Do, Some(tab), Some(TabTakeoverState::Projected)) if !not_doing_picked => {
            let (bench_ret, owner_ret, tab_ret) =
                (bench.clone(), tab.agent_id.clone(), tab.tab_id.clone());
            let (bench_done, id_done, owner_done, tab_done, dismiss_done) = (
                bench.clone(),
                call.id.clone(),
                tab.agent_id.clone(),
                tab.tab_id.clone(),
                dismiss.clone(),
            );
            let return_btn = Button::new(
                SharedString::from(format!("call-return-{}", call.id)),
                t!("Return unfinished"),
                Variant::Ghost,
            )
            .sized(26., 9., 12.)
            .disabled(sending)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                bench_ret
                    .update(cx, |bench, cx| {
                        bench.return_takeover_unfinished(&owner_ret, &tab_ret, cx)
                    })
                    .ok();
            });
            let done_btn = Button::new(
                SharedString::from(format!("call-done-{}", call.id)),
                t!("Done"),
                Variant::Primary,
            )
            .icon(Icon::Check)
            .sized(26., 11., 12.)
            .disabled(sending)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                dismiss_done(window, cx);
                bench_done
                    .update(cx, |bench, cx| {
                        bench.finish_takeover(Some(&id_done), &owner_done, &tab_done, cx)
                    })
                    .ok();
            });
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .child(open_chat)
                .child(return_btn)
                .child(done_btn)
        }
        _ => div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .child(open_chat)
            .child(go),
    };
    let snooze = snooze_control(call, bench, "call-card", 26., cx);
    let foot = div()
        .mt(px(14.))
        .flex()
        .items_center()
        .justify_between()
        .gap(SPACE_2)
        .child(snooze)
        .child(buttons);
    div()
        .p(px(10.))
        .flex()
        .flex_col()
        .child(who)
        .child(question)
        .children(tab_row)
        .children(context)
        .children(page)
        .children(evidence_lines)
        .map(|card| match pictures {
            Some(pictures) => card
                .child(div().mt(SPACE_3_PX).child(pictures))
                .child(div().h(px(14.))),
            None => card.child(div().h(SPACE_3_PX)),
        })
        .child(block)
        .children(kept)
        .children(against.map(|against| div().mt(SPACE_3_PX).child(against)))
        .children(runs)
        .child(foot)
        .into_any_element()
}

const SPACE_3_PX: gpui_kit::Pixels = theme::SPACE_3;

/// Who asks `call`, how long ago, and whom it is about, with `tail` at the end of the line.
fn who(
    call: &PersonCall,
    through: Through,
    tail: Option<AnyElement>,
    cx: &mut App,
) -> gpui_kit::Div {
    let Through { target, bench, .. } = through;
    let t = Tokens::get(cx).clone();
    let asker = (bench.upgrade())
        .map(|strong| asker_mark(strong.read(cx), call, 13., cx))
        .unwrap_or_else(|| ui::mark(&call.asker.cli, 13., cx));
    div()
        .h(px(FACE))
        .flex()
        .items_center()
        .gap(px(7.))
        .text_size(theme::ui_text(12.))
        .text_color(t.text_tertiary)
        .child(crate::chat::agent_pill_of(
            &call.asker.agent_id,
            &call.asker.name,
            asker,
            12.,
            target.clone(),
            bench,
            cx,
        ))
        .when_some(call.from_person.as_ref(), |who, person| {
            who.child(div().text_color(t.text_disabled).child("·"))
                .child(teammate_chip(
                    person,
                    true,
                    bench.upgrade().as_ref().map(|strong| strong.read(cx)),
                    cx,
                ))
        })
        .child(div().text_color(t.text_disabled).child("·"))
        .child(ui::time::age(call.raised_at))
        .when_some(call.about.as_ref(), |who, about| {
            who.child(div().text_color(t.text_disabled).child("·"))
                .child(t!("about"))
                .child(crate::chat::agent_pill_of(
                    &about.agent_id,
                    &about.name,
                    ui::mark(&about.cli, 13., cx),
                    12.,
                    target.clone(),
                    bench,
                    cx,
                ))
        })
        .children(tail)
}

/// Why the call came up, in the asker's words.
fn context_words(call: &PersonCall) -> Option<String> {
    match &call.brief {
        Some(brief) => Some(format!(
            "{} {} {}",
            brief.tried, brief.shows, brief.cannot_undo
        )),
        None => call.context.clone(),
    }
}

/// One option of `call` as a row that chooses it, with the chief's pick marked.
fn option_row(
    call: &PersonCall,
    option: &sikemux_view::calls::CallOption,
    chosen: &[String],
    sending: bool,
    cards: &Entity<Cards>,
    t: &Tokens,
) -> AnyElement {
    let on = chosen.contains(&option.id);
    let key = radio(on, t);
    let pick = (call.pick.as_ref() == Some(&option.id)).then(|| pick_mark(t).ml_auto().pl(SPACE_2));
    let label = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().child(selectable::plain(
            SharedString::from(format!("call-label-{}-{}", call.id, option.id)),
            option.label.clone(),
        )))
        .children(option.detail.clone().map(|detail| {
            div()
                .text_size(theme::ui_text(11.5))
                .line_height(relative(1.4))
                .text_color(t.text_tertiary)
                .child(selectable::plain(
                    SharedString::from(format!("call-detail-{}-{}", call.id, option.id)),
                    detail,
                ))
        }));
    let (cards, call) = (cards.clone(), call.clone());
    let option = option.id.clone();
    let hover = t.surface_hover;
    BaseButton::new(SharedString::from(format!("call-{}-{option}", call.id)))
        .w_full()
        .min_h(px(crate::theme::dense(ROW_HEIGHT)))
        .py(px(7.))
        .px(SPACE_3_PX)
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(theme::ui_text(13.))
        .text_color(t.text_primary)
        .disabled(sending)
        .map(|row| match on {
            true => row.bg(t.surface_chosen),
            false => row.hover(move |style| style.bg(hover)),
        })
        .on_click(move |click, window, cx| {
            cx.stop_propagation();
            if selectable::selected_by(click, window, cx) {
                return;
            }
            cards.update(cx, |cards, cx| cards.choose(&call, &option, cx));
        })
        .child(key)
        .child(label)
        .children(pick)
        .into_any_element()
}

/// The options as one bordered block of rows, with the note field as its last.
fn answers(
    rows: impl Iterator<Item = AnyElement>,
    note: impl IntoElement,
    t: &Tokens,
) -> gpui_kit::Div {
    let mut block = div()
        .flex()
        .flex_col()
        .border(crate::theme::border())
        .border_color(t.line)
        .rounded(px(8.))
        .overflow_hidden();
    for (ix, row) in rows.enumerate() {
        block = block.child(
            div()
                .when(ix > 0, |row| {
                    row.border_t(crate::theme::border()).border_color(t.line)
                })
                .child(row),
        );
    }
    block.child(note)
}

/// Says the person's words on a call for a secret reach only its asker.
fn kept_line(call: &PersonCall, t: &Tokens) -> Option<gpui_kit::Div> {
    call.secret.then(|| {
        div()
            .mt(SPACE_2)
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Shield, 11.).text_color(t.text_tertiary))
            .child(t!(
                "Kept private: @{name} reads it, and it never shows in the chat.",
                name = call.asker.name
            ))
    })
}

/// The chief's pick on an option.
fn pick_mark(t: &Tokens) -> gpui_kit::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .text_size(theme::ui_text(11.))
        .text_color(t.text_tertiary)
        .child(ui::chief_mark(12.))
        .child(t!("pick"))
}

fn note_hint(call: &PersonCall, chosen: &[String]) -> &'static str {
    match (chosen.is_empty(), call.secret) {
        (_, true) => t!("Type or paste it…"),
        (false, false) => t!("Add a note…"),
        (true, false) => t!("Or answer in your own words…"),
    }
}

/// The button that answers `call`, worded `words`: `go` sends what its card or its page holds.
fn go_button(
    call: &PersonCall,
    words: SharedString,
    ready: bool,
    sending: bool,
    bench: &WeakEntity<Workbench>,
    go: fn(&mut Workbench, &str, &mut Context<Workbench>),
) -> Button {
    let (bench, id) = (bench.clone(), call.id.clone());
    Button::new(
        SharedString::from(format!("call-go-{}", call.id)),
        words,
        Variant::Primary,
    )
    .sized(26., 11., 12.)
    .disabled(!ready || sending)
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        bench.update(cx, |bench, cx| go(bench, &id, cx)).ok();
    })
}

/// What a production call runs on a yes, folded under a row that opens it.
fn what_runs(
    call: &PersonCall,
    action: &str,
    open: bool,
    cards: &Entity<Cards>,
    t: &Tokens,
) -> impl IntoElement {
    let (cards, id) = (cards.clone(), call.id.clone());
    let hover = t.text_secondary;
    let row = BaseButton::new(SharedString::from(format!("call-runs-{}", call.id)))
        .flex()
        .justify_start()
        .items_center()
        .gap(SPACE_1H)
        .text_size(theme::ui_text(12.))
        .text_color(t.text_tertiary)
        .hover(move |style| style.text_color(hover))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cards.update(cx, |cards, cx| {
                if let Some(held) = cards.held.get_mut(&id) {
                    held.action_open = !held.action_open;
                }
                cx.notify();
            });
        })
        .child(
            ui::icon(Icon::Chevron, 10.)
                .text_color(t.text_tertiary)
                .when(open, |chevron| {
                    chevron.with_transformation(gpui_kit::Transformation::rotate(
                        gpui_kit::Radians(std::f32::consts::FRAC_PI_2),
                    ))
                }),
        )
        .child(t!("What runs"));
    let command = open.then(|| {
        div()
            .mt(SPACE_1H)
            .font_family(theme::mono_font())
            .text_size(theme::ui_text(12.))
            .line_height(relative(1.5))
            .text_color(t.text_secondary)
            .child(selectable::plain(
                SharedString::from(format!("call-action-{}", call.id)),
                action.to_owned(),
            ))
    });
    div().mt(SPACE_2).child(row).children(command)
}

/// The last row of the options: a note that goes with the option chosen, or with none chosen,
/// the person's own answer.
fn note_row(
    field: &Entity<InputState>,
    hint: &'static str,
    lit: bool,
    under_options: bool,
    t: &Tokens,
) -> impl IntoElement {
    let ring = Hsla {
        a: 0.55,
        ..t.accent
    };
    div()
        .h(px(crate::theme::dense(ROW_HEIGHT)))
        .px(SPACE_3_PX)
        .flex()
        .items_center()
        .gap(px(10.))
        .bg(t.surface_sunken)
        .when(under_options && !lit, |row| {
            row.border_t(crate::theme::border()).border_color(t.line)
        })
        .when(lit, |row| {
            row.border(crate::theme::border())
                .border_color(ring)
                .when(under_options, |row| row.rounded_b(px(7.)))
                .when(!under_options, |row| row.rounded(px(7.)))
        })
        .child(ui::icon(Icon::Pencil, 11.).text_color(match lit {
            true => t.text_tertiary,
            false => t.text_disabled,
        }))
        .child(hinted_field(field, hint, lit, t))
}

/// A call's field, with `hint` over it until it is `lit`.
fn hinted_field(
    field: &Entity<InputState>,
    hint: &'static str,
    lit: bool,
    t: &Tokens,
) -> gpui_kit::Div {
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .text_size(theme::ui_text(13.))
        .text_color(t.text_primary)
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .text_color(t.text_disabled)
                .when(lit, |hint| hint.invisible())
                .child(hint),
        )
        .child(
            // Its own key context keeps the chat's question keys off the field, so Return
            // answers this call, as Return in the composer sends.
            div().w_full().key_context("CallField").child(
                Input::new(field)
                    .appearance(false)
                    .bordered(false)
                    .p_0()
                    .text_size(theme::ui_text(13.)),
            ),
        )
}

/// The ring of an option on a call that takes one.
fn radio(on: bool, t: &Tokens) -> AnyElement {
    let ring = div().size(px(13.)).flex_none().rounded_full();
    match on {
        true => ring.border(px(4.)).border_color(t.accent).bg(t.on_accent),
        false => ring.border(px(1.5)).border_color(t.text_disabled),
    }
    .into_any_element()
}

/// How a picture fills its place on the card.
#[derive(Clone, Copy)]
enum Fill {
    /// All of it covered, cut evenly at the edges.
    Cover,
    /// All of the picture shown, with bars where its shape differs.
    Contain,
    /// From its top, as a page is read, given its width over its height and the width it
    /// fills: its full width, or wider when that would leave its place short.
    Top(f32, f32),
}

/// A picture on the card, which opens full size.
fn picture(
    id: SharedString,
    path: &str,
    title: String,
    fill: Fill,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let shown = Picture::File(PathBuf::from(path));
    let (bench, opened, title) = (bench.clone(), shown.clone(), SharedString::from(title));
    div()
        .id(id)
        .relative()
        .overflow_hidden()
        .rounded(px(8.))
        .bg(t.surface_sunken)
        .border(crate::theme::border())
        .border_color(t.line)
        .cursor_pointer()
        .child(match fill {
            Fill::Cover => img(shown.source_at(px(PICTURE_SIZE)))
                .size_full()
                .object_fit(ObjectFit::Cover),
            Fill::Contain => img(shown.source_at(px(PICTURE_SIZE)))
                .size_full()
                .object_fit(ObjectFit::Contain),
            Fill::Top(ratio, width) => {
                let height = (width / ratio).max(EVIDENCE_HEIGHT);
                img(shown.source_at(px(PICTURE_SIZE)))
                    .w(px(height * ratio))
                    .h(px(height))
            }
            .object_fit(ObjectFit::Cover),
        })
        .clicks(move |_, window, cx| {
            cx.stop_propagation();
            bench
                .update(cx, |bench, cx| {
                    bench.show_picture_titled(opened.clone(), title.clone(), window, cx)
                })
                .ok();
        })
}

/// An evidence item's own words, when they are short enough to be a name on its picture (Now,
/// New), else none.
fn label_words(words: &str) -> Option<String> {
    let trimmed = words.trim();
    let short = trimmed.chars().count() <= 20 && trimmed.split_whitespace().count() <= 3;
    (!trimmed.is_empty() && short).then(|| trimmed.to_owned())
}

/// A picture's name on its corner, such as Now and New on two evidence pages side by side.
fn picture_label(text: String) -> gpui_kit::Div {
    div()
        .absolute()
        .left(px(6.))
        .bottom(px(6.))
        .max_w(relative(0.9))
        .px(px(6.))
        .py(px(2.))
        .rounded(px(5.))
        .bg(gpui_kit::black().opacity(0.62))
        .text_color(gpui_kit::white())
        .text_size(theme::ui_text(11.))
        .font_weight(FontWeight::MEDIUM)
        .child(div().min_w_0().truncate().child(text))
}

/// A taste call's pictures, one per option: the chosen option's leads, large, and the others
/// wait beside it, smaller and dimmed; a click on one chooses it.
fn strip(
    call: &PersonCall,
    chosen: &[String],
    cards: &Entity<Cards>,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
) -> AnyElement {
    let lead = (chosen.first())
        .or(call.pick.as_ref())
        .and_then(|id| call.options.iter().position(|option| &option.id == id))
        .unwrap_or(0);
    let shown = |ix: usize, option: &sikemux_view::calls::CallOption| {
        let id = SharedString::from(format!("call-picture-{}-{ix}", call.id));
        let fill = if ix == lead {
            Fill::Contain
        } else {
            Fill::Cover
        };
        match option.picture.as_deref() {
            Some(path) => picture(id, path, option.label.clone(), fill, bench, t),
            None => div().id(id).rounded(px(8.)).bg(t.surface_sunken),
        }
    };
    let rest = (call.options.iter().enumerate())
        .filter(|(ix, _)| *ix != lead)
        .map(|(ix, option)| {
            let (cards, call, id) = (cards.clone(), call.clone(), option.id.clone());
            shown(ix, option)
                .flex_1()
                .w_full()
                .opacity(0.72)
                .clicks(move |_, _, cx| {
                    cx.stop_propagation();
                    cards.update(cx, |cards, cx| cards.choose(&call, &id, cx));
                })
        });
    div()
        .h(px(STRIP_HEIGHT))
        .flex()
        .gap(SPACE_1H)
        .children(call.options.get(lead).map(|option| {
            shown(lead, option)
                .w(px(STRIP_LEAD))
                .flex_none()
                .h_full()
                .border_color(t.border_strong)
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(SPACE_1H)
                .children(rest),
        )
        .into_any_element()
}

/// What came of a call, in one quiet line where its card stood: what the person said and what
/// it led to.
/// How the person answered `call`, as the line left in its place words it; never the words of a
/// call that keeps them private.
fn answer_words(call: &PersonCall, answer: &CallAnswer) -> String {
    let label = |id: &String| {
        (call.options.iter())
            .find(|option| &option.id == id)
            .map(|option| format!("“{}”", option.label))
    };
    let picked: Vec<String> = answer.option.iter().filter_map(label).collect();
    let private = call.secret && picked.is_empty();
    match (&answer.by, picked.is_empty(), private) {
        (_, _, true) => t!("You answered, kept private").to_owned(),
        (CallClient::Teammate { name, .. }, false, _) => t!(
            "{who} chose {options}",
            who = name,
            options = picked.join(", ")
        ),
        (CallClient::Teammate { name, .. }, true, _) => t!("{who} answered", who = name),
        (CallClient::Chat, ..) => t!("You answered in the chat").to_owned(),
        (_, false, _) => t!("You chose {options}", options = picked.join(", ")),
        (_, true, _) => t!("You answered in your own words").to_owned(),
    }
}

fn notice(call: &PersonCall, t: &Tokens) -> Option<AnyElement> {
    let answered = (call.answer.as_ref()).map(|answer| answer_words(call, answer));
    let outcome = call.outcome.as_ref().and_then(|outcome| {
        Some(match (outcome.result, outcome.healthy) {
            (CallResult::Shipped, Some(true)) => t!("shipped · healthy").to_owned(),
            (CallResult::Shipped, Some(false)) => t!("shipped · unhealthy").to_owned(),
            (CallResult::Shipped, None) => t!("shipped").to_owned(),
            (CallResult::NotShipped, _) => t!("not shipped").to_owned(),
            (CallResult::Failed, _) => t!("it failed").to_owned(),
            (CallResult::MayHaveRun, _) => t!("may have run, Sikemux restarted").to_owned(),
            (CallResult::Withdrawn, _) if outcome.why == Some(CallWhy::TakenBack) => {
                t!("@{name} took it back", name = call.asker.name)
            }
            (CallResult::Withdrawn, _) => {
                t!("@{name} went on without an answer", name = call.asker.name)
            }
            (CallResult::Heard | CallResult::HandedBack | CallResult::Unknown, _) => return None,
        })
    });
    let said = match (answered, outcome) {
        (Some(answered), Some(outcome)) => format!("{answered} · {outcome}"),
        (Some(said), None) | (None, Some(said)) => said,
        (None, None) => return None,
    };
    let lost = matches!(
        call.outcome.as_ref().map(|outcome| outcome.result),
        Some(CallResult::Failed)
    );
    Some(
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(12.))
            .text_color(t.text_tertiary)
            .child(
                ui::icon(if lost { Icon::Close } else { Icon::Check }, 11.)
                    .text_color(t.text_tertiary),
            )
            .child(div().min_w_0().truncate().child(said))
            .child(div().text_color(t.text_disabled).child("·"))
            .children(crate::chat::clock(settled_at(call)))
            .into_any_element(),
    )
}

/// The calls an agent asks, at the end of its chat: settled notices above the activity line,
/// and open calls below it.
pub struct InChat {
    bench: WeakEntity<Workbench>,
    agent: String,
    cards: Entity<Cards>,
    target: Target,
    calls: CallsOf,
    unfolded: bool,
    _cards: Subscription,
}

impl InChat {
    pub(crate) fn new(
        bench: WeakEntity<Workbench>,
        cards: Entity<Cards>,
        target: Target,
        agent: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        let observed = cx.observe(&cards, |_, _, cx| cx.notify());
        Self {
            bench,
            agent: agent.to_owned(),
            cards,
            target,
            calls: CallsOf::default(),
            unfolded: false,
            _cards: observed,
        }
    }

    pub(crate) fn show(&mut self, calls: CallsOf, cx: &mut Context<Self>) {
        if self.calls.open != calls.open || self.calls.settled != calls.settled {
            self.calls = calls;
            cx.notify();
        }
    }

    pub(crate) fn settled(&self, cx: &App) -> Option<AnyElement> {
        let t = Tokens::get(cx);
        let notices: Vec<AnyElement> = (self.calls.settled.iter())
            .filter_map(|call| notice(call, t))
            .collect();
        if notices.is_empty() {
            return None;
        }
        Some(
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(crate::chat::column::rows(cx))
                        .px(px(22.))
                        .pt(SPACE_2)
                        .pb(SPACE_1)
                        .flex()
                        .flex_col()
                        .gap(SPACE_2)
                        .children(notices),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn open(&self, this: WeakEntity<Self>, cx: &App) -> Option<AnyElement> {
        if self.calls.open.is_empty() {
            return None;
        }
        let through = Through {
            target: &self.target,
            cards: &self.cards,
            bench: &self.bench,
        };
        let toggle = move |cx: &mut App| {
            this.update(cx, |chat, cx| {
                chat.unfolded = !chat.unfolded;
                cx.notify();
            })
            .ok();
        };
        let row = match self.calls.open.as_slice() {
            [call] => page::chat_row(call, &self.agent, through, page::RowFrame::Own, cx),
            open => page::chat_fold(open, self.unfolded, toggle, &self.agent, through, cx),
        };
        Some(
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(crate::chat::column::rows(cx))
                        .px(px(22.))
                        .pt(SPACE_3)
                        .flex()
                        .flex_col()
                        .gap(SPACE_2)
                        .child(row),
                )
                .into_any_element(),
        )
    }
}

/// Of an agent's open calls, the one its chat answers: the one chosen while it is among them,
/// else the oldest.
fn answered_in_chat<'a>(
    open: impl Iterator<Item = &'a PersonCall> + Clone,
    opened: Option<&str>,
) -> Option<&'a PersonCall> {
    (open.clone())
        .find(|call| Some(call.id.as_str()) == opened)
        .or_else(|| open.min_by_key(|call| call.raised_at))
}

/// The top bar's bell over the calls waiting on the person in every project on every host this
/// window reaches, with their count, which opens them; dimmed with no badge when only snoozed
/// calls exist, and none while nothing is open.
pub(crate) fn chip(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let count = bench.count_everywhere();
    let snoozed = bench.snoozed_count_everywhere();
    if count == 0 && snoozed == 0 {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let this = cx.entity().downgrade();
    let cards = bench.calls.clone();
    let words = match (count, snoozed) {
        (1, _) => t!("1 ask").to_owned(),
        (count, _) if count > 1 => t!("{count} asks", count = count),
        (0, 1) => t!("1 snoozed ask").to_owned(),
        (0, snoozed) => t!("{count} snoozed asks", count = snoozed),
        _ => t!("Asks").to_owned(),
    };
    let hover = t.surface_hover;
    let bell_color = if count > 0 {
        t.text_primary
    } else {
        t.text_tertiary
    };
    let chip = Popover::new("calls-chip")
        .anchor(Anchor::TopRight)
        .offset(SPACE_1H)
        .trigger_with(move |open, _, cx| {
            let button = BaseButton::new("calls-chip-button")
                .accessibility_label(t!("Asks"))
                .h(px(22.))
                .px(px(crate::tabs::CHIP_INSET))
                .flex()
                .items_center()
                .rounded(radius_2())
                .cursor_pointer()
                .map(|chip| {
                    gpui_kit::StatefulInteractiveElement::tooltip(
                        chip,
                        crate::ui::tooltip(words.clone()),
                    )
                })
                .map(|chip| match open {
                    true => chip.bg(t.surface_chosen),
                    false => chip.hover(move |style| style.bg(hover)),
                })
                .child(crate::ui::icon(Icon::Bell, 14.).text_color(bell_color));
            div()
                .relative()
                .child(button)
                .when(count > 0, |chip| {
                    chip.child(crate::ui::count_badge(count, cx))
                })
                .into_any_element()
        })
        .content(move |_, window, cx| {
            let Some(bench) = this.upgrade() else {
                return div().into_any_element();
            };
            let dismiss = crate::ui::list_picker::dismiss(cx.entity());
            popover(&bench, &cards, dismiss, window, cx)
        });
    Some(chip.into_any_element())
}

/// The calls waiting everywhere: the open one as its card, the rest a line each under it, each
/// answered through the core it waits on, followed by a collapsed Snoozed section when any exist.
fn popover(
    bench: &Entity<Workbench>,
    cards: &Entity<Cards>,
    dismiss: crate::ui::list_picker::Dismiss,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let asks = bench.read(cx).asks.clone();
    let (calls, snoozed) = {
        let read = bench.read(cx);
        let active: Vec<_> = (read.calls_everywhere().into_iter())
            .map(|(place, call)| {
                let named = read.call_place(&place, call);
                (Target::new(&asks, place), named, call.clone())
            })
            .collect();
        let deferred: Vec<_> = (read.snoozed_everywhere().into_iter())
            .map(|(place, call)| {
                let named = read.call_place(&place, call);
                (Target::new(&asks, place), named, call.clone())
            })
            .collect();
        (active, deferred)
    };
    if calls.is_empty() && snoozed.is_empty() {
        return div().into_any_element();
    }
    let (opened, snoozed_open) = {
        let read = cards.read(cx);
        (read.opened.clone(), read.snoozed_open)
    };
    let current = (opened.as_ref())
        .and_then(|id| {
            calls
                .iter()
                .chain(snoozed.iter())
                .find(|(_, _, call)| &call.id == id)
        })
        .or(calls.first())
        .cloned();
    let weak = bench.downgrade();
    let snoozed_block = (!snoozed.is_empty()).then(|| {
        let rows: Vec<AnyElement> = snoozed
            .iter()
            .map(|(target, named, call)| {
                let elsewhere = current
                    .as_ref()
                    .is_some_and(|(_, current_name, _)| named != current_name)
                    .then_some(named);
                snoozed_row(
                    "call-pop-snoozed",
                    cards,
                    call,
                    elsewhere,
                    target,
                    &weak,
                    cx,
                )
            })
            .collect();
        let cards_toggle = cards.clone();
        snoozed_disclosure(
            "calls-popover-snoozed",
            snoozed.len(),
            snoozed_open,
            move |cx| {
                cards_toggle.update(cx, |cards, cx| {
                    cards.snoozed_open = !cards.snoozed_open;
                    cx.notify();
                });
            },
            rows,
            cx,
        )
    });
    let Some((target, name, open)) = current else {
        let head = div()
            .px(px(10.))
            .pt(SPACE_1H)
            .pb(SPACE_1)
            .flex()
            .items_center()
            .gap(px(10.))
            .child(ui::caps(t!("Asks"), cx))
            .child(div().flex_1().h(px(1.)).bg(t.line));
        return div()
            .id("calls-popover")
            .w(px(CARD_WIDTH))
            .p(SPACE_1H)
            .bg(t.surface_overlay)
            .backdrop_blur(px(20.))
            .border(crate::theme::border())
            .border_color(t.line)
            .rounded(radius_4())
            .shadow(t.shadow_float())
            .child(head)
            .child(
                div()
                    .px(px(10.))
                    .py(SPACE_3_PX)
                    .text_size(theme::ui_text(12.5))
                    .text_color(t.text_tertiary)
                    .child(t!("Nothing waits on you")),
            )
            .children(snoozed_block)
            .into_any_element();
    };
    let through = Through {
        target: &target,
        cards,
        bench: &weak,
    };
    let (rendered, select, focus, scroll) =
        cards.update(cx, |cards, cx| cards.popover_prose(&open, cx));
    let styles = prose::ProseStyles::popover(&open, through, dismiss.clone(), window, cx);
    let prose = prose::Prose::new(&rendered, styles, select, focus.clone());
    let shown = card(&open, dismiss, through, &prose, window, cx);
    let rest: Vec<AnyElement> = (calls.iter())
        .filter(|(_, _, call)| call.id != open.id)
        .map(|(target, named, call)| {
            let elsewhere = (named != &name).then_some(named);
            folded(cards, call, elsewhere, target, &weak, cx)
        })
        .collect();
    let head = div()
        .px(px(10.))
        .pt(SPACE_1H)
        .pb(SPACE_1)
        .flex()
        .items_center()
        .gap(px(10.))
        .child(ui::caps(t!("Asks"), cx))
        .child(div().flex_1().h(px(1.)).bg(t.line))
        .child(name.tag(11., cx));
    call_keys(
        div()
            .id("calls-popover")
            .relative()
            .key_context(prose::POPOVER_CONTEXT)
            .track_focus(&focus)
            .on_action(prose.copy_action()),
        &open.id,
        &weak,
    )
    .w(px(CARD_WIDTH))
    .p(SPACE_1H)
    .bg(t.surface_overlay)
    .backdrop_blur(px(20.))
    .border(crate::theme::border())
    .border_color(t.line)
    .rounded(radius_4())
    .shadow(t.shadow_float())
    .child(head)
    .child(shown)
    .when(!rest.is_empty(), |pop| {
        pop.child(div().mx(px(10.)).my(SPACE_1).h(px(1.)).bg(t.line))
            .children(rest)
    })
    .when_some(snoozed_block, |pop, block| {
        pop.child(div().mx(px(10.)).my(SPACE_1).h(px(1.)).bg(t.line))
            .child(block)
    })
    .child(prose.drag_overlay(scroll))
    .into_any_element()
}

fn snooze_menu_items(
    mut popup: gpui_kit::component::menu::PopupMenu,
    id: &str,
    on_snooze: list::OnSnooze,
    cx: &mut Context<gpui_kit::component::menu::PopupMenu>,
) -> gpui_kit::component::menu::PopupMenu {
    popup = popup.label(t!("Snooze until"));
    for preset in sikemux_calls::settling::ask_presets() {
        let (on_snooze, id, until) = (on_snooze.clone(), id.to_owned(), preset.until);
        popup = popup.item(
            ui::MenuRow::new(preset.label)
                .hint(ui::time::clock(until))
                .item(cx)
                .on_click(move |_, _, cx| on_snooze(&id, Some(until), cx)),
        );
    }
    popup
}

/// Quiet snooze preset menu on an active ask, or 1-click Unsnooze button on a snoozed ask.
fn snooze_control(
    call: &PersonCall,
    bench: &WeakEntity<Workbench>,
    id_prefix: &str,
    height: f32,
    cx: &App,
) -> AnyElement {
    let (bench, id) = (bench.clone(), call.id.clone());
    if call.snoozed() {
        return Button::new(
            SharedString::from(format!("{id_prefix}-unsnooze-{id}")),
            t!("Unsnooze"),
            Variant::Ghost,
        )
        .icon(Icon::Clock)
        .sized(height, 8., 12.)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let _ = bench.update(cx, |bench, cx| bench.snooze_call(&id, None, cx));
        })
        .into_any_element();
    }
    let trigger = Button::new(
        SharedString::from(format!("{id_prefix}-snooze-btn-{id}")),
        t!("Snooze"),
        Variant::Ghost,
    )
    .icon(Icon::Clock)
    .sized(height, 8., 12.);
    let on_snooze = list::snooze_on_bench(&bench);
    let _ = cx;
    ui::menu_button(
        SharedString::from(format!("{id_prefix}-snooze-{id}")),
        Anchor::TopRight,
        trigger,
        move |popup, _, cx| snooze_menu_items(popup, &id, on_snooze.clone(), cx),
    )
    .into_any_element()
}

/// Teammate profile picture (with automatic initials fallback) and optional name for Team plan
/// escalations.
fn teammate_chip(
    person: &sikemux_view::teammates::Teammate,
    show_name: bool,
    read: Option<&Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let dp = match read {
        Some(read) => crate::task_list::face(person, 16., &read.asks, cx),
        None => ui::initials(&person.name, &person.member, 16., cx).into_any_element(),
    };
    let ring = div()
        .size(px(16.))
        .flex_none()
        .rounded_full()
        .overflow_hidden()
        .border(crate::theme::border())
        .border_color(t.border_strong)
        .flex()
        .items_center()
        .justify_center()
        .child(dp);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(theme::ui_text(11.5))
        .text_color(t.text_secondary)
        .whitespace_nowrap()
        .child(ring)
        .when(show_name, |chip| chip.child(person.name.clone()))
        .into_any_element()
}

/// Subtle badge naming when a snoozed ask resurfaces.
fn snoozed_pill(call: &PersonCall, t: &Tokens) -> Option<gpui_kit::Div> {
    let until = call.snoozed_until.filter(|_| call.snoozed())?;
    Some(
        div()
            .h(px(19.))
            .px(px(7.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .rounded(radius_2())
            .bg(t.surface_hover)
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Clock, 10.5).text_color(t.text_tertiary))
            .child(t!("Until {time}", time = ui::time::clock(until))),
    )
}

/// Collapsed-by-default `Snoozed (N)` disclosure section shared between the Asks page and popover.
fn snoozed_disclosure(
    id: impl Into<SharedString>,
    count: usize,
    open: bool,
    on_toggle: impl Fn(&mut App) + 'static,
    rows: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let hover = t.surface_hover;
    let label = t!("Snoozed ({count})", count = count);
    let chevron = ui::icon(Icon::Chevron, 10.)
        .text_color(t.text_tertiary)
        .when(open, |icon| {
            icon.with_transformation(gpui_kit::Transformation::rotate(gpui_kit::Radians(
                std::f32::consts::FRAC_PI_2,
            )))
        });
    let head = BaseButton::new(id.into())
        .w_full()
        .h(px(28.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(radius_2())
        .hover(move |style| style.bg(hover))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            on_toggle(cx);
        })
        .child(chevron)
        .child(ui::caps(&label, cx))
        .child(div().flex_1().h(px(1.)).bg(t.line));
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(head)
        .when(open, |section| {
            section.child(div().flex().flex_col().gap(px(1.)).children(rows))
        })
        .into_any_element()
}

/// One snoozed ask row in dimmed treatment: opens the ask on click, shows `Until <time>` and
/// a 1-click `Unsnooze` button.
fn snoozed_row(
    id_prefix: &str,
    cards: &Entity<Cards>,
    call: &PersonCall,
    elsewhere: Option<&CallPlace>,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let asker = (bench.upgrade())
        .map(|strong| asker_mark(strong.read(cx), call, 12., cx))
        .unwrap_or_else(|| ui::mark(&call.asker.cli, 12., cx));
    let (cards_open, id_open) = (cards.clone(), call.id.clone());
    let (bench_wake, id_wake) = (bench.clone(), call.id.clone());
    let hover = t.surface_hover;
    let until_label = call.snoozed_until.map(|until| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(theme::ui_text(11.5))
            .font_features(theme::tabular())
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Clock, 10.5).text_color(t.text_tertiary))
            .child(t!("Until {time}", time = ui::time::clock(until)))
    });
    let unsnooze = Button::new(
        SharedString::from(format!("{id_prefix}-unsnooze-{}", call.id)),
        t!("Unsnooze"),
        Variant::Ghost,
    )
    .sized(22., 7., 11.5)
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        let _ = bench_wake.update(cx, |bench, cx| bench.snooze_call(&id_wake, None, cx));
    });
    BaseButton::new(SharedString::from(format!("{id_prefix}-{}", call.id)))
        .w_full()
        .h(px(32.))
        .pl(SPACE_2)
        .pr(SPACE_1H)
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(radius_2())
        .text_size(theme::ui_text(12.5))
        .text_color(t.text_secondary)
        .opacity(0.76)
        .hover(move |style| style.bg(hover).opacity(1.))
        .on_click(move |_, _, cx| {
            cards_open.update(cx, |cards, cx| {
                cards.opened = Some(id_open.clone());
                cx.notify();
            });
        })
        .child(crate::chat::agent_pill_of(
            &call.asker.agent_id,
            &call.asker.name,
            asker,
            11.5,
            target.clone(),
            bench,
            cx,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(prose::plain_headline(call)),
        )
        .children(elsewhere.map(|named| named.tag(11., cx).flex_none().max_w(px(120.))))
        .children(until_label)
        .child(unsnooze)
        .into_any_element()
}

/// A call waiting behind the one open: who asks, the question, where it waits when that is not
/// where the open one does, and how long it has waited. A click opens it in its place.
fn folded(
    cards: &Entity<Cards>,
    call: &PersonCall,
    elsewhere: Option<&CallPlace>,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let asker = (bench.upgrade())
        .map(|strong| asker_mark(strong.read(cx), call, 12., cx))
        .unwrap_or_else(|| ui::mark(&call.asker.cli, 12., cx));
    let (cards, id) = (cards.clone(), call.id.clone());
    let hover = t.surface_hover;
    BaseButton::new(SharedString::from(format!("call-row-{}", call.id)))
        .w_full()
        .h(px(30.))
        .pl(SPACE_2)
        .pr(px(10.))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(radius_2())
        .text_size(theme::ui_text(13.))
        .text_color(t.text_primary)
        .hover(move |style| style.bg(hover))
        .on_click(move |_, _, cx| {
            cards.update(cx, |cards, cx| {
                cards.opened = Some(id.clone());
                cx.notify();
            });
        })
        .child(crate::chat::agent_pill_of(
            &call.asker.agent_id,
            &call.asker.name,
            asker,
            11.5,
            target.clone(),
            bench,
            cx,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(prose::plain_headline(call)),
        )
        .children(elsewhere.map(|named| named.tag(11.5, cx).flex_none().max_w(px(140.))))
        .child(
            div()
                .flex_none()
                .w(px(26.))
                .flex()
                .justify_end()
                .text_size(theme::ui_text(11.5))
                .font_features(theme::tabular())
                .text_color(t.text_tertiary)
                .child(ui::time::age(call.raised_at)),
        )
        .into_any_element()
}

/// Where a call waits: its project's name, and its host's when that is not this one.
#[derive(Clone, PartialEq)]
struct CallPlace {
    project: String,
    host: Option<String>,
    host_kind: sikemux_view::device::HostKind,
}

impl CallPlace {
    /// The place in `size` text, each name after the mark its rail row carries.
    fn tag(&self, size: f32, cx: &App) -> gpui_kit::Div {
        let named = |glyph: gpui_kit::Svg, name: &str| {
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(glyph)
                .child(div().min_w_0().truncate().child(name.to_owned()))
        };
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(theme::ui_text(size))
            .text_color(Tokens::get(cx).text_tertiary)
            .child(named(crate::rail::project_glyph(size, cx), &self.project))
            .children((self.host.as_deref()).map(|host| {
                named(
                    crate::hosts::host_glyph(size, self.host_kind, true, cx),
                    host,
                )
            }))
    }
}

/// The keys a card takes, bound as the question rows' are, for call `id`.
fn call_keys<E: InteractiveElement>(keyed: E, id: &str, bench: &WeakEntity<Workbench>) -> E {
    use crate::chat::{Choose, Confirm, NextChoice, PreviousChoice};
    fn on<A: gpui_kit::Action>(
        id: &str,
        bench: &WeakEntity<Workbench>,
        press: impl Fn(&A) -> Press + 'static,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        let (id, bench) = (id.to_owned(), bench.clone());
        move |action, window, cx| {
            let taken = bench.update(cx, |bench, cx| {
                bench.press_call(&id, press(action), window, cx)
            });
            if !matches!(taken, Ok(true)) {
                cx.propagate();
            }
        }
    }
    keyed
        .on_action(on(id, bench, |choose: &Choose| Press::Choose(choose.0)))
        .on_action(on(id, bench, |_: &PreviousChoice| Press::Up))
        .on_action(on(id, bench, |_: &NextChoice| Press::Down))
        .on_action(on(id, bench, |_: &Confirm| Press::Pick))
}

#[cfg(test)]
mod tests {
    use super::*;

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

        cards.toggle(&gate, "allow");
        assert_eq!(cards.chosen(&gate), ["allow"]);

        cards.toggle(&gate, "allow");
        assert!(cards.chosen(&gate).is_empty());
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
}
