//! Project rooms: shared topic feeds for agents and the person, driven by the core's
//! `roomList` / `roomFeed` / `roomPost` / `roomPause` / `roomArtifact` calls.

pub mod pane;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{AnyElement, App, Context, Focusable, IntoElement, ScrollHandle, Window};
use gpui_transcript::Markdown;
use sikemux_calls::call;
use sikemux_calls::rooms::{RoomArtifactParams, RoomFeedParams, RoomPauseParams, RoomPostParams};
use sikemux_view::layout::{At, OpenTab, PaneKind};
use sikemux_view::rooms::{
    RoomArtifactData, RoomFeed, RoomScoreboard, RoomSummary, VerifiedMetric,
};

use crate::chat::Composing;
use crate::core::Target;
use crate::hosts::Place;
use crate::toast;
use crate::workbench::{PartSet, Workbench};

/// Identifies one room on one core.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RoomKey {
    pub place: Place,
    pub project: String,
    pub topic: String,
}

impl RoomKey {
    pub fn new(place: Place, project: impl Into<String>, topic: &str) -> Self {
        Self {
            place,
            project: project.into(),
            topic: normalize_topic(topic),
        }
    }

    pub fn owner_id(&self) -> String {
        let host = match &self.place {
            Place::This => "this",
            Place::Account(key) => key.as_str(),
        };
        format!(
            "{}{host}:{}:{}",
            sikemux_view::chat::ROOM_COMPOSER,
            topic_name(&self.topic),
            self.project
        )
    }
}

/// What the client fetched for one inline room artifact card.
#[derive(Clone, Debug)]
pub enum ArtifactLoad {
    Loading,
    Loaded(RoomArtifactData),
    Failed(String),
}

/// Client-side presentation state for one open room pane.
pub struct RoomState {
    pub feed: Option<RoomFeed>,
    pub loading: bool,
    pub dirty: bool,
    pub error: Option<String>,
    pub scroll: ScrollHandle,
    pub stick_to_bottom: bool,
    pub markdown: HashMap<String, Rc<Markdown>>,
    pub owner: String,
    pub composer: Option<Composing>,
    pub sending: bool,
    pub pausing: bool,
    pub expanded_artifacts: HashSet<String>,
    pub artifacts: HashMap<String, ArtifactLoad>,
    pub score_popover: bool,
    pub files_popover: bool,
}

impl Default for RoomState {
    fn default() -> Self {
        Self {
            feed: None,
            loading: false,
            dirty: false,
            error: None,
            scroll: ScrollHandle::new(),
            stick_to_bottom: true,
            markdown: HashMap::new(),
            owner: String::new(),
            composer: None,
            sending: false,
            pausing: false,
            expanded_artifacts: HashSet::new(),
            artifacts: HashMap::new(),
            score_popover: false,
            files_popover: false,
        }
    }
}

/// Client state for all project rooms across hosts.
#[derive(Default)]
pub struct Rooms {
    collapsed: HashSet<String>,
    seen_seq: HashMap<RoomKey, u64>,
    owners: HashMap<String, RoomKey>,
    pub(crate) panes: HashMap<RoomKey, RoomState>,
}

impl Rooms {
    pub fn is_collapsed(&self, project_id: &str) -> bool {
        self.collapsed.contains(project_id)
    }

    pub fn toggle_collapsed(&mut self, project_id: &str) {
        if !self.collapsed.remove(project_id) {
            self.collapsed.insert(project_id.to_owned());
        }
    }

    pub fn is_unread(&self, key: &RoomKey, latest_seq: u64) -> bool {
        latest_seq > 0 && self.seen_seq.get(key).copied().unwrap_or(0) < latest_seq
    }

    pub fn mark_seen(&mut self, key: &RoomKey, seq: u64) {
        if seq == 0 {
            return;
        }
        let slot = self.seen_seq.entry(key.clone()).or_insert(0);
        if seq > *slot {
            *slot = seq;
        }
    }

