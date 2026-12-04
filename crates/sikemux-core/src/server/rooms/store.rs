use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_view::rooms::{
    RoomArtifact, RoomArtifactData, RoomFilter, RoomPost, RoomPostKind, RoomProvenance, RoomScope,
    VerifiedMetric,
};

pub(super) const FOLDER: &str = "rooms";
pub(super) const MAX_POST_BYTES: usize = 64 * 1024;
pub(super) const MAX_ARTIFACT_BYTES: u64 = 10 * 1024 * 1024;
pub(super) const MAX_INLINE_BYTES: usize = 256 * 1024;
pub(super) const MAX_TOPIC_CHARS: usize = 96;
pub(super) const DEFAULT_FEED_LIMIT: usize = 100;
pub(super) const MAX_FEED_LIMIT: usize = 500;
pub(super) const DEFAULT_TOPIC: &str = "#project";
pub(super) const DEFAULT_LOOP_BREAKER_TURNS: u32 = 8;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TopicMeta {
    #[serde(default)]
    pub(super) paused: bool,
    #[serde(default)]
    pub(super) created_at: u64,
    #[serde(default)]
    pub(super) scope: RoomScope,
    #[serde(default)]
    pub(super) consecutive_agent_turns: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) loop_paused_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) spend_cap_usd: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Subscription {
    #[serde(default)]
    pub(super) wake: bool,
    #[serde(default)]
    pub(super) wake_on_teammate_mention: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AgentCursor {
    #[serde(default)]
    pub(super) last_seq: u64,
    #[serde(default)]
    pub(super) delivered_at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProjectMeta {
    #[serde(default)]
    pub(super) project: String,
    #[serde(default)]
    pub(super) next_seq: u64,
    #[serde(default)]
    pub(super) latest_at: u64,
    #[serde(default)]
    pub(super) topics: BTreeMap<String, TopicMeta>,
    #[serde(default)]
    pub(super) subscriptions: BTreeMap<String, BTreeMap<String, Subscription>>,
    #[serde(default)]
    pub(super) artifacts: BTreeMap<String, RoomArtifact>,
    #[serde(default)]
    pub(super) cursors: HashMap<String, AgentCursor>,
}

#[derive(Default)]
pub(super) struct ProjectState {
    pub(super) meta: ProjectMeta,
    pub(super) posts: Vec<RoomPost>,
    pub(super) memory_blobs: HashMap<String, Vec<u8>>,
    pub(super) dirty: bool,
}

pub(super) struct Store {
    root: Option<PathBuf>,
    projects: HashMap<String, ProjectState>,
    latest: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RoomSnapshot {
    pub(super) meta: ProjectMeta,
    pub(super) posts: Vec<RoomPost>,
}

const MAX_REPLICATED_POSTS: usize = 500;

impl Store {
    pub(super) fn snapshot(&mut self, project: &str) -> Option<RoomSnapshot> {
        let state = self.project_mut(project);
        if state.posts.is_empty() && state.meta.topics.is_empty() {
            return None;
        }
        let start = state.posts.len().saturating_sub(MAX_REPLICATED_POSTS);
        Some(RoomSnapshot {
            meta: state.meta.clone(),
            posts: state.posts.get(start..).unwrap_or_default().to_vec(),
        })
    }

    pub(super) fn mirror_snapshot(
        &mut self,
        project: &str,
        snapshot: RoomSnapshot,
    ) -> Result<(), String> {
        let root = self.root.clone();
        let state = self.project_mut(project);
        let mut seen_causal: std::collections::HashSet<String> = state
            .posts
            .iter()
            .filter_map(|post| post.causal_id.clone())
            .collect();
        let mut seen_fallback: std::collections::HashSet<(u64, String, String)> = state
            .posts
            .iter()
            .map(|post| (post.at, post.author_name.clone(), post.text.clone()))
            .collect();
        let mut added = false;
        for post in snapshot.posts {
            let dup = match &post.causal_id {
                Some(id) => !seen_causal.insert(id.clone()),
                None => {
                    !seen_fallback.insert((post.at, post.author_name.clone(), post.text.clone()))
                }
            };
            if dup {
                continue;
            }
            if post.seq > state.meta.next_seq {
                state.meta.next_seq = post.seq;
            }
            if post.at > state.meta.latest_at {
                state.meta.latest_at = post.at;
            }
            for artifact in &post.files {
                state
                    .meta
                    .artifacts
                    .entry(artifact.id.clone())
                    .or_insert_with(|| artifact.clone());
            }
            state.posts.push(post);
            added = true;
        }
        if added {
            state.posts.sort_by_key(|post| (post.at, post.seq));
        }
        if snapshot.meta.next_seq > state.meta.next_seq {
            state.meta.next_seq = snapshot.meta.next_seq;
        }
        if snapshot.meta.latest_at > state.meta.latest_at {
            state.meta.latest_at = snapshot.meta.latest_at;
        }
        for (topic, meta) in snapshot.meta.topics {
            state.meta.topics.insert(topic, meta);
        }
        for (id, artifact) in snapshot.meta.artifacts {
            state.meta.artifacts.entry(id).or_insert(artifact);
        }
        for (topic, subs) in snapshot.meta.subscriptions {
            let entry = state.meta.subscriptions.entry(topic).or_default();
            for (agent, sub) in subs {
                entry.entry(agent).or_insert(sub);
            }
        }
        let latest_at = state.meta.latest_at;
        if let Some(root) = &root {
            let dir = project_dir(root, project);
            fs::create_dir_all(&dir)
                .map_err(|error| format!("could not create room directory: {error}"))?;
            let mut out = String::new();
            for post in &state.posts {
                let line = serde_json::to_string(post)
                    .map_err(|error| format!("could not encode room post: {error}"))?;
                out.push_str(&line);
                out.push('\n');
            }
            fs::write(dir.join("posts.jsonl"), out)
                .map_err(|error| format!("could not write mirrored room log: {error}"))?;
            save_meta(&dir, &state.meta)?;
            state.dirty = false;
        } else {
            state.dirty = true;
        }
        if latest_at > 0 {
            self.latest.insert(project.to_owned(), latest_at);
        }
        Ok(())
    }

    pub(super) fn new(data_dir: Option<&Path>) -> Self {
        let root = data_dir.map(|dir| dir.join(FOLDER));
        let mut latest = BTreeMap::new();
        if let Some(root) = &root {
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten() {
                    let meta_path = entry.path().join("meta.json");
                    if let Ok(bytes) = fs::read(meta_path) {
                        if let Ok(meta) = serde_json::from_slice::<ProjectMeta>(&bytes) {
                            if !meta.project.is_empty() && meta.latest_at > 0 {
                                latest.insert(meta.project, meta.latest_at);
                            }
                        }
                    }
                }
            }
        }
        Self {
            root,
            projects: HashMap::new(),
            latest,
        }
    }

    pub(super) fn latest(&self) -> BTreeMap<String, u64> {
        self.latest.clone()
    }

    pub(super) fn flush(&mut self) {
        let Some(root) = self.root.clone() else {
            return;
        };
        for (project, state) in &mut self.projects {
            if state.dirty {
                let dir = project_dir(&root, project);
                if save_meta(&dir, &state.meta).is_ok() {
                    state.dirty = false;
                }
            }
        }
    }

    pub(super) fn project_mut(&mut self, project: &str) -> &mut ProjectState {
        if !self.projects.contains_key(project) {
            let loaded = self.load_project(project);
            if loaded.meta.latest_at > 0 {
                self.latest
                    .insert(project.to_owned(), loaded.meta.latest_at);
            }
            self.projects.insert(project.to_owned(), loaded);
        }
        self.projects
            .entry(project.to_owned())
            .or_insert_with(|| ProjectState {
                meta: ProjectMeta {
                    project: project.to_owned(),
                    ..ProjectMeta::default()
                },
                ..ProjectState::default()
            })
    }

    fn load_project(&self, project: &str) -> ProjectState {
        let Some(root) = &self.root else {
            return ProjectState {
                meta: ProjectMeta {
                    project: project.to_owned(),
                    ..ProjectMeta::default()
                },
                ..ProjectState::default()
            };
        };
        let dir = project_dir(root, project);
        let mut meta: ProjectMeta = fs::read(dir.join("meta.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        meta.project = project.to_owned();
        let mut posts = Vec::new();
        if let Ok(file) = File::open(dir.join("posts.jsonl")) {
            for line in BufReader::new(file).lines().map_while(Result::ok) {
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(post) = serde_json::from_str::<RoomPost>(&line) {
                    if post.seq > meta.next_seq {
                        meta.next_seq = post.seq;
                    }
                    if post.at > meta.latest_at {
                        meta.latest_at = post.at;
                    }
                    meta.topics
                        .entry(post.topic.clone())
                        .or_insert_with(|| TopicMeta {
                            created_at: post.at,
                            ..TopicMeta::default()
                        });
                    for artifact in &post.files {
                        meta.artifacts
                            .entry(artifact.id.clone())
                            .or_insert_with(|| artifact.clone());
                    }
                    posts.push(post);
                }
            }
        }
        ProjectState {
            meta,
            posts,
            memory_blobs: HashMap::new(),
            dirty: false,
        }
    }

    pub(super) fn ingest_files(
        &mut self,
        project: &str,
        base_dir: &Path,
        paths: &[String],
        blobs: &crate::server::space::blobs::BlobPool,
    ) -> Result<Vec<RoomArtifact>, String> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut prepared = Vec::with_capacity(paths.len());
        for raw in paths {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let path = Path::new(trimmed);
            let resolved = if path.is_absolute() {
                path.to_path_buf()
            } else {
                base_dir.join(path)
            };
            let meta = fs::metadata(&resolved)
                .map_err(|error| format!("could not read {}: {error}", resolved.display()))?;
            if !meta.is_file() {
                return Err(format!("{} is not a regular file", resolved.display()));
            }
            if meta.len() > MAX_ARTIFACT_BYTES {
                return Err(format!(
                    "{} is {} bytes (max {} bytes)",
                    resolved.display(),
                    meta.len(),
                    MAX_ARTIFACT_BYTES
                ));
            }
            let stored = blobs.put_file(&resolved)?;
            let artifact = RoomArtifact {
                id: stored.id,
                name: stored.name,
                path: stored.path,
                bytes: stored.bytes,
                mime: stored.mime,
                sha256: stored.sha256,
                created_at: stored.created_at,
            };
            prepared.push(artifact);
        }

        let state = self.project_mut(project);
        let mut out = Vec::with_capacity(prepared.len());
        for artifact in prepared {
            state
                .meta
                .artifacts
                .entry(artifact.id.clone())
                .or_insert_with(|| artifact.clone());
            out.push(artifact);
        }
        state.dirty = true;
        Ok(out)
    }

    pub(super) fn append_post(
        &mut self,
        project: &str,
        mut post: RoomPost,
    ) -> Result<RoomPost, String> {
        let root = self.root.clone();
        let state = self.project_mut(project);
        state.meta.next_seq = state.meta.next_seq.saturating_add(1);
        post.seq = state.meta.next_seq;
        post.id = format!("p{}", post.seq);
        if post.causal_id.is_none() {
            let host_tag = post
                .host_id
                .as_deref()
                .and_then(|id| id.get(..12))
                .unwrap_or("local");
            post.causal_id = Some(format!("{}:{}:{}", post.at, host_tag, post.seq));
        }
        if post.at > state.meta.latest_at {
            state.meta.latest_at = post.at;
        }
        let topic_meta = state
            .meta
            .topics
            .entry(post.topic.clone())
            .or_insert_with(|| TopicMeta {
                created_at: post.at,
                ..TopicMeta::default()
            });
        match post.provenance {
            RoomProvenance::Person => {
                topic_meta.consecutive_agent_turns = 0;
                if topic_meta.loop_paused_reason.is_some() {
                    topic_meta.loop_paused_reason = None;
                    topic_meta.paused = false;
                }
            }
            RoomProvenance::CoreVerified => {
                if post.metric.as_ref().is_some_and(|metric| metric.verified) {
                    topic_meta.consecutive_agent_turns = 0;
                    topic_meta.loop_paused_reason = None;
                }
            }
            RoomProvenance::Agent | RoomProvenance::Unknown => {
                topic_meta.consecutive_agent_turns =
                    topic_meta.consecutive_agent_turns.saturating_add(1);
                if topic_meta.consecutive_agent_turns >= DEFAULT_LOOP_BREAKER_TURNS {
                    topic_meta.paused = true;
                    topic_meta.loop_paused_reason = Some(format!(
                        "Auto-paused after {} consecutive agent turns without human input or a CoreVerified metric delta.",
                        topic_meta.consecutive_agent_turns
                    ));
                }
            }
        }
        for artifact in &post.files {
            state
                .meta
                .artifacts
                .entry(artifact.id.clone())
                .or_insert_with(|| artifact.clone());
        }
        if let Some(root) = &root {
            let dir = project_dir(root, project);
            fs::create_dir_all(&dir)
                .map_err(|error| format!("could not create room directory: {error}"))?;
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("posts.jsonl"))
                .map_err(|error| format!("could not open room log: {error}"))?;
            let line = serde_json::to_string(&post)
                .map_err(|error| format!("could not encode room post: {error}"))?;
            writeln!(file, "{line}")
                .map_err(|error| format!("could not write room post: {error}"))?;
            save_meta(&dir, &state.meta)?;
            state.dirty = false;
        } else {
            state.dirty = true;
        }
        let latest_at = state.meta.latest_at;
        state.posts.push(post.clone());
        self.latest.insert(project.to_owned(), latest_at);
        Ok(post)
    }

    pub(super) fn set_paused(
        &mut self,
        project: &str,
        topic: &str,
        paused: bool,
    ) -> Result<u64, String> {
        let root = self.root.clone();
        let now = epoch_ms();
        let state = self.project_mut(project);
        let entry = state
            .meta
            .topics
            .entry(topic.to_owned())
            .or_insert_with(|| TopicMeta {
                paused,
                created_at: now,
                ..TopicMeta::default()
            });
        entry.paused = paused;
        if !paused {
            entry.consecutive_agent_turns = 0;
            entry.loop_paused_reason = None;
        }
        if now > state.meta.latest_at {
            state.meta.latest_at = now;
        }
        let latest_at = state.meta.latest_at;
        if let Some(root) = &root {
            let dir = project_dir(root, project);
            save_meta(&dir, &state.meta)?;
            state.dirty = false;
        } else {
            state.dirty = true;
        }
        self.latest.insert(project.to_owned(), latest_at);
        Ok(latest_at)
    }

    pub(super) fn pause_with_reason(
        &mut self,
        project: &str,
        topic: &str,
        reason: String,
    ) -> Result<(), String> {
        let root = self.root.clone();
        let now = epoch_ms();
        let state = self.project_mut(project);
        let entry = state
            .meta
            .topics
            .entry(topic.to_owned())
            .or_insert_with(|| TopicMeta {
                paused: true,
                created_at: now,
                ..TopicMeta::default()
            });
        entry.paused = true;
        entry.loop_paused_reason = Some(reason);
        if let Some(root) = &root {
            let dir = project_dir(root, project);
            save_meta(&dir, &state.meta)?;
            state.dirty = false;
        } else {
            state.dirty = true;
        }
        Ok(())
    }

    pub(super) fn configure_topic(
        &mut self,
        project: &str,
        topic: &str,
        scope: Option<RoomScope>,
        spend_cap_usd: Option<Option<f64>>,
    ) -> Result<TopicMeta, String> {
        let root = self.root.clone();
        let now = epoch_ms();
        let state = self.project_mut(project);
        let entry = state
            .meta
            .topics
            .entry(topic.to_owned())
            .or_insert_with(|| TopicMeta {
                created_at: now,
                ..TopicMeta::default()
            });
        if let Some(scope) = scope {
            entry.scope = scope;
        }
        if let Some(cap) = spend_cap_usd {
            entry.spend_cap_usd = cap;
        }
        let cloned = entry.clone();
        if let Some(root) = &root {
            let dir = project_dir(root, project);
            save_meta(&dir, &state.meta)?;
            state.dirty = false;
        } else {
            state.dirty = true;
        }
        Ok(cloned)
    }

    pub(super) fn set_subscription(
        &mut self,
        project: &str,
        topic: &str,
        agent_id: &str,
        wake: bool,
        wake_on_teammate_mention: bool,
        only_if_absent: bool,
    ) -> Result<(), String> {
        let root = self.root.clone();
        let now = epoch_ms();
        let state = self.project_mut(project);
        state
            .meta
            .topics
            .entry(topic.to_owned())
            .or_insert_with(|| TopicMeta {
                created_at: now,
                ..TopicMeta::default()
            });
        let subs = state
            .meta
            .subscriptions
            .entry(topic.to_owned())
            .or_default();
        if only_if_absent && subs.contains_key(agent_id) {
            return Ok(());
        }
        subs.insert(
            agent_id.to_owned(),
            Subscription {
                wake,
                wake_on_teammate_mention,
            },
        );
        if let Some(root) = &root {
            let dir = project_dir(root, project);
            save_meta(&dir, &state.meta)?;
            state.dirty = false;
        } else {
            state.dirty = true;
        }
        Ok(())
    }

    pub(super) fn read_artifact(
        &mut self,
        project: &str,
        artifact_id: &str,
        include_bytes: bool,
        blobs: &crate::server::space::blobs::BlobPool,
    ) -> Result<RoomArtifactData, String> {
        let id = artifact_id.trim().to_ascii_lowercase();
        if !is_sha256_hex(&id) {
            return Err("artifactId must be a 64-character sha256 hex digest".into());
        }
        let root = self.root.clone();
        let state = self.project_mut(project);
        let artifact = state
            .meta
            .artifacts
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("no artifact {id} in this project"))?;
        let legacy_path = root
            .as_ref()
            .map(|root| project_dir(root, project).join("artifacts").join(&id));
        let raw = match blobs.get_bytes(&id, legacy_path.as_deref()) {
            Ok(bytes) => bytes,
            Err(_) => state
                .memory_blobs
                .get(&id)
                .cloned()
                .ok_or_else(|| format!("artifact {id} data missing"))?,
        };
        let truncated = raw.len() > MAX_INLINE_BYTES;
        let slice = if truncated {
            raw.get(..MAX_INLINE_BYTES).unwrap_or(&raw)
        } else {
            &raw
        };
        if include_bytes {
            let encoded = base64::engine::general_purpose::STANDARD.encode(slice);
            let text = std::str::from_utf8(slice).ok().map(str::to_owned);
            return Ok(RoomArtifactData {
                artifact,
                text,
                base64: Some(encoded),
                truncated,
            });
        }
        match std::str::from_utf8(slice) {
            Ok(text) => Ok(RoomArtifactData {
                artifact,
                text: Some(text.to_owned()),
                base64: None,
                truncated,
            }),
            Err(_) => {
                let encoded =
                    (!truncated).then(|| base64::engine::general_purpose::STANDARD.encode(slice));
                Ok(RoomArtifactData {
                    artifact,
                    text: None,
                    base64: encoded,
                    truncated,
                })
            }
        }
    }
}

pub(super) fn normalize_topic(raw: Option<&str>) -> Result<String, String> {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return Ok(DEFAULT_TOPIC.to_owned());
    }
    let normalized = if trimmed.starts_with('#') {
        trimmed.to_owned()
    } else {
        format!("#{trimmed}")
    };
    if normalized.chars().count() > MAX_TOPIC_CHARS {
        return Err(format!("topic exceeds {MAX_TOPIC_CHARS} characters"));
    }
    if normalized.len() < 2
        || normalized
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err("topic must be one word without spaces, such as #project or #task:42".into());
    }
    Ok(normalized)
}

