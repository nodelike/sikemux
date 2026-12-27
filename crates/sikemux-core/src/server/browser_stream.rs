use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::json;
use sikemux_calls::browser_stream::{
    BrowserCloseTabParams, BrowserNewTabParams, BrowserStreamFrame, BrowserStreamInputParams,
    BrowserStreamInputResult, BrowserStreamNextParams, BrowserStreamStartParams,
    BrowserStreamStopParams, BrowserTabList, BrowserTabOpened, BrowserTabsParams,
};
use sikemux_wire::protocol::WindowCall;

use crate::server::parts::Parts;
use crate::server::serving::ServeParts;
use crate::server::{Core, CoreError, CoreResult};

const STREAM_WINDOW_WAIT: Duration = Duration::from_secs(12);
const MAX_TRACKED_STREAMS: usize = 256;

fn stream_tabs() -> &'static Mutex<HashMap<String, String>> {
    static MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember_stream_tab(stream_id: &str, tab_id: &str) {
    if let Ok(mut map) = stream_tabs().lock() {
        if map.len() >= MAX_TRACKED_STREAMS && !map.contains_key(stream_id) {
            map.clear();
        }
        map.insert(stream_id.to_owned(), tab_id.to_owned());
    }
}

fn lookup_stream_tab(stream_id: &str) -> Option<String> {
    stream_tabs()
        .lock()
        .ok()
        .and_then(|map| map.get(stream_id).cloned())
}

fn forget_stream_tab(stream_id: &str) {
    if let Ok(mut map) = stream_tabs().lock() {
        map.remove(stream_id);
    }
}

async fn forward<P: Serialize, R: DeserializeOwned>(
    core: &Arc<Core>,
    method: &str,
    params: P,
    agent_id: Option<&str>,
) -> CoreResult<R> {
    let params = serde_json::to_value(params)
        .map_err(|error| CoreError::from(format!("could not encode stream request: {error}")))?;
    let request = json!({
        "id": format!("bstream-{}", uuid::Uuid::new_v4().simple()),
        "project": "/",
        "agentId": agent_id,
        "method": method,
        "params": params,
    });
    if !core.window().is_open() {
        if core.headless_browser().is_available_for(core) {
            let value = core
                .headless_browser()
                .call(
                    core,
                    WindowCall::Harness { request },
                    "stream browser tab",
                    STREAM_WINDOW_WAIT,
                    "browser stream timed out waiting on the headless browser".into(),
                )
                .await
                .map_err(CoreError::from)?;
            return serde_json::from_value(value).map_err(|error| {
                CoreError::from(format!("invalid browser stream answer: {error}"))
            });
        }
        return Err(CoreError::from(
            "the desktop window is not open, so live browser streaming is unavailable",
        ));
    }
    let call = core
        .window()
        .call(
            WindowCall::Harness { request },
            "stream browser tab",
            false,
            agent_id,
        )
        .map_err(|_| CoreError::from("the desktop window is not available for streaming"))?;
    let id = call.id;
    let value = match tokio::time::timeout(STREAM_WINDOW_WAIT, call.answer).await {
        Ok(Ok(Ok(value))) => value,
        Ok(Ok(Err(error))) => return Err(CoreError::from(error)),
        Ok(Err(_)) => {
            return Err(CoreError::from(
                "the desktop window closed during browser streaming",
            ))
        }
        Err(_) => {
            core.window().forget(id);
            return Err(CoreError::from(
                "browser stream timed out waiting on the window",
            ));
        }
    };
    serde_json::from_value(value)
        .map_err(|error| CoreError::from(format!("invalid browser stream answer: {error}")))
}

pub async fn start(
    core: &Arc<Core>,
    params: BrowserStreamStartParams,
) -> CoreResult<BrowserStreamFrame> {
    let agent_id = params.agent_id.clone();
    let frame: BrowserStreamFrame =
        forward(core, "browser.stream.start", params, agent_id.as_deref()).await?;
    remember_stream_tab(&frame.stream_id, &frame.tab_id);
    Ok(frame)
}

pub async fn next(
    core: &Arc<Core>,
    params: BrowserStreamNextParams,
) -> CoreResult<BrowserStreamFrame> {
    forward(core, "browser.stream.next", params, None).await
}

pub async fn input(
    core: &Arc<Core>,
    params: BrowserStreamInputParams,
) -> CoreResult<BrowserStreamInputResult> {
    if let Some(tab_id) = lookup_stream_tab(&params.stream_id) {
        core.work_graph().note_browser_takeover_input(&tab_id);
    }
    forward(core, "browser.stream.input", params, None).await
}

pub async fn stop(core: &Arc<Core>, params: BrowserStreamStopParams) -> CoreResult<()> {
    forget_stream_tab(&params.stream_id);
    if !core.window().is_open() && !core.window().has_headless_browser() {
        return Ok(());
    }
    let _: serde_json::Value = forward(core, "browser.stream.stop", params, None).await?;
    Ok(())
}

pub async fn tabs(core: &Arc<Core>, params: BrowserTabsParams) -> CoreResult<BrowserTabList> {
    if !core.window().is_open() && !core.window().has_headless_browser() {
        return Ok(BrowserTabList::default());
    }
    let agent_id = params.agent_id.clone();
    forward(core, "browser.stream.tabs", params, Some(&agent_id)).await
}

pub async fn new_tab(
    core: &Arc<Core>,
    params: BrowserNewTabParams,
) -> CoreResult<BrowserTabOpened> {
    let agent_id = params.agent_id.clone();
    forward(core, "browser.stream.newTab", params, Some(&agent_id)).await
}

pub async fn close_tab(core: &Arc<Core>, params: BrowserCloseTabParams) -> CoreResult<()> {
    let agent_id = params.agent_id.clone();
    let _: serde_json::Value =
        forward(core, "browser.stream.closeTab", params, Some(&agent_id)).await?;
    Ok(())
}