    pub fn get(&self, key: &RoomKey) -> Option<&RoomState> {
        self.panes.get(key)
    }

    pub fn get_mut(&mut self, key: &RoomKey) -> &mut RoomState {
        self.panes.entry(key.clone()).or_default()
    }

    pub fn key_of(&self, owner: &str) -> Option<&RoomKey> {
        self.owners.get(owner)
    }

    pub fn composing(&self, owner: &str) -> Option<&Composing> {
        let key = self.owners.get(owner)?;
        self.panes.get(key)?.composer.as_ref()
    }

    pub fn composing_mut(&mut self, owner: &str) -> Option<&mut Composing> {
        let key = self.owners.get(owner)?.clone();
        self.panes.get_mut(&key)?.composer.as_mut()
    }

    pub fn composers(&self) -> impl Iterator<Item = (&str, &Composing)> {
        self.panes
            .values()
            .filter_map(|state| Some((state.owner.as_str(), state.composer.as_ref()?)))
    }

    pub fn composers_mut_at(
        &mut self,
        elsewhere: bool,
    ) -> impl Iterator<Item = (&str, &mut Composing)> {
        self.panes
            .iter_mut()
            .filter(move |(key, _)| (key.place != Place::This) == elsewhere)
            .filter_map(|(_, state)| Some((state.owner.as_str(), state.composer.as_mut()?)))
    }

    pub fn owner_ids_at(&self, elsewhere: bool) -> impl Iterator<Item = &str> {
        self.panes
            .iter()
            .filter(move |(key, state)| {
                state.composer.is_some() && (key.place != Place::This) == elsewhere
            })
            .map(|(_, state)| state.owner.as_str())
    }
}

/// Normalizes a room topic to `#name`, defaulting empty values to `#general`.
pub fn normalize_topic(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('#');
    if trimmed.is_empty() {
        "#general".to_owned()
    } else {
        format!("#{trimmed}")
    }
}

/// Strips a leading `#` for display next to an explicit `#` glyph.
pub fn topic_name(topic: &str) -> &str {
    topic.trim().trim_start_matches('#')
}

/// Ensures an agent name is always prefixed with `@`.
pub fn at_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "@agent".to_owned()
    } else if trimmed.starts_with('@') {
        trimmed.to_owned()
    } else {
        format!("@{trimmed}")
    }
}

/// Whether `scoreboard` carries a real metric score (never true on unscored rooms).
pub fn has_score(scoreboard: &RoomScoreboard) -> bool {
    !scoreboard.verified_metrics.is_empty()
}

/// The most recent verified metric (or latest recorded metric) for a scored room.
pub fn headline_metric(scoreboard: &RoomScoreboard) -> Option<&VerifiedMetric> {
    scoreboard
        .verified_metrics
        .iter()
        .rev()
        .find(|metric| metric.verified)
        .or_else(|| scoreboard.verified_metrics.last())
}

/// Formats a numeric metric cleanly without noisy trailing zeros.
pub fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_owned();
    }
    if (value - value.round()).abs() < 1e-6 && value.abs() < 1e12 {
        format!("{}", value.round() as i64)
    } else if value.abs() >= 100. {
        format!("{value:.1}")
    } else {
        let formatted = format!("{value:.2}");
        formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

/// Concise unit suffix inferred from a metric name when present (e.g. `p95_ms` -> `ms`).
pub fn metric_unit(metric_name: &str) -> &'static str {
    let lower = metric_name.to_ascii_lowercase();
    if lower.ends_with("_ms") || lower.ends_with(" ms") || lower == "ms" {
        "ms"
    } else if lower.ends_with("_sec") || lower.ends_with("_secs") || lower.ends_with("_s") {
        "s"
    } else if lower.ends_with("_pct") || lower.ends_with('%') || lower.contains("percent") {
        "%"
    } else if lower.ends_with("_usd") || lower.ends_with("_cost") {
        " USD"
    } else {
        ""
    }
}

