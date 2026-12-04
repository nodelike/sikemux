mod routing;
mod scoreboard;
mod store;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sikemux_calls::rooms::{
    RoomArtifactParams, RoomFeedParams, RoomListParams, RoomPauseParams, RoomPostParams,
    RoomScoreRecordParams,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::rooms::{
    CallerEnvelope, ReceiptTier, RoomArtifactData, RoomFeed, RoomFilter, RoomOrigin, RoomPost,
    RoomPostKind, RoomProvenance, RoomScope, RoomSummary, VerifiedMetric,
};

use self::routing::{extract_mentions, notify_subscribers, PendingDelta};
use self::store::{
    filter_posts, goal_id_of_topic, normalize_topic, RoomSnapshot, Store, DEFAULT_TOPIC,
    MAX_POST_BYTES,
};
use crate::cli::protocol::HarnessRequest;
use crate::server::changed::{ChangedCore, What};
use crate::server::connection::blocking;
use crate::server::names::at_name_now;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, CoreError, CoreResult};

pub(crate) use self::routing::{delta_delivered, turn_delta};

pub(crate) struct Rooms {
    store: Mutex<Store>,
    in_flight: Mutex<HashMap<String, PendingDelta>>,
}

impl Rooms {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            store: Mutex::new(Store::new(data_dir)),
            in_flight: Mutex::default(),
        }
    }

    pub(crate) fn latest(&self) -> BTreeMap<String, u64> {
        self.store.locked().latest()
    }
}

impl super::part::Part for Rooms {
    fn flush(&self) {
        self.store.locked().flush();
    }
}

pub(crate) fn follow_defaults(core: &Core, project: &str, agent_id: &str, task_id: Option<u64>) {
    let project = core.workspaces().project_of(Path::new(project));
    if project.is_empty() {
        return;
    }
    let mut store = core.rooms().store.locked();
    let _ = store.set_subscription(&project, DEFAULT_TOPIC, agent_id, false, false, true);
    if let Some(task_id) = task_id.filter(|id| *id > 0) {
        let topic = format!("#task:{task_id}");
        let _ = store.set_subscription(&project, &topic, agent_id, false, false, true);
    }
}

fn resolve_project(core: &Core, project: &str) -> Result<String, String> {
    let path = Path::new(project);
    if !path.is_absolute() {
        return Err("project must be the project's absolute path".into());
    }
    Ok(core.workspaces().project_of(path))
}

fn build_summaries(core: &Core, project: &str) -> Vec<RoomSummary> {
    let (topics, posts, subs) = {
        let mut store = core.rooms().store.locked();
        let state = store.project_mut(project);
        (
            state.meta.topics.clone(),
            state.posts.clone(),
            state.meta.subscriptions.clone(),
        )
    };
    let mut summaries = Vec::with_capacity(topics.len());
    for (topic, meta) in topics {
        let topic_posts: Vec<&RoomPost> = posts.iter().filter(|post| post.topic == topic).collect();
        let latest = topic_posts.last().copied();
        let artifact_count: u64 = topic_posts.iter().map(|post| post.files.len() as u64).sum();
        let subscribers = subs.get(&topic).map_or(0, BTreeMap::len) as u32;
        let sb = scoreboard::fold(core, project, &topic, &posts);
        summaries.push(RoomSummary {
            goal_id: goal_id_of_topic(&topic),
            scope: meta.scope,
            paused: meta.paused,
            loop_paused_reason: meta.loop_paused_reason,
            post_count: topic_posts.len() as u64,
            artifact_count,
            latest_seq: latest.map_or(0, |post| post.seq),
            latest_at: latest.map_or(meta.created_at, |post| post.at),
            latest_preview: latest
                .map(|post| crate::text::clipped(&crate::text::one_line(&post.text), 140)),
            latest_author: latest.map(|post| post.author_name.clone()),
            latest_kind: latest.map(|post| post.kind),
            latest_provenance: latest.map(|post| post.provenance),
            subscribers,
            scoreboard: sb,
            topic,
        });
    }
    summaries.sort_by(|a, b| {
        b.latest_at
            .cmp(&a.latest_at)
            .then_with(|| a.topic.cmp(&b.topic))
    });
    summaries
}