pub(super) fn goal_id_of_topic(topic: &str) -> Option<u64> {
    topic
        .strip_prefix("#task:")
        .and_then(|rest| rest.parse::<u64>().ok())
        .filter(|id| *id > 0)
}

pub(super) fn filter_posts<'a>(
    posts: &'a [RoomPost],
    topic: Option<&str>,
    filter: &RoomFilter,
) -> (Vec<RoomPost>, bool) {
    let query_tokens: Vec<String> = filter
        .query
        .as_deref()
        .map(|query| {
            query
                .split_whitespace()
                .map(|token| token.to_ascii_lowercase())
                .filter(|token| !token.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut matched: Vec<&'a RoomPost> = posts
        .iter()
        .filter(|post| {
            if let Some(topic) = topic {
                if post.topic != topic {
                    return false;
                }
            }
            if let Some(kind) = filter.kind {
                if post.kind != kind {
                    return false;
                }
            }
            if let Some(provenance) = filter.provenance {
                if post.provenance != provenance {
                    return false;
                }
            }
            if let Some(since) = filter.since {
                let after = if since < 1_000_000_000_000 {
                    post.seq > since
                } else {
                    post.at > since
                };
                if !after {
                    return false;
                }
            }
            if !query_tokens.is_empty() && !matches_tokens(post, &query_tokens) {
                return false;
            }
            true
        })
        .collect();
    let limit = filter
        .limit
        .map(|limit| (limit as usize).clamp(1, MAX_FEED_LIMIT))
        .unwrap_or(DEFAULT_FEED_LIMIT);
    let has_more = matched.len() > limit;
    if has_more {
        let start = matched.len() - limit;
        matched.drain(..start);
    }
    (matched.into_iter().cloned().collect(), has_more)
}

fn matches_tokens(post: &RoomPost, tokens: &[String]) -> bool {
    let haystack = build_haystack(post);
    tokens.iter().all(|token| haystack.contains(token))
}

fn build_haystack(post: &RoomPost) -> String {
    let mut parts = vec![
        post.topic.to_ascii_lowercase(),
        post.author_name.to_ascii_lowercase(),
        post.kind.as_str().to_owned(),
        post.provenance.as_str().to_ascii_lowercase(),
        post.text.to_ascii_lowercase(),
    ];
    for artifact in &post.files {
        parts.push(artifact.name.to_ascii_lowercase());
        parts.push(artifact.id.clone());
    }
    if let Some(metric) = &post.metric {
        parts.push(metric.metric.to_ascii_lowercase());
        if let Some(cmd) = &metric.cmd {
            parts.push(cmd.to_ascii_lowercase());
        }
        if let Some(output) = &metric.output {
            parts.push(output.to_ascii_lowercase());
        }
    }
    parts.join("\n")
}

pub(super) fn verified_metrics_for(posts: &[RoomPost], topic: &str) -> Vec<VerifiedMetric> {
    posts
        .iter()
        .filter(|post| post.topic == topic)
        .filter_map(|post| post.metric.clone())
        .collect()
}

pub(super) fn project_hash(project: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(project.as_bytes());
    let digest = hex::encode(hasher.finalize());
    digest.get(..16).unwrap_or(&digest).to_owned()
}

fn project_dir(root: &Path, project: &str) -> PathBuf {
    root.join(project_hash(project))
}

fn save_meta(dir: &Path, meta: &ProjectMeta) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("could not create room directory: {error}"))?;
    let path = dir.join("meta.json");
    let tmp = dir.join(format!(".meta.{}.tmp", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec_pretty(meta)
        .map_err(|error| format!("could not encode room metadata: {error}"))?;
    fs::write(&tmp, bytes).map_err(|error| format!("could not write room metadata: {error}"))?;
    fs::rename(&tmp, &path).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        format!("could not save room metadata: {error}")
    })
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn post_kind_label(kind: RoomPostKind) -> &'static str {
    kind.as_str()
}

pub(super) fn provenance_tag(provenance: RoomProvenance) -> &'static str {
    match provenance {
        RoomProvenance::Person => "person",
        RoomProvenance::Agent => "agent",
        RoomProvenance::CoreVerified => "verified-core",
        RoomProvenance::Unknown => "unknown",
    }
}