/// Compact inline metric value for the sidebar rail tail (e.g. `412ms`).
pub fn rail_score_tail(scoreboard: &RoomScoreboard) -> Option<String> {
    let metric = headline_metric(scoreboard)?;
    let unit = metric_unit(&metric.metric);
    Some(format!("{}{}", format_number(metric.value), unit))
}

/// Quiet percentage delta against the earliest recorded value of the same metric, if multiple exist.
pub fn metric_delta(
    scoreboard: &RoomScoreboard,
    latest: &VerifiedMetric,
) -> Option<(String, bool)> {
    let baseline = scoreboard
        .verified_metrics
        .iter()
        .find(|entry| entry.metric == latest.metric && entry.id != latest.id)?;
    if baseline.value.abs() < 1e-9 {
        return None;
    }
    let pct = ((latest.value - baseline.value) / baseline.value.abs()) * 100.;
    if pct.abs() < 0.05 {
        return None;
    }
    let sign = if pct > 0. { "+" } else { "−" };
    let label = format!("{sign}{:.0}%", pct.abs());
    let lower_is_better = matches!(metric_unit(&latest.metric), "ms" | "s" | " USD")
        || latest.metric.to_ascii_lowercase().contains("latency")
        || latest.metric.to_ascii_lowercase().contains("error")
        || latest.metric.to_ascii_lowercase().contains("time");
    let positive = if lower_is_better { pct < 0. } else { pct > 0. };
    Some((label, positive))
}

/// Draws the room pane for `target` (the room topic).
pub fn pane(
    bench: &Workbench,
    target: &str,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    pane::draw(bench, target, window, cx)
}

/// Focuses the room composer if ready, otherwise the window focus handle.
pub fn focus(bench: &Workbench, target: &str, window: &mut Window, cx: &mut App) {
    if let Some(key) = bench.front_room_key(target) {
        if let Some(composing) = bench
            .rooms
            .get(&key)
            .and_then(|state| state.composer.as_ref())
        {
            composing.draft.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
    }
    bench.keys.focus.focus(window, cx);
}

/// Renders the shared composer for the room identified by `owner`.
pub fn composer(bench: &Workbench, owner: &str, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let key = bench.rooms.key_of(owner)?;
    let composing = bench.rooms.composing(owner)?;
    let this = cx.weak_entity();
    let on_send: crate::chat::composer::Act = {
        let (this, owner) = (this.clone(), owner.to_owned());
        Rc::new(move |window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| bench.send(&owner, false, window, cx))
                .ok();
        })
    };
    let on_stop: crate::chat::composer::Act = Rc::new(|_, _| {});
    let (composer, offering) =
        crate::chat::drafting(bench, owner, "", key.topic.clone(), (on_send, on_stop), cx)?;
    let composer = composer
        .when(cfg!(target_os = "macos"), |composer| {
            composer.snapshot(crate::chat::snapshot(owner, &this))
        })
        .dictation(composing.mic.clone(), bench.voice.read(cx).heard_for(owner));
    let (composer, tray_open) = crate::chat::with_stash(bench, owner, composer, cx);
    Some(crate::chat::mounted(owner, composer, offering || tray_open, cx).into_any_element())
}

impl Workbench {
    /// Rooms listed by the core for the project in front.
    pub fn room_summaries(&self) -> &[RoomSummary] {
        &self.feeds.in_front().rooms
    }

    /// The room topic currently in front, if the active tab is a Room pane.
    pub fn front_room_topic(&self) -> Option<String> {
        let tab = self.tab()?;
        let (kind, target) = crate::tabs::first_view(&tab.pane)?;
        (kind == PaneKind::Room).then(|| normalize_topic(target))
    }

    /// The `RoomKey` for `topic` in the front project on the active host.
    pub fn front_room_key(&self, topic: &str) -> Option<RoomKey> {
        let project = self.project()?.path.to_string_lossy().into_owned();
        Some(RoomKey::new(self.place(), project, topic))
    }