fn build_feed(
    core: &Core,
    project: &str,
    topic: Option<&str>,
    filter: &RoomFilter,
) -> Result<RoomFeed, String> {
    let topic_key = match topic.or(filter.topic.as_deref()) {
        Some(raw) if !raw.trim().is_empty() => Some(normalize_topic(Some(raw))?),
        _ => None,
    };
    let (scope, paused, loop_paused_reason, all_posts) = {
        let mut store = core.rooms().store.locked();
        let state = store.project_mut(project);
        let meta = topic_key
            .as_deref()
            .and_then(|topic| state.meta.topics.get(topic))
            .cloned()
            .unwrap_or_default();
        (
            meta.scope,
            meta.paused,
            meta.loop_paused_reason,
            state.posts.clone(),
        )
    };
    let (posts, has_more) = filter_posts(&all_posts, topic_key.as_deref(), filter);
    let latest_seq = posts.last().map_or(0, |post| post.seq);
    let latest_at = posts.last().map_or(0, |post| post.at);
    let mut artifacts = Vec::new();
    let mut seen_artifacts = std::collections::HashSet::new();
    for post in &posts {
        for artifact in &post.files {
            if seen_artifacts.insert(artifact.id.clone()) {
                artifacts.push(artifact.clone());
            }
        }
    }
    let scoreboard = topic_key
        .as_deref()
        .and_then(|topic| scoreboard::fold(core, project, topic, &all_posts));
    Ok(RoomFeed {
        project: project.to_owned(),
        topic: topic_key.unwrap_or_else(|| "*".to_owned()),
        scope,
        paused,
        loop_paused_reason,
        latest_seq,
        latest_at,
        posts,
        artifacts,
        scoreboard,
        has_more,
    })
}

fn emit_rooms_changed(core: &Core, project: &str) {
    core.changed(What::ReadIn(Topic::Rooms, Some(project), None));
    core.changed(What::View);
    if let Some(arc) = core.arc() {
        if let Some(identity) = core
            .workspaces()
            .projects()
            .into_iter()
            .find(|p| p.path.as_os_str() == project)
            .and_then(|p| p.identity)
        {
            super::hosts::record::rooms_changed(&arc, vec![identity]);
        }
    }
}

pub(crate) fn record(core: &Core, identity: &str) -> Option<Value> {
    let folder = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.identity.as_deref() == Some(identity))
        .map(|project| project.path.to_string_lossy().into_owned())?;
    let snapshot = core.rooms().store.locked().snapshot(&folder)?;
    serde_json::to_value(snapshot).ok()
}

pub(crate) fn mirror(core: &Core, identity: &str, value: Value) -> Result<(), String> {
    let Some(folder) = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.identity.as_deref() == Some(identity))
        .map(|project| project.path.to_string_lossy().into_owned())
    else {
        return Ok(());
    };
    let snapshot: RoomSnapshot =
        serde_json::from_value(value).map_err(|error| format!("unreadable room copy: {error}"))?;
    core.rooms()
        .store
        .locked()
        .mirror_snapshot(&folder, snapshot)?;
    core.changed(What::ReadIn(Topic::Rooms, Some(&folder), None));
    core.changed(What::View);
    Ok(())
}

