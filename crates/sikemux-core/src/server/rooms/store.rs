use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_view::rooms::{
    RoomArtifact, RoomArtifactData, RoomFilter, RoomPost, RoomPostKind, RoomProvenance,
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TopicMeta {
    #[serde(default)]
    pub(super) paused: bool,
    #[serde(default)]
    pub(super) created_at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Subscription {
    #[serde(default)]
    pub(super) wake: bool,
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

impl Store {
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
                            paused: false,
                            created_at: post.at,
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
    ) -> Result<Vec<RoomArtifact>, String> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let root = self.root.clone();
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
            let bytes = fs::read(&resolved)
                .map_err(|error| format!("could not read {}: {error}", resolved.display()))?;
            if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
                return Err(format!(
                    "{} exceeds {} bytes",
                    resolved.display(),
                    MAX_ARTIFACT_BYTES
                ));
            }
            let sha256 = sha256_hex(&bytes);
            let name = resolved
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("artifact")
                .to_owned();
            let mime = guess_mime(&name);
            let stored_path = match &root {
                Some(root) => {
                    let artifacts_dir = project_dir(root, project).join("artifacts");
                    fs::create_dir_all(&artifacts_dir)
                        .map_err(|error| format!("could not create artifact store: {error}"))?;
                    let target = artifacts_dir.join(&sha256);
                    if !target.exists() {
                        let tmp =
                            artifacts_dir.join(format!(".{sha256}.{}.tmp", uuid::Uuid::new_v4()));
                        fs::write(&tmp, &bytes)
                            .map_err(|error| format!("could not store artifact: {error}"))?;
                        if let Err(error) = fs::rename(&tmp, &target) {
                            let _ = fs::remove_file(&tmp);
                            if !target.exists() {
                                return Err(format!("could not store artifact: {error}"));
                            }
                        }
                    }
                    target.to_string_lossy().into_owned()
                }
                None => format!("memory://rooms/{}/{sha256}", project_hash(project)),
            };
            let artifact = RoomArtifact {
                id: sha256.clone(),
                name,
                path: stored_path,
                bytes: bytes.len() as u64,
                mime,
                sha256,
                created_at: epoch_ms(),
            };
            prepared.push((artifact, bytes));
        }

        let state = self.project_mut(project);
        let mut out = Vec::with_capacity(prepared.len());
        for (artifact, bytes) in prepared {
            if root.is_none() {
                state.memory_blobs.insert(artifact.id.clone(), bytes);
            }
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
        if post.at > state.meta.latest_at {
            state.meta.latest_at = post.at;
        }
        state
            .meta
            .topics
            .entry(post.topic.clone())
            .or_insert_with(|| TopicMeta {
                paused: false,
                created_at: post.at,
            });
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
            });
        entry.paused = paused;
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

    pub(super) fn set_subscription(
        &mut self,
        project: &str,
        topic: &str,
        agent_id: &str,
        wake: bool,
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
                paused: false,
                created_at: now,
            });
        let subs = state
            .meta
            .subscriptions
            .entry(topic.to_owned())
            .or_default();
        if only_if_absent && subs.contains_key(agent_id) {
            return Ok(());
        }
        subs.insert(agent_id.to_owned(), Subscription { wake });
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
        let raw = match &root {
            Some(root) => {
                let path = project_dir(root, project).join("artifacts").join(&id);
                fs::read(&path).map_err(|error| format!("could not read artifact {id}: {error}"))?
            }
            None => state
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

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn guess_mime(name: &str) -> Option<String> {
    let ext = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)?;
    let mime = match ext.as_str() {
        "txt" | "log" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "json" | "jsonl" => "application/json",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "rs" | "ts" | "tsx" | "js" | "mjs" | "py" | "sh" | "diff" | "patch" => "text/plain",
        _ => return None,
    };
    Some(mime.to_owned())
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