    /// Whether `topic` is currently open in front in the active project.
    pub fn is_room_in_front(&self, topic: &str) -> bool {
        let normalized = normalize_topic(topic);
        self.front_room_topic().as_deref() == Some(normalized.as_str())
    }

    /// Opens a room in the current project directly as a main pane tab.
    pub fn open_room(&mut self, topic: &str, cx: &mut Context<Self>) {
        let Some(project) = self.project().cloned() else {
            return;
        };
        let path = project.path.to_string_lossy().into_owned();
        self.open_room_in(&project.id, &path, topic, cx);
    }

    /// Opens a room belonging to `agent_id`'s project (falling back to the front project).
    pub fn open_room_for_agent(&mut self, agent_id: &str, topic: &str, cx: &mut Context<Self>) {
        let target_project = self
            .agent_by_id(agent_id)
            .map(|agent| agent.project)
            .and_then(|project_id| {
                self.projects()
                    .iter()
                    .find(|project| project.id == project_id)
                    .cloned()
            })
            .or_else(|| self.project().cloned());
        if let Some(project) = target_project {
            let path = project.path.to_string_lossy().into_owned();
            self.open_room_in(&project.id, &path, topic, cx);
        }
    }

    fn open_room_in(
        &mut self,
        project_id: &str,
        project_path: &str,
        topic: &str,
        cx: &mut Context<Self>,
    ) {
        let normalized = normalize_topic(topic);
        let key = RoomKey::new(self.place(), project_path, &normalized);
        if let Some(summary) = self
            .room_summaries()
            .iter()
            .find(|summary| normalize_topic(&summary.topic) == normalized)
        {
            self.rooms.mark_seen(&key, summary.latest_seq);
        }
        self.open_in_front(OpenTab::new(
            At::project(project_id),
            PaneKind::Room,
            normalized.clone(),
        ));
        self.fetch_room_feed(key, cx);
        self.parts.redraw_set(PartSet::SIDE | PartSet::STAGE, cx);
    }

    /// Ensures every Room view in the front tab has its composer initialized and feed loaded.
    pub fn ensure_front_room(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let topics: Vec<String> = self
            .tab()
            .map(|tab| {
                crate::panes::views(&tab.pane)
                    .filter(|view| view.kind == PaneKind::Room)
                    .map(|view| normalize_topic(view.target))
                    .collect()
            })
            .unwrap_or_default();
        for topic in topics {
            let Some(key) = self.front_room_key(&topic) else {
                continue;
            };
            self.ensure_room_composer(&key, window, cx);
            let needs_fetch = {
                let state = self.rooms.get_mut(&key);
                let need = (state.feed.is_none() || state.dirty) && !state.loading;
                if let Some(feed) = &state.feed {
                    let latest = feed.latest_seq;
                    self.rooms.mark_seen(&key, latest);
                }
                need
            };
            if needs_fetch {
                self.fetch_room_feed(key, cx);
            }
        }
    }

    pub(crate) fn ensure_room_composer(
        &mut self,
        key: &RoomKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(composing) = self
            .rooms
            .panes
            .get_mut(key)
            .and_then(|state| state.composer.as_mut())
        {
            composing.take_arrived(window, cx);
            return;
        }
        let owner = key.owner_id();
        let mut composing = self.new_composing(&owner, 2, window, cx);
        let placeholder = t!(
            "Message {topic}… Use @name to wake an agent",
            topic = key.topic
        );
        composing.hint = placeholder.clone().into();
        composing.draft.update(cx, |draft, cx| {
            draft.set_placeholder(placeholder, window, cx)
        });
        if let Some(drafts) = self
            .feeds
            .at(&key.place)
            .and_then(|feed| feed.drafts.as_ref())
        {
            composing.start_from(drafts, &owner, window, cx);
        }
        self.rooms.owners.insert(owner.clone(), key.clone());
        let state = self.rooms.get_mut(key);
        state.owner = owner.clone();
        state.composer = Some(composing);
        self.watch_drafts();
        if let Some((paths, notes)) = self.chats.held_files.remove(&owner) {
            self.attach_there(&owner, paths, notes, window, cx);
        }
    }