fn sign_post_envelope(
    host_id: &str,
    topic: &str,
    at: u64,
    provenance: RoomProvenance,
    text: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sikemux-room-post/v1\n");
    hasher.update(host_id.as_bytes());
    hasher.update(b"\n");
    hasher.update(topic.as_bytes());
    hasher.update(b"\n");
    hasher.update(at.to_string().as_bytes());
    hasher.update(b"\n");
    hasher.update(provenance.as_str().as_bytes());
    hasher.update(b"\n");
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

#[allow(clippy::too_many_arguments)]
async fn write_post(
    core: &Arc<Core>,
    project: String,
    topic: String,
    text: String,
    kind: RoomPostKind,
    provenance: RoomProvenance,
    origin: RoomOrigin,
    caller: CallerEnvelope,
    author_id: Option<String>,
    author_name: String,
    reply_to: Option<String>,
    explicit_mentions: Vec<String>,
    files: Vec<String>,
    base_dir: PathBuf,
    metric: Option<VerifiedMetric>,
) -> Result<(RoomPost, Vec<String>), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() && files.is_empty() {
        return Err("text or files must be nonempty".into());
    }
    if trimmed.len() > MAX_POST_BYTES {
        return Err(format!(
            "text is {} bytes; max is {MAX_POST_BYTES} bytes (attach long outputs via files)",
            trimmed.len()
        ));
    }
    let clean_text = core.harness().questions.hide_secrets(trimmed);
    let mentions = extract_mentions(&explicit_mentions, &clean_text);
    let at = epoch_ms();
    let host_id =
        crate::server::mods::data::host_key(core).unwrap_or_else(|_| "local-host".to_owned());
    let sig = sign_post_envelope(&host_id, &topic, at, provenance, &clean_text);

    let (post, paused, scope, spend_cap_usd, subscriptions) = {
        let core_clone = core.clone();
        let project_clone = project.clone();
        let topic_clone = topic.clone();
        blocking(move || {
            let mut store = core_clone.rooms().store.locked();
            let ingested = store
                .ingest_files(
                    &project_clone,
                    &base_dir,
                    &files,
                    core_clone.space().blobs(),
                )
                .map_err(CoreError::from)?;
            let draft = RoomPost {
                id: String::new(),
                seq: 0,
                causal_id: None,
                topic: topic_clone.clone(),
                at,
                kind,
                provenance,
                origin,
                caller: Some(caller),
                person_id: None,
                host_id: Some(host_id),
                sig: Some(sig),
                author_id,
                author_name,
                text: clean_text,
                reply_to: reply_to.filter(|id| !id.trim().is_empty()),
                mentions,
                files: ingested,
                metric,
            };
            let post = store
                .append_post(&project_clone, draft)
                .map_err(CoreError::from)?;
            let state = store.project_mut(&project_clone);
            let meta = state
                .meta
                .topics
                .get(&topic_clone)
                .cloned()
                .unwrap_or_default();
            let subscriptions = state
                .meta
                .subscriptions
                .get(&topic_clone)
                .cloned()
                .unwrap_or_default();
            Ok((
                post,
                meta.paused,
                meta.scope,
                meta.spend_cap_usd,
                subscriptions,
            ))
        })
        .await
        .map_err(|error| error.to_string())?
    };

    emit_rooms_changed(core, &project);
    let woken = notify_subscribers(
        core,
        &project,
        &post,
        paused,
        &scope,
        spend_cap_usd,
        subscriptions,
    )
    .await;
    Ok((post, woken))
}

pub(crate) async fn call_list(
    core: &Arc<Core>,
    params: RoomListParams,
) -> CoreResult<Vec<RoomSummary>> {
    let project = resolve_project(core, &params.project).map_err(CoreError::from)?;
    let core = core.clone();
    blocking(move || Ok(build_summaries(&core, &project))).await
}

pub(crate) async fn call_feed(core: &Arc<Core>, params: RoomFeedParams) -> CoreResult<RoomFeed> {
    let project = resolve_project(core, &params.project).map_err(CoreError::from)?;
    let filter = params.filter.unwrap_or_default();
    let topic = params.topic;
    let core = core.clone();
    blocking(move || {
        build_feed(&core, &project, topic.as_deref(), &filter).map_err(CoreError::from)
    })
    .await
}

