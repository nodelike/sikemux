use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_process::sync::Locked;
use tokio::sync::Notify;

use crate::native::{self, Mouse, StreamCapture};
use crate::BrowserManager;

const DEFAULT_MAX_WIDTH: f64 = 960.0;
const MIN_MAX_WIDTH: f64 = 320.0;
const MAX_MAX_WIDTH: f64 = 1600.0;

const DEFAULT_QUALITY: f64 = 0.68;
const MIN_QUALITY: f64 = 0.35;
const MAX_QUALITY: f64 = 0.90;

const DEFAULT_FPS: u8 = 10;
const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(80);
const MAX_FRAME_INTERVAL: Duration = Duration::from_millis(1000);
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(220);
const ACTIVE_WINDOW: Duration = Duration::from_millis(1500);
const WAKE_SETTLE: Duration = Duration::from_millis(35);

const DEFAULT_WAIT_MS: u64 = 1200;
const MIN_WAIT_MS: u64 = 100;
const MAX_WAIT_MS: u64 = 3000;

const STREAM_IDLE_TTL: Duration = Duration::from_secs(60);
const MAX_ACTIVE_STREAMS: usize = 8;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamStartParams {
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub max_width: Option<u32>,
    #[serde(default)]
    pub quality: Option<f32>,
    #[serde(default)]
    pub max_fps: Option<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamNextParams {
    pub stream_id: String,
    #[serde(default)]
    pub after_seq: Option<u64>,
    #[serde(default)]
    pub wait_ms: Option<u64>,
    #[serde(default)]
    pub max_width: Option<u32>,
    #[serde(default)]
    pub quality: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamInputParams {
    pub stream_id: String,
    pub event: StreamInputEvent,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum StreamInputEvent {
    Tap {
        x: f64,
        y: f64,
        #[serde(default)]
        clicks: Option<u8>,
    },
    MouseMove {
        x: f64,
        y: f64,
    },
    MouseDown {
        x: f64,
        y: f64,
        #[serde(default)]
        clicks: Option<u8>,
    },
    MouseDrag {
        x: f64,
        y: f64,
    },
    MouseUp {
        x: f64,
        y: f64,
        #[serde(default)]
        clicks: Option<u8>,
    },
    Scroll {
        x: f64,
        y: f64,
        #[serde(rename = "deltaX")]
        delta_x: f64,
        #[serde(rename = "deltaY")]
        delta_y: f64,
    },
    Key {
        key: String,
    },
    Text {
        text: String,
    },
    Back,
    Forward,
    Reload,
    Navigate {
        url: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamStopParams {
    pub stream_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamFrame {
    pub stream_id: String,
    pub tab_id: String,
    pub agent_id: String,
    pub seq: u64,
    pub changed: bool,
    pub width: u32,
    pub height: u32,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamInputResult {
    pub ok: bool,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

struct StreamSession {
    agent_id: String,
    tab_id: String,
    max_width: f64,
    quality: f64,
    min_interval: Duration,
    seq: u64,
    last_hash: Option<u64>,
    last_frame_at: Option<Instant>,
    last_change_at: Instant,
    last_activity: Instant,
    wake: Arc<Notify>,
}

#[derive(Default)]
pub(crate) struct StreamRegistry {
    sessions: Mutex<HashMap<String, StreamSession>>,
}

impl StreamRegistry {
    pub(crate) fn drop_tab(&self, tab_id: &str) {
        let removed: Vec<Arc<Notify>> = {
            let mut sessions = self.sessions.locked();
            let ids: Vec<String> = sessions
                .iter()
                .filter(|(_, session)| session.tab_id == tab_id)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| sessions.remove(&id).map(|session| session.wake))
                .collect()
        };
        for wake in removed {
            wake.notify_waiters();
        }
    }

    fn take_expired(&self, now: Instant) -> Vec<(String, String, Arc<Notify>)> {
        let mut sessions = self.sessions.locked();
        let expired: Vec<String> = sessions
            .iter()
            .filter(|(_, session)| {
                now.saturating_duration_since(session.last_activity) >= STREAM_IDLE_TTL
            })
            .map(|(id, _)| id.clone())
            .collect();
        expired
            .into_iter()
            .filter_map(|id| {
                sessions
                    .remove(&id)
                    .map(|session| (session.agent_id, session.tab_id, session.wake))
            })
            .collect()
    }

    fn evict_oldest_if_full(&self) -> Option<(String, String, Arc<Notify>)> {
        let mut sessions = self.sessions.locked();
        if sessions.len() < MAX_ACTIVE_STREAMS {
            return None;
        }
        let oldest = sessions
            .iter()
            .min_by_key(|(_, session)| session.last_activity)
            .map(|(id, _)| id.clone())?;
        sessions
            .remove(&oldest)
            .map(|session| (session.agent_id, session.tab_id, session.wake))
    }
}

fn clamp_width(max_width: Option<u32>) -> f64 {
    max_width
        .map(f64::from)
        .unwrap_or(DEFAULT_MAX_WIDTH)
        .clamp(MIN_MAX_WIDTH, MAX_MAX_WIDTH)
}

fn clamp_quality(quality: Option<f32>) -> f64 {
    quality
        .map(f64::from)
        .unwrap_or(DEFAULT_QUALITY)
        .clamp(MIN_QUALITY, MAX_QUALITY)
}

fn frame_interval(max_fps: Option<u8>) -> Duration {
    let fps = max_fps.unwrap_or(DEFAULT_FPS).clamp(1, 12);
    Duration::from_millis((1000 / u64::from(fps)).max(1))
        .clamp(MIN_FRAME_INTERVAL, MAX_FRAME_INTERVAL)
}

fn tab_meta(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
) -> (String, String, bool, bool, bool) {
    manager
        .page(agent_id, tab_id)
        .map(|page| {
            (
                page.url,
                page.title,
                page.loading,
                page.can_go_back,
                page.can_go_forward,
            )
        })
        .unwrap_or_default()
}

fn cleanup_dropped(manager: &BrowserManager, dropped: Vec<(String, String, Arc<Notify>)>) {
    for (agent_id, tab_id, wake) in dropped {
        wake.notify_waiters();
        manager.release_stream_tab(&agent_id, &tab_id);
    }
}

fn sweep_expired(manager: &BrowserManager) {
    let dropped = manager.streams.take_expired(Instant::now());
    cleanup_dropped(manager, dropped);
}

fn schedule_reaper(manager: Arc<BrowserManager>, stream_id: String) {
    crate::spawn(async move {
        loop {
            let sleep_for = {
                let sessions = manager.streams.sessions.locked();
                let Some(session) = sessions.get(&stream_id) else {
                    return;
                };
                let elapsed = session.last_activity.elapsed();
                if elapsed >= STREAM_IDLE_TTL {
                    Duration::ZERO
                } else {
                    STREAM_IDLE_TTL.saturating_sub(elapsed)
                }
            };
            if !sleep_for.is_zero() {
                tokio::time::sleep(sleep_for).await;
            }
            let expired = {
                let mut sessions = manager.streams.sessions.locked();
                let is_expired = sessions
                    .get(&stream_id)
                    .is_some_and(|session| session.last_activity.elapsed() >= STREAM_IDLE_TTL);
                if is_expired {
                    sessions
                        .remove(&stream_id)
                        .map(|session| (session.agent_id, session.tab_id, session.wake))
                } else if !sessions.contains_key(&stream_id) {
                    return;
                } else {
                    None
                }
            };
            if let Some(entry) = expired {
                cleanup_dropped(&manager, vec![entry]);
                return;
            }
        }
    });
}

fn resolve_target(
    manager: &BrowserManager,
    tab_id: Option<&str>,
    agent_id: Option<&str>,
) -> Result<(String, String), String> {
    let tab_id = tab_id.map(str::trim).filter(|id| !id.is_empty());
    let agent_id = agent_id.map(str::trim).filter(|id| !id.is_empty());
    if let Some(tab_id) = tab_id {
        if let Some(owner) = manager.owner_of(tab_id) {
            if manager.is_artifact_tab(&owner, tab_id) {
                return Err("artifact tabs cannot be streamed in the browser".into());
            }
            return Ok((owner, tab_id.to_owned()));
        }
        return Err(format!("tab {tab_id} is no longer open"));
    }
    let Some(agent_id) = agent_id else {
        return Err("provide tabId or agentId to start a browser stream".into());
    };
    let active = tabs(manager, agent_id)
        .active_tab_id
        .ok_or_else(|| "this agent has no open browser tab".to_string())?;
    Ok((agent_id.to_owned(), active))
}

pub async fn start(
    manager: &Arc<BrowserManager>,
    params: StreamStartParams,
) -> Result<StreamFrame, String> {
    sweep_expired(manager);
    let (agent_id, tab_id) = resolve_target(
        manager,
        params.tab_id.as_deref(),
        params.agent_id.as_deref(),
    )?;
    let (_, view) = manager
        .tab_view(&agent_id, Some(&tab_id))
        .map_err(|error| error.to_string())?;

    if let Some(evicted) = manager.streams.evict_oldest_if_full() {
        cleanup_dropped(manager, vec![evicted]);
    }

    let woke = manager
        .retain_stream_tab(&agent_id, &tab_id)
        .ok_or_else(|| "that browser tab is no longer open".to_string())?;
    if woke {
        tokio::time::sleep(WAKE_SETTLE).await;
    }

    let max_width = clamp_width(params.max_width);
    let quality = clamp_quality(params.quality);
    let min_interval = frame_interval(params.max_fps);
    let captured = match native::snapshot_stream(&view, Some(max_width), quality, None).await {
        Ok(captured) => captured,
        Err(error) => {
            manager.release_stream_tab(&agent_id, &tab_id);
            return Err(error);
        }
    };
    let (jpeg, hash, width, height) = match captured {
        StreamCapture::Changed {
            jpeg,
            hash,
            width,
            height,
        } => (jpeg, hash, width, height),
        StreamCapture::Unchanged {
            hash,
            width,
            height,
        } => (Vec::new(), hash, width, height),
    };

    let now = Instant::now();
    let stream_id = format!("bstream-{}", uuid::Uuid::new_v4().simple());
    let wake = Arc::new(Notify::new());
    manager.streams.sessions.locked().insert(
        stream_id.clone(),
        StreamSession {
            agent_id: agent_id.clone(),
            tab_id: tab_id.clone(),
            max_width,
            quality,
            min_interval,
            seq: 1,
            last_hash: Some(hash),
            last_frame_at: Some(now),
            last_change_at: now,
            last_activity: now,
            wake,
        },
    );
    schedule_reaper(Arc::clone(manager), stream_id.clone());

    let (url, title, loading, can_go_back, can_go_forward) = tab_meta(manager, &agent_id, &tab_id);
    Ok(StreamFrame {
        stream_id,
        tab_id,
        agent_id,
        seq: 1,
        changed: true,
        width,
        height,
        url,
        title,
        loading,
        can_go_back,
        can_go_forward,
        mime_type: Some("image/jpeg".to_owned()),
        data: Some(base64::engine::general_purpose::STANDARD.encode(&jpeg)),
    })
}

pub async fn next_frame(
    manager: &Arc<BrowserManager>,
    params: StreamNextParams,
) -> Result<StreamFrame, String> {
    sweep_expired(manager);
    let wait_ms = params
        .wait_ms
        .unwrap_or(DEFAULT_WAIT_MS)
        .clamp(MIN_WAIT_MS, MAX_WAIT_MS);
    let deadline = Instant::now() + Duration::from_millis(wait_ms);

    let (agent_id, tab_id, wake, min_interval, max_width, quality, last_frame_at, after_behind) = {
        let mut sessions = manager.streams.sessions.locked();
        let session = sessions
            .get_mut(&params.stream_id)
            .ok_or_else(|| "browser stream is closed".to_string())?;
        session.last_activity = Instant::now();
        if let Some(width) = params.max_width {
            session.max_width = clamp_width(Some(width));
        }
        if let Some(quality) = params.quality {
            session.quality = clamp_quality(Some(quality));
        }
        let after_behind = params.after_seq.is_some_and(|after| after < session.seq);
        (
            session.agent_id.clone(),
            session.tab_id.clone(),
            Arc::clone(&session.wake),
            session.min_interval,
            session.max_width,
            session.quality,
            session.last_frame_at,
            after_behind,
        )
    };

    if let Some(last) = last_frame_at {
        let elapsed = last.elapsed();
        if elapsed < min_interval && !after_behind {
            let pause = min_interval.saturating_sub(elapsed);
            let _ = tokio::time::timeout(pause, wake.notified()).await;
        }
    }

    loop {
        let (last_hash, active_recent) = {
            let mut sessions = manager.streams.sessions.locked();
            let Some(session) = sessions.get_mut(&params.stream_id) else {
                return Err("browser stream is closed".into());
            };
            session.last_activity = Instant::now();
            let hash = if after_behind {
                None
            } else {
                session.last_hash
            };
            (hash, session.last_change_at.elapsed() < ACTIVE_WINDOW)
        };

        let (_, view) = manager
            .tab_view(&agent_id, Some(&tab_id))
            .map_err(|_| "browser tab was closed".to_string())?;

        let last_size =
            match native::snapshot_stream(&view, Some(max_width), quality, last_hash).await? {
                StreamCapture::Changed {
                    jpeg,
                    hash,
                    width,
                    height,
                } => {
                    let now = Instant::now();
                    let seq = {
                        let mut sessions = manager.streams.sessions.locked();
                        let Some(session) = sessions.get_mut(&params.stream_id) else {
                            return Err("browser stream is closed".into());
                        };
                        session.seq += 1;
                        session.last_hash = Some(hash);
                        session.last_frame_at = Some(now);
                        session.last_change_at = now;
                        session.last_activity = now;
                        session.seq
                    };
                    let (url, title, loading, can_go_back, can_go_forward) =
                        tab_meta(manager, &agent_id, &tab_id);
                    return Ok(StreamFrame {
                        stream_id: params.stream_id,
                        tab_id,
                        agent_id,
                        seq,
                        changed: true,
                        width,
                        height,
                        url,
                        title,
                        loading,
                        can_go_back,
                        can_go_forward,
                        mime_type: Some("image/jpeg".to_owned()),
                        data: Some(base64::engine::general_purpose::STANDARD.encode(&jpeg)),
                    });
                }
                StreamCapture::Unchanged { width, height, .. } => (width, height),
            };

        let now = Instant::now();
        if now >= deadline {
            let seq = manager
                .streams
                .sessions
                .locked()
                .get(&params.stream_id)
                .map(|session| session.seq)
                .ok_or_else(|| "browser stream is closed".to_string())?;
            let (url, title, loading, can_go_back, can_go_forward) =
                tab_meta(manager, &agent_id, &tab_id);
            return Ok(StreamFrame {
                stream_id: params.stream_id,
                tab_id,
                agent_id,
                seq,
                changed: false,
                width: last_size.0,
                height: last_size.1,
                url,
                title,
                loading,
                can_go_back,
                can_go_forward,
                mime_type: None,
                data: None,
            });
        }

        let (_, _, loading, _, _) = tab_meta(manager, &agent_id, &tab_id);
        let step = if active_recent || loading {
            min_interval
        } else {
            IDLE_POLL_INTERVAL
        };
        let remaining = deadline.saturating_duration_since(now);
        let _ = tokio::time::timeout(step.min(remaining), wake.notified()).await;
    }
}

pub async fn input(
    manager: &Arc<BrowserManager>,
    params: StreamInputParams,
) -> Result<StreamInputResult, String> {
    sweep_expired(manager);
    let (agent_id, tab_id, wake) = {
        let mut sessions = manager.streams.sessions.locked();
        let session = sessions
            .get_mut(&params.stream_id)
            .ok_or_else(|| "browser stream is closed".to_string())?;
        let now = Instant::now();
        session.last_activity = now;
        session.last_change_at = now;
        (
            session.agent_id.clone(),
            session.tab_id.clone(),
            Arc::clone(&session.wake),
        )
    };

    let (_, view) = manager
        .tab_view(&agent_id, Some(&tab_id))
        .map_err(|_| "browser tab was closed".to_string())?;

    match params.event {
        StreamInputEvent::Tap { x, y, clicks } => {
            let clicks = isize::from(clicks.unwrap_or(1).clamp(1, 3));
            native::mouse(&view, Mouse::Move, x, y, 0).await?;
            native::mouse(&view, Mouse::Down, x, y, clicks).await?;
            native::mouse(&view, Mouse::Up, x, y, clicks).await?;
        }
        StreamInputEvent::MouseMove { x, y } => {
            native::mouse(&view, Mouse::Move, x, y, 0).await?;
        }
        StreamInputEvent::MouseDown { x, y, clicks } => {
            let clicks = isize::from(clicks.unwrap_or(1).clamp(1, 3));
            native::mouse(&view, Mouse::Down, x, y, clicks).await?;
        }
        StreamInputEvent::MouseDrag { x, y } => {
            native::mouse(&view, Mouse::Drag, x, y, 1).await?;
        }
        StreamInputEvent::MouseUp { x, y, clicks } => {
            let clicks = isize::from(clicks.unwrap_or(1).clamp(1, 3));
            native::mouse(&view, Mouse::Up, x, y, clicks).await?;
        }
        StreamInputEvent::Scroll {
            x,
            y,
            delta_x,
            delta_y,
        } => {
            native::scroll(&view, x, y, delta_x, delta_y).await?;
        }
        StreamInputEvent::Key { key } => {
            native::key(&view, &key).await?;
        }
        StreamInputEvent::Text { text } => {
            native::insert_text(&view, &text).await?;
        }
        StreamInputEvent::Back => {
            manager
                .history_tab(&agent_id, &tab_id, -1)
                .map_err(|error| error.to_string())?;
        }
        StreamInputEvent::Forward => {
            manager
                .history_tab(&agent_id, &tab_id, 1)
                .map_err(|error| error.to_string())?;
        }
        StreamInputEvent::Reload => {
            manager
                .reload_tab_by_id(&agent_id, &tab_id)
                .map_err(|error| error.to_string())?;
        }
        StreamInputEvent::Navigate { url } => {
            manager
                .navigate_tab(&agent_id, &tab_id, &url)
                .map_err(|error| error.to_string())?;
        }
    }

    wake.notify_waiters();
    let (url, title, loading, can_go_back, can_go_forward) = tab_meta(manager, &agent_id, &tab_id);
    Ok(StreamInputResult {
        ok: true,
        url,
        title,
        loading,
        can_go_back,
        can_go_forward,
    })
}

pub fn stop(manager: &BrowserManager, params: StreamStopParams) {
    let removed = manager.streams.sessions.locked().remove(&params.stream_id);
    if let Some(session) = removed {
        session.wake.notify_waiters();
        manager.release_stream_tab(&session.agent_id, &session.tab_id);
    }
    sweep_expired(manager);
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamTabsParams {
    pub agent_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamCloseTabParams {
    pub agent_id: String,
    pub tab_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamNewTabParams {
    pub agent_id: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamTabs {
    pub tabs: Vec<StreamTab>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_tab_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamTab {
    pub id: String,
    pub title: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favicon: Option<String>,
}

pub fn tabs(manager: &BrowserManager, agent_id: &str) -> StreamTabs {
    let Ok(snapshot) = manager.snapshot(agent_id) else {
        return StreamTabs::default();
    };
    let tabs: Vec<StreamTab> = snapshot
        .tabs
        .into_iter()
        .filter(|tab| !tab.is_artifact())
        .map(|tab| StreamTab {
            id: tab.id,
            title: tab.title,
            url: tab.url,
            favicon: tab.favicon,
        })
        .collect();
    let active_tab_id = snapshot
        .active_tab_id
        .filter(|active| tabs.iter().any(|tab| tab.id == *active))
        .or_else(|| tabs.last().map(|tab| tab.id.clone()));
    StreamTabs {
        tabs,
        active_tab_id,
    }
}

pub async fn execute(
    manager: &Arc<BrowserManager>,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    match method {
        "browser.stream.start" => {
            let params: StreamStartParams =
                serde_json::from_value(params).map_err(|error| error.to_string())?;
            let frame = start(manager, params).await?;
            serde_json::to_value(frame).map_err(|error| error.to_string())
        }
        "browser.stream.next" => {
            let params: StreamNextParams =
                serde_json::from_value(params).map_err(|error| error.to_string())?;
            let frame = next_frame(manager, params).await?;
            serde_json::to_value(frame).map_err(|error| error.to_string())
        }
        "browser.stream.input" => {
            let params: StreamInputParams =
                serde_json::from_value(params).map_err(|error| error.to_string())?;
            let result = input(manager, params).await?;
            serde_json::to_value(result).map_err(|error| error.to_string())
        }
        "browser.stream.stop" => {
            let params: StreamStopParams =
                serde_json::from_value(params).map_err(|error| error.to_string())?;
            stop(manager, params);
            Ok(Value::Null)
        }
        "browser.stream.tabs" => {
            let params: StreamTabsParams =
                serde_json::from_value(params).map_err(|error| error.to_string())?;
            serde_json::to_value(tabs(manager, &params.agent_id)).map_err(|error| error.to_string())
        }
        "browser.stream.closeTab" => {
            let params: StreamCloseTabParams =
                serde_json::from_value(params).map_err(|error| error.to_string())?;
            if let Some(owner) = manager.owner_of(&params.tab_id) {
                if manager.is_artifact_tab(&owner, &params.tab_id) {
                    return Err("artifact tabs cannot be closed from the browser stream".into());
                }
            }
            manager
                .close_tab_by_person(&params.agent_id, &params.tab_id)
                .map_err(|error| error.to_string())?;
            Ok(Value::Null)
        }
        other => Err(format!("unknown browser stream method: {other}")),
    }
}

#[cfg(test)]
mod tests {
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
}