    /// Called when `Read::Rooms` answers with the updated room list.
    pub(crate) fn rooms_listed(&mut self, place: &Place, _cx: &mut Context<Self>) {
        if self.place() != *place {
            return;
        }
        let Some(topic) = self.front_room_topic() else {
            return;
        };
        let Some(key) = self.front_room_key(&topic) else {
            return;
        };
        if let Some(summary) = self
            .feeds
            .at(place)
            .and_then(|feed| {
                feed.rooms
                    .iter()
                    .find(|summary| normalize_topic(&summary.topic) == topic)
            })
            .cloned()
        {
            self.rooms.mark_seen(&key, summary.latest_seq);
        }
    }

    /// Called when the core notifies `Topic::Rooms` changed.
    pub(crate) fn rooms_moved(
        &mut self,
        place: &Place,
        project: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let front_key = self
            .front_room_topic()
            .and_then(|topic| self.front_room_key(&topic));

        for (key, state) in &mut self.rooms.panes {
            if &key.place != place {
                continue;
            }
            if project.is_none_or(|changed| changed == key.project) {
                state.dirty = true;
            }
        }

        if let Some(key) = front_key {
            if &key.place == place && project.is_none_or(|changed| changed == key.project) {
                self.fetch_room_feed(key, cx);
            }
        }
        self.parts.redraw_set(PartSet::SIDE | PartSet::STAGE, cx);
    }