pub(crate) async fn call_post(core: &Arc<Core>, params: RoomPostParams) -> CoreResult<RoomPost> {
    let project = resolve_project(core, &params.project).map_err(CoreError::from)?;
    let topic = normalize_topic(Some(&params.topic)).map_err(CoreError::from)?;
    let base_dir = PathBuf::from(&project);
    let (post, _) = write_post(
        core,
        project,
        topic,
        params.text,
        params.kind.unwrap_or(RoomPostKind::Note),
        RoomProvenance::Person,
        RoomOrigin::Local,
        CallerEnvelope::LocalPerson,
        None,
        "Person".to_owned(),
        params.reply_to,
        params.mentions,
        params.files,
        base_dir,
        None,
    )
    .await
    .map_err(CoreError::from)?;
    Ok(post)
}

pub(crate) async fn call_pause(
    core: &Arc<Core>,
    params: RoomPauseParams,
) -> CoreResult<RoomSummary> {
    let project = resolve_project(core, &params.project).map_err(CoreError::from)?;
    let topic = normalize_topic(Some(&params.topic)).map_err(CoreError::from)?;
    let paused = params.paused;
    let core_clone = core.clone();
    let project_clone = project.clone();
    let topic_clone = topic.clone();
    let summary = blocking(move || {
        {
            let mut store = core_clone.rooms().store.locked();
            store
                .set_paused(&project_clone, &topic_clone, paused)
                .map_err(CoreError::from)?;
        }
        let found = build_summaries(&core_clone, &project_clone)
            .into_iter()
            .find(|summary| summary.topic == topic_clone)
            .ok_or_else(|| CoreError::from("room disappeared"))?;
        Ok(found)
    })
    .await?;
    emit_rooms_changed(core, &project);
    Ok(summary)
}

pub(crate) async fn call_artifact(
    core: &Arc<Core>,
    params: RoomArtifactParams,
) -> CoreResult<RoomArtifactData> {
    let project = resolve_project(core, &params.project).map_err(CoreError::from)?;
    let core = core.clone();
    blocking(move || {
        let mut store = core.rooms().store.locked();
        store
            .read_artifact(
                &project,
                &params.artifact_id,
                params.include_bytes,
                core.space().blobs(),
            )
            .map_err(CoreError::from)
    })
    .await
}

pub(crate) async fn call_score_record(
    core: &Arc<Core>,
    params: RoomScoreRecordParams,
) -> CoreResult<RoomPost> {
    // External RPC callers cannot self-assert CoreVerified provenance; only core-executed
    // verifiers or signed CI receipts may mint CoreVerified via `record_core_verified_metric`.
    record_metric(core, params, false, ReceiptTier::MemberHost).await
}

#[allow(dead_code)]
pub(crate) async fn record_core_verified_metric(
    core: &Arc<Core>,
    params: RoomScoreRecordParams,
    tier: ReceiptTier,
) -> CoreResult<RoomPost> {
    let verified = params.verified && params.exit_code.is_none_or(|code| code == 0);
    record_metric(core, params, verified, tier).await
}