    /// Fetches the room feed via `call::RoomFeed` and caches parsed markdown per post.
    pub fn fetch_room_feed(&mut self, key: RoomKey, cx: &mut Context<Self>) {
        let state = self.rooms.get_mut(&key);
        if state.loading {
            state.dirty = true;
            return;
        }
        state.loading = true;
        state.dirty = false;
        state.error = None;

        let target = Target::new(&self.asks, key.place.clone());
        let asked = target.request_typed::<call::RoomFeed>(RoomFeedParams {
            project: key.project.clone(),
            topic: Some(key.topic.clone()),
            filter: None,
        });

        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            bench
                .update(cx, |bench, cx| {
                    let is_front = bench.front_room_key(&key.topic).as_ref() == Some(&key)
                        && bench.is_room_in_front(&key.topic);
                    let mut should_refetch = false;
                    match answer {
                        Ok(feed) => {
                            let latest_seq = feed.latest_seq;
                            let state = bench.rooms.get_mut(&key);
                            let was_empty = state.feed.is_none();
                            let prev_len = state.feed.as_ref().map_or(0, |old| old.posts.len());
                            for post in &feed.posts {
                                if !state.markdown.contains_key(&post.id) {
                                    state.markdown.insert(
                                        post.id.clone(),
                                        Rc::new(crate::reading::render(&post.text)),
                                    );
                                }
                            }
                            let grew = feed.posts.len() > prev_len;
                            if was_empty || (grew && state.stick_to_bottom) {
                                state.scroll.scroll_to_bottom();
                            }
                            state.feed = Some(feed);
                            state.loading = false;
                            state.error = None;
                            should_refetch = state.dirty;
                            if is_front {
                                bench.rooms.mark_seen(&key, latest_seq);
                            }
                        }
                        Err(error) => {
                            let state = bench.rooms.get_mut(&key);
                            state.loading = false;
                            state.error = Some(error);
                        }
                    }
                    bench.parts.redraw_set(PartSet::SIDE | PartSet::STAGE, cx);
                    if should_refetch {
                        bench.fetch_room_feed(key, cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Posts what is in the room composer identified by `owner`.
    pub fn post_room_composer(&mut self, owner: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.rooms.key_of(owner).cloned() else {
            return;
        };
        self.post_to_room(key, window, cx);
    }

    /// Posts the person's message and attachments from the room composer via `call::RoomPost`.
    pub fn post_to_room(&mut self, key: RoomKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some((owner, sent, post_text, mentions, files)) =
            self.rooms.get(&key).and_then(|state| {
                if state.sending {
                    return None;
                }
                let composing = state.composer.as_ref()?;
                let (files, context) = composing.outgoing(cx);
                let typed = composing.content(cx).text().trim().to_owned();
                let mut mentions = Vec::new();
                let mut parts = Vec::new();
                if !typed.is_empty() {
                    parts.push(typed);
                }
                for item in context {
                    if item.uri.starts_with(sikemux_view::chat::AGENT_URI) {
                        let name = item.title.trim().trim_start_matches('@');
                        if !name.is_empty() && !mentions.iter().any(|held: &String| held == name) {
                            mentions.push(name.to_owned());
                        }
                        continue;
                    }
                    if item.for_agent_only() {
                        continue;
                    }
                    let extra = item.text.trim();
                    if !extra.is_empty() {
                        parts.push(extra.to_owned());
                    }
                }
                let post_text = parts.join("\n\n");
                if post_text.is_empty() && files.is_empty() {
                    return None;
                }
                Some((
                    state.owner.clone(),
                    composing.held(cx),
                    post_text,
                    mentions,
                    files,
                ))
            })
        else {
            return;
        };

        if let Some(composing) = self.rooms.composing_mut(&owner) {
            composing.refusal = None;
        }
        let state = self.rooms.get_mut(&key);
        state.sending = true;
        state.stick_to_bottom = true;
        self.emptied(&owner, window, cx);
        self.redraw_composer(&owner, cx);
        self.parts.redraw_stage(cx);

        let target = Target::new(&self.asks, key.place.clone());
        let asked = target.request_typed::<call::RoomPost>(RoomPostParams {
            project: key.project.clone(),
            topic: key.topic.clone(),
            text: post_text,
            kind: None,
            reply_to: None,
            mentions,
            files,
        });

        cx.spawn_in(window, async move |bench, cx| {
            let answer = asked.await;
            bench
                .update_in(cx, |bench, window, cx| {
                    let state = bench.rooms.get_mut(&key);
                    state.sending = false;
                    match answer {
                        Ok(post) => {
                            let seq = post.seq;
                            if !state.markdown.contains_key(&post.id) {
                                state.markdown.insert(
                                    post.id.clone(),
                                    Rc::new(crate::reading::render(&post.text)),
                                );
                            }
                            if let Some(feed) = &mut state.feed {
                                if !feed.posts.iter().any(|existing| existing.id == post.id) {
                                    feed.posts.push(post);
                                    feed.latest_seq = feed.latest_seq.max(seq);
                                }
                            }
                            state.scroll.scroll_to_bottom();
                            bench.rooms.mark_seen(&key, seq);
                            bench.fetch_room_feed(key, cx);
                        }
                        Err(error) => {
                            let restored =
                                if let Some(composing) = bench.rooms.composing_mut(&owner) {
                                    let put = composing.is_empty(cx);
                                    if put {
                                        composing.put(sent, window, cx);
                                    }
                                    composing.refusal = Some(
                                        t!(
                                            "Could not post to {topic}: {error}",
                                            topic = key.topic,
                                            error = error
                                        )
                                        .into(),
                                    );
                                    put
                                } else {
                                    false
                                };
                            if restored {
                                bench.keep_draft(&owner, cx);
                            }
                            bench.redraw_composer(&owner, cx);
                            bench.notify(
                                toast::error(t!(
                                    "Could not post to {topic}: {error}",
                                    topic = key.topic,
                                    error = error
                                )),
                                cx,
                            );
                        }
                    }
                    bench.parts.redraw_set(PartSet::SIDE | PartSet::STAGE, cx);
                })
                .ok();
        })
        .detach();
    }

    /// Toggles pause/resume for a room via `call::RoomPause`.
    pub fn set_room_paused(&mut self, key: RoomKey, paused: bool, cx: &mut Context<Self>) {
        let state = self.rooms.get_mut(&key);
        if state.pausing {
            return;
        }
        state.pausing = true;
        self.parts.redraw_stage(cx);

        let target = Target::new(&self.asks, key.place.clone());
        let asked = target.request_typed::<call::RoomPause>(RoomPauseParams {
            project: key.project.clone(),
            topic: key.topic.clone(),
            paused,
        });

        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            bench
                .update(cx, |bench, cx| {
                    let state = bench.rooms.get_mut(&key);
                    state.pausing = false;
                    match answer {
                        Ok(summary) => {
                            if let Some(feed) = &mut state.feed {
                                feed.paused = summary.paused;
                            }
                            let note = if summary.paused {
                                t!("Paused {topic}", topic = key.topic)
                            } else {
                                t!("Resumed {topic}", topic = key.topic)
                            };
                            bench.notify(toast::info(note), cx);
                            bench.fetch_room_feed(key, cx);
                        }
                        Err(error) => {
                            bench.notify(
                                toast::error(t!(
                                    "Could not update {topic}: {error}",
                                    topic = key.topic,
                                    error = error
                                )),
                                cx,
                            );
                        }
                    }
                    bench.parts.redraw_set(PartSet::SIDE | PartSet::STAGE, cx);
                })
                .ok();
        })
        .detach();
    }

    /// Expands or collapses an inline artifact card, fetching its body on demand via `call::RoomArtifact`.
    pub fn toggle_room_artifact(
        &mut self,
        key: RoomKey,
        artifact_id: String,
        cx: &mut Context<Self>,
    ) {
        let should_fetch = {
            let state = self.rooms.get_mut(&key);
            if !state.expanded_artifacts.remove(&artifact_id) {
                state.expanded_artifacts.insert(artifact_id.clone());
                let needs = !matches!(
                    state.artifacts.get(&artifact_id),
                    Some(ArtifactLoad::Loading | ArtifactLoad::Loaded(_))
                );
                if needs {
                    state
                        .artifacts
                        .insert(artifact_id.clone(), ArtifactLoad::Loading);
                }
                needs
            } else {
                false
            }
        };
        self.parts.redraw_stage(cx);

        if !should_fetch {
            return;
        }

        let target = Target::new(&self.asks, key.place.clone());
        let asked = target.request_typed::<call::RoomArtifact>(RoomArtifactParams {
            project: key.project.clone(),
            artifact_id: artifact_id.clone(),
            include_bytes: false,
        });

        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            bench
                .update(cx, |bench, cx| {
                    let state = bench.rooms.get_mut(&key);
                    let loaded = match answer {
                        Ok(data) => ArtifactLoad::Loaded(data),
                        Err(error) => ArtifactLoad::Failed(error),
                    };
                    state.artifacts.insert(artifact_id, loaded);
                    bench.parts.redraw_stage(cx);
                })
                .ok();
        })
        .detach();
    }

    /// Toggles the verified score details popover for a room.
    pub fn toggle_room_score_popover(&mut self, key: RoomKey, cx: &mut Context<Self>) {
        let state = self.rooms.get_mut(&key);
        state.score_popover = !state.score_popover;
        if state.score_popover {
            state.files_popover = false;
        }
        self.parts.redraw_stage(cx);
    }

    /// Toggles the shared files popover in the room header.
    pub fn toggle_room_files_popover(&mut self, key: RoomKey, cx: &mut Context<Self>) {
        let state = self.rooms.get_mut(&key);
        state.files_popover = !state.files_popover;
        if state.files_popover {
            state.score_popover = false;
        }
        self.parts.redraw_stage(cx);
    }

    /// Closes any open popovers inside a room pane.
    pub fn close_room_popovers(&mut self, key: &RoomKey, cx: &mut Context<Self>) {
        if let Some(state) = self.rooms.panes.get_mut(key) {
            if state.score_popover || state.files_popover {
                state.score_popover = false;
                state.files_popover = false;
                self.parts.redraw_stage(cx);
            }
        }
    }
}