async fn record_metric(
    core: &Arc<Core>,
    params: RoomScoreRecordParams,
    core_verified: bool,
    tier: ReceiptTier,
) -> CoreResult<RoomPost> {
    let project = resolve_project(core, &params.project).map_err(CoreError::from)?;
    let metric_name = params.metric.trim();
    if metric_name.is_empty() || metric_name.len() > 120 {
        return Err(CoreError::from("metric must be 1..=120 characters"));
    }
    if !params.value.is_finite() {
        return Err(CoreError::from("value must be a finite number"));
    }
    let raw_topic = match params.topic.as_deref() {
        Some(topic) if !topic.trim().is_empty() => Some(topic.to_owned()),
        _ => params.goal_id.map(|id| format!("#task:{id}")),
    };
    let topic = normalize_topic(raw_topic.as_deref()).map_err(CoreError::from)?;
    let goal_id = params.goal_id.or_else(|| goal_id_of_topic(&topic));
    let verified = core_verified && params.exit_code.is_none_or(|code| code == 0);
    let provenance = if verified {
        RoomProvenance::CoreVerified
    } else {
        RoomProvenance::Agent
    };
    let at = epoch_ms();
    let host_key = crate::server::mods::data::host_key(core).ok();
    let sig = host_key.as_deref().map(|key| {
        sign_post_envelope(
            key,
            &topic,
            at,
            provenance,
            &format!("{metric_name}={}", params.value),
        )
    });
    let metric = VerifiedMetric {
        id: format!("m-{at}"),
        goal_id,
        topic: topic.clone(),
        metric: metric_name.to_owned(),
        value: params.value,
        verified,
        provenance,
        tier,
        host_key: host_key.clone(),
        signature: sig,
        cmd: params.cmd.clone(),
        exit_code: params.exit_code,
        output: params
            .output
            .as_deref()
            .map(|out| crate::text::clipped(out.trim(), 2000)),
        at,
    };
    let status_text = if verified {
        "VERIFIED".to_owned()
    } else {
        match params.exit_code {
            Some(code) => format!("FAILED (exit {code})"),
            None => "UNVERIFIED".to_owned(),
        }
    };
    let mut text = format!("{metric_name} = {} [{status_text}]", params.value);
    if let Some(cmd) = &metric.cmd {
        text.push_str(&format!("\ncmd: {cmd}"));
    }
    if let Some(output) = &metric.output {
        if !output.is_empty() {
            text.push_str(&format!("\n{output}"));
        }
    }
    let base_dir = PathBuf::from(&project);
    let host_id = host_key.unwrap_or_else(|| "local-host".to_owned());
    let (post, _) = write_post(
        core,
        project,
        topic,
        text,
        RoomPostKind::Result,
        provenance,
        RoomOrigin::Local,
        CallerEnvelope::Agent {
            agent_id: "sikemux-verifier".to_owned(),
            host_id,
        },
        None,
        if verified {
            "Sikemux Verifier".to_owned()
        } else {
            "Verifier (unverified)".to_owned()
        },
        None,
        Vec::new(),
        Vec::new(),
        base_dir,
        Some(metric),
    )
    .await
    .map_err(CoreError::from)?;
    Ok(post)
}

pub(crate) async fn tool(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let action = request
        .params
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or("action must be list, post, read, search, subscribe or artifact")?;
    let project = core.workspaces().project_of(Path::new(&request.project));
    if project.is_empty() {
        return Err("room needs a project folder".into());
    }

    match action {
        "list" => {
            let core = core.clone();
            let rooms = blocking(move || Ok(build_summaries(&core, &project)))
                .await
                .map_err(|error| error.to_string())?;
            Ok(json!({ "rooms": rooms }))
        }
        "post" => {
            let agent_id = request
                .agent_id
                .clone()
                .ok_or("room post needs the calling agent's id")?;
            let topic = normalize_topic(request.params.get("topic").and_then(Value::as_str))?;
            let text = request
                .params
                .get("text")
                .and_then(Value::as_str)
                .ok_or("text is required for room post")?
                .to_owned();
            let kind = match request.params.get("kind").and_then(Value::as_str) {
                None => RoomPostKind::Note,
                Some(raw) => RoomPostKind::parse(raw).ok_or(
                    "kind must be note, finding, question, claim, handoff, hold or result",
                )?,
            };
            let reply_to = request
                .params
                .get("reply_to")
                .or_else(|| request.params.get("replyTo"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let mentions = string_list(&request.params, "mentions")?;
            let files = string_list(&request.params, "files")?;
            let base_dir = core
                .workspaces()
                .agent(&agent_id)
                .map(|agent| agent.cwd)
                .unwrap_or_else(|| PathBuf::from(&request.project));
            let author_name = at_name_now(core, &agent_id);
            let host_id = crate::server::mods::data::host_key(core)
                .unwrap_or_else(|_| "local-host".to_owned());
            let caller = CallerEnvelope::Agent {
                agent_id: agent_id.clone(),
                host_id,
            };
            let is_team_room = {
                let mut store = core.rooms().store.locked();
                let state = store.project_mut(&project);
                state
                    .meta
                    .topics
                    .get(&topic)
                    .is_some_and(|meta| matches!(meta.scope, RoomScope::Team { .. }))
            };
            if is_team_room {
                core.space()
                    .taint()
                    .check_egress(&agent_id, &format!("team room #{topic}"))?;
            }
            let (post, woken) = write_post(
                core,
                project,
                topic,
                text,
                kind,
                RoomProvenance::Agent,
                RoomOrigin::Local,
                caller,
                Some(agent_id),
                author_name,
                reply_to,
                mentions,
                files,
                base_dir,
                None,
            )
            .await?;
            Ok(json!({ "post": post, "woken": woken }))
        }
        "read" => {
            let topic = normalize_topic(request.params.get("topic").and_then(Value::as_str))?;
            let filter = filter_from_params(&request.params, Some(topic.clone()))?;
            let core_for_feed = core.clone();
            let topic_for_taint = topic.clone();
            let feed = blocking(move || {
                build_feed(&core_for_feed, &project, Some(&topic), &filter).map_err(CoreError::from)
            })
            .await
            .map_err(|error| error.to_string())?;
            if let Some(agent_id) = request.agent_id.as_deref() {
                if feed
                    .posts
                    .iter()
                    .any(|post| !matches!(post.origin, RoomOrigin::Local))
                {
                    core.space()
                        .taint()
                        .mark_untrusted(agent_id, &format!("room:remote/{topic_for_taint}"));
                }
            }
            Ok(serde_json::to_value(feed).unwrap_or_default())
        }
        "search" => {
            let topic = match request.params.get("topic").and_then(Value::as_str) {
                Some(raw) if !raw.trim().is_empty() => Some(normalize_topic(Some(raw))?),
                _ => None,
            };
            let query = request
                .params
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or("query is required for room search")?
                .to_owned();
            let mut filter = filter_from_params(&request.params, topic.clone())?;
            filter.query = Some(query);
            let core_for_search = core.clone();
            let feed = blocking(move || {
                build_feed(&core_for_search, &project, topic.as_deref(), &filter)
                    .map_err(CoreError::from)
            })
            .await
            .map_err(|error| error.to_string())?;
            if let Some(agent_id) = request.agent_id.as_deref() {
                if feed
                    .posts
                    .iter()
                    .any(|post| !matches!(post.origin, RoomOrigin::Local))
                {
                    core.space()
                        .taint()
                        .mark_untrusted(agent_id, "room:remote/search");
                }
            }
            Ok(serde_json::to_value(feed).unwrap_or_default())
        }
        "subscribe" => {
            let agent_id = request
                .agent_id
                .clone()
                .ok_or("room subscribe needs the calling agent's id")?;
            let topic = normalize_topic(request.params.get("topic").and_then(Value::as_str))?;
            let wake = match request.params.get("wake") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(wake)) => *wake,
                Some(_) => return Err("wake must be a boolean".into()),
            };
            let wake_on_teammate_mention = match request
                .params
                .get("wakeOnTeammateMention")
                .or_else(|| request.params.get("wake_on_teammate_mention"))
            {
                None | Some(Value::Null) => false,
                Some(Value::Bool(value)) => *value,
                Some(_) => return Err("wakeOnTeammateMention must be a boolean".into()),
            };
            let core_clone = core.clone();
            let project_clone = project.clone();
            let topic_clone = topic.clone();
            blocking(move || {
                let mut store = core_clone.rooms().store.locked();
                store
                    .set_subscription(
                        &project_clone,
                        &topic_clone,
                        &agent_id,
                        wake,
                        wake_on_teammate_mention,
                        false,
                    )
                    .map_err(CoreError::from)
            })
            .await
            .map_err(|error| error.to_string())?;
            emit_rooms_changed(core, &project);
            Ok(json!({
                "topic": topic,
                "wake": wake,
                "wakeOnTeammateMention": wake_on_teammate_mention,
            }))
        }
        "configure" => {
            let topic = normalize_topic(request.params.get("topic").and_then(Value::as_str))?;
            let scope = match request.params.get("scope").and_then(Value::as_str) {
                None => None,
                Some("personal") => Some(RoomScope::Personal),
                Some("team") => {
                    let org_id = request
                        .params
                        .get("orgId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .ok_or("orgId is required when setting team room scope")?
                        .to_owned();
                    let repo_hash =
                        Some(crate::server::space::repo_key_for_project(core, &project));
                    Some(RoomScope::Team { org_id, repo_hash })
                }
                Some(other) => {
                    return Err(format!(
                        "unknown room scope '{other}'; use personal or team"
                    ))
                }
            };
            let spend_cap_usd = match request.params.get("spendCapUsd") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(Value::Number(num)) => {
                    let cap = num
                        .as_f64()
                        .filter(|cap| cap.is_finite() && *cap > 0.0)
                        .ok_or("spendCapUsd must be a positive number")?;
                    Some(Some(cap))
                }
                Some(_) => return Err("spendCapUsd must be a number or null".into()),
            };
            let core_clone = core.clone();
            let project_clone = project.clone();
            let topic_clone = topic.clone();
            let meta = blocking(move || {
                let mut store = core_clone.rooms().store.locked();
                store
                    .configure_topic(&project_clone, &topic_clone, scope, spend_cap_usd)
                    .map_err(CoreError::from)
            })
            .await
            .map_err(|error| error.to_string())?;
            emit_rooms_changed(core, &project);
            Ok(json!({
                "topic": topic,
                "scope": meta.scope,
                "spendCapUsd": meta.spend_cap_usd,
                "paused": meta.paused,
                "loopPausedReason": meta.loop_paused_reason,
            }))
        }
        "artifact" => {
            let artifact_id = request
                .params
                .get("artifact_id")
                .or_else(|| request.params.get("artifactId"))
                .and_then(Value::as_str)
                .ok_or("artifact_id is required for room artifact")?
                .to_owned();
            let core = core.clone();
            let data = blocking(move || {
                let mut store = core.rooms().store.locked();
                store
                    .read_artifact(&project, &artifact_id, false, core.space().blobs())
                    .map_err(CoreError::from)
            })
            .await
            .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(data).unwrap_or_default())
        }
        other => Err(format!(
            "unknown room action '{other}'; use list, post, read, search, subscribe or artifact"
        )),
    }
}

fn filter_from_params(params: &Value, topic: Option<String>) -> Result<RoomFilter, String> {
    let kind = match params.get("kind").and_then(Value::as_str) {
        None => None,
        Some(raw) => Some(
            RoomPostKind::parse(raw)
                .ok_or("kind must be note, finding, question, claim, handoff, hold or result")?,
        ),
    };
    let since = match params.get("since") {
        None | Some(Value::Null) => None,
        Some(Value::Number(num)) => {
            Some(num.as_u64().ok_or("since must be a non-negative integer")?)
        }
        Some(Value::String(text)) => {
            let trimmed = text.trim().trim_start_matches('p');
            Some(
                trimmed
                    .parse::<u64>()
                    .map_err(|_| "since must be a sequence number or epoch ms")?,
            )
        }
        Some(_) => return Err("since must be a sequence number or epoch ms".into()),
    };
    let query = params
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    Ok(RoomFilter {
        topic,
        kind,
        provenance: None,
        query,
        since,
        limit: None,
    })
}

fn string_list(params: &Value, key: &str) -> Result<Vec<String>, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{key} entries must be strings"))
            })
            .collect(),
        Some(Value::String(one)) => Ok(vec![one.clone()]),
        Some(_) => Err(format!("{key} must be an array of strings")),
    }
}
