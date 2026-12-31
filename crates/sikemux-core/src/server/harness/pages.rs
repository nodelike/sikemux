//! Pages an agent shows: writing one down, where it shows, and reading it back.

use super::page_index;
use super::page_index::ProvenanceRef;
pub use super::page_index::{
    AssetQuery, GeneratedAssetInput, NewAnchorNote, NewAnchorThread, PageIndex,
};
use super::*;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::chat_state::ChatParts;
use crate::server::memory::research::{lookup_topic_card_versions, TopicCardVersionState};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeParts;
use crate::server::share::page::{PageShareAccess, PutError, Sharing, SIGNED_OUT_PROBLEM};
use serde::{Deserialize, Serialize};
pub use sikemux_calls::harness::{
    ListedPage, PageAsset, PageAssetParams, PageHtml, PageParams, PageVersion, PageVersions,
    PageVersionsParams, PagesParams, PinPageParams,
};
use sikemux_calls::harness::{PageShare, SharePageParams};
use sikemux_corekit::backoff::Backoff;
use sikemux_view::assets::{AssetKind, AssetRef};
use sikemux_view::chat::{DeliverableKind, DeliverableSet};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

pub(super) const PAGE_IN_TAB: &str = "The page is open in a tab on your desk, and your reply shows a card that brings it forward. Do not describe or restate it; write only what it does not already say.";
pub(super) const PAGE_ON_DESK: &str =
    "The page is open on your desk, beside your terminal, where the person can see it.";
const UPLOAD_BACKOFF: Backoff = Backoff {
    first: Duration::from_secs(2),
    cap: Duration::from_secs(5 * 60),
};
const PAGE_ON_SHUT_DESK: &str = "The person did not start this turn, so your reply shows a card for the page without opening a desk tab. To have them look, raise a call with ask and this page's id in page.";
pub(super) const PAGE_NO_WINDOW: &str = "No Sikemux window is open to show it on your desk.";
const MAX_EXCERPT_CHARS: usize = 8_000;
const MAX_HANDOFF_ARTIFACTS: usize = 8;
const MAX_VERIFY_TURN_BYTES: u64 = 256 * 1024;
const MAX_VERIFIED_LINKS: usize = 64;
pub(crate) const ARTIFACTS_HANDOFF_HEADING: &str =
    "Artifacts shown in this turn (verified by Sikemux):";

#[derive(Default)]
struct TurnArtifacts {
    started_at: Option<u64>,
    shown: Vec<page_index::AgentArtifact>,
}

fn turn_artifacts_state() -> &'static Mutex<HashMap<String, TurnArtifacts>> {
    static TURNS: std::sync::OnceLock<Mutex<HashMap<String, TurnArtifacts>>> =
        std::sync::OnceLock::new();
    TURNS.get_or_init(Default::default)
}

/// Starts per-turn artifact tracking for `agent_id`.
pub(crate) fn turn_started(agent_id: &str) {
    let mut state = turn_artifacts_state().locked();
    state.insert(
        agent_id.to_owned(),
        TurnArtifacts {
            started_at: Some(sikemux_process::clock::epoch_ms()),
            shown: Vec::new(),
        },
    );
}

/// Validates every `sikemux://artifact/...` markdown link emitted during `agent_id`'s finished
/// turn against kept artifacts, downgrading invalid/mangled links to plain label text.
pub(crate) fn turn_ended(core: &Core, agent_id: &str) {
    if core.chats().get(agent_id).is_none() {
        return;
    }
    let Some(core) = core.arc() else {
        return;
    };
    let agent = agent_id.to_owned();
    sikemux_base::runtime::spawn_task(async move {
        verify_turn_artifact_links(&core, &agent).await;
    });
}

fn known_local_artifact(core: &Core, id: &str) -> bool {
    if !crate::pages::is_page_id(id) {
        return false;
    }
    if core.harness().page_index.has_page(id) {
        return true;
    }
    core.config().data_dir.as_deref().is_some_and(|dir| {
        let pages = dir.join(crate::pages::FOLDER);
        crate::pages::page_file(&pages, id).is_some()
    })
}

/// Downgrades any `sikemux://artifact/...` link in `text` whose id is malformed (or missing
/// locally when no linked hosts are configured) so mangled worker links never propagate to leads.
pub(crate) fn sanitize_report_artifact_links(core: &Core, text: &str) -> String {
    let has_linked_hosts = core
        .servers()
        .list()
        .into_iter()
        .any(|server| !server.remote.links().is_empty());
    sikemux_markdown::downgrade_artifact_links(text, |url| {
        let id = url
            .strip_prefix(sikemux_view::chat::ARTIFACT_URI)
            .and_then(|rest| rest.split(['?', '#']).next())
            .unwrap_or_default();
        if !crate::pages::is_page_id(id) {
            return false;
        }
        known_local_artifact(core, id) || has_linked_hosts
    })
    .unwrap_or_else(|| text.to_owned())
}

/// Reads `agent_id`'s finished turn from chat history and emits `ChatEventKind::ArtifactsChecked`
/// whenever any `sikemux://artifact/...` link fails strict 32-hex + existence validation.
pub(crate) async fn verify_turn_artifact_links(core: &Arc<Core>, agent_id: &str) {
    let (Some(chat), Some(dir)) = (core.chats().get(agent_id), core.chats().history_dir()) else {
        return;
    };
    let feed_id = chat.feed.id().to_owned();
    let dir = dir.to_path_buf();
    let extracted = blocking(move || {
        let events = crate::server::chat::history::tail(&dir, &feed_id, MAX_VERIFY_TURN_BYTES);
        let Some(until_pos) = events
            .iter()
            .rposition(|(_, event)| event.kind == sikemux_fold::ChatEventKind::TurnCompleted)
        else {
            return Ok(None);
        };
        let Some(&(until, _)) = events.get(until_pos) else {
            return Ok(None);
        };
        let from_pos = events
            .get(..until_pos)
            .and_then(|prefix| {
                prefix.iter().rposition(|(_, event)| {
                    matches!(
                        event.kind,
                        sikemux_fold::ChatEventKind::Prompt
                            | sikemux_fold::ChatEventKind::TurnCompleted
                    )
                })
            })
            .map_or(0, |pos| {
                let ended = events.get(pos).is_some_and(|(_, event)| {
                    event.kind == sikemux_fold::ChatEventKind::TurnCompleted
                });
                if ended {
                    pos + 1
                } else {
                    pos
                }
            });
        let Some(&(from, _)) = events.get(from_pos) else {
            return Ok(None);
        };
        let Some(turn_events) = events.get(from_pos..=until_pos) else {
            return Ok(None);
        };
        let mut answer = String::new();
        for (_, event) in turn_events {
            if event.kind != sikemux_fold::ChatEventKind::SessionUpdate {
                answer.push('\n');
                continue;
            }
            let mut appended = false;
            if let Some(updates) = event.payload.get("updates").and_then(Value::as_array) {
                for item in updates {
                    if sikemux_fold::UpdateKind::within(item)
                        == Some(sikemux_fold::UpdateKind::AgentMessageChunk)
                    {
                        if let Some(text) =
                            item.pointer("/update/content/text").and_then(Value::as_str)
                        {
                            answer.push_str(text);
                            appended = true;
                        }
                    }
                }
            } else if sikemux_fold::UpdateKind::within(&event.payload)
                == Some(sikemux_fold::UpdateKind::AgentMessageChunk)
            {
                if let Some(text) = event
                    .payload
                    .pointer("/update/content/text")
                    .and_then(Value::as_str)
                {
                    answer.push_str(text);
                    appended = true;
                }
            }
            if !appended {
                answer.push('\n');
            }
        }
        if !answer.contains(sikemux_view::chat::ARTIFACT_URI) {
            return Ok(None);
        }
        let mut urls = sikemux_markdown::artifact_link_urls(&answer);
        urls.truncate(MAX_VERIFIED_LINKS);
        if urls.is_empty() {
            return Ok(None);
        }
        Ok(Some((from, until, urls)))
    })
    .await;
    let Ok(Some((from, until, urls))) = extracted else {
        return;
    };
    let links = core.servers().all_links();
    let has_reachable_host = links.iter().any(|link| core.hosts().reachable(&link.id));
    let has_offline_host = links.iter().any(|link| !core.hosts().reachable(&link.id));
    let mut invalid = Vec::new();
    for url in urls {
        let id = url
            .strip_prefix(sikemux_view::chat::ARTIFACT_URI)
            .and_then(|rest| rest.split(['?', '#']).next())
            .unwrap_or_default();
        if !crate::pages::is_page_id(id) {
            invalid.push(url);
            continue;
        }
        let core_check = core.clone();
        let id_owned = id.to_owned();
        let locally_known = blocking(move || Ok(known_local_artifact(&core_check, &id_owned)))
            .await
            .unwrap_or(false);
        if locally_known {
            continue;
        }
        if has_reachable_host {
            let _ = crate::server::hosts::pages::fetch_from_linked_hosts(core, id).await;
            let core_recheck = core.clone();
            let id_recheck = id.to_owned();
            let fetched = blocking(move || Ok(known_local_artifact(&core_recheck, &id_recheck)))
                .await
                .unwrap_or(false);
            if fetched {
                continue;
            }
        }
        if !has_offline_host {
            invalid.push(url);
        }
    }
    if invalid.is_empty() {
        return;
    }
    chat.feed.emit(
        sikemux_fold::ChatEventKind::ArtifactsChecked,
        json!({ "from": from, "until": until, "invalid": invalid }),
    );
}

fn record_turn_artifact(agent_id: &str, page: &crate::pages::PageRef) {
    if agent_id.is_empty() || !crate::pages::is_page_id(&page.id) {
        return;
    }
    let mut state = turn_artifacts_state().locked();
    let entry = state.entry(agent_id.to_owned()).or_default();
    entry.shown.retain(|item| item.id != page.id);
    entry.shown.push(page_index::AgentArtifact {
        id: page.id.clone(),
        title: page.title.clone(),
        at: sikemux_process::clock::epoch_ms(),
    });
}

fn merge_verified_artifacts(
    core: &Core,
    in_turn: Vec<page_index::AgentArtifact>,
    indexed: Vec<page_index::AgentArtifact>,
) -> Vec<page_index::AgentArtifact> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for mut item in in_turn.into_iter().rev() {
        if !crate::pages::is_page_id(&item.id) || !seen.insert(item.id.clone()) {
            continue;
        }
        if let Some(title) = core.harness().page_index.title_of(&item.id) {
            item.title = title;
        }
        out.push(item);
        if out.len() >= MAX_HANDOFF_ARTIFACTS {
            return out;
        }
    }
    for item in indexed {
        if !crate::pages::is_page_id(&item.id) || !seen.insert(item.id.clone()) {
            continue;
        }
        out.push(item);
        if out.len() >= MAX_HANDOFF_ARTIFACTS {
            break;
        }
    }
    out
}

/// Verified artifacts created or shown by `agent_id` during its current/last turn.
pub(crate) fn turn_artifacts(core: &Core, agent_id: &str) -> Vec<page_index::AgentArtifact> {
    let (started_at, shown) = {
        let state = turn_artifacts_state().locked();
        state
            .get(agent_id)
            .map(|entry| (entry.started_at, entry.shown.clone()))
            .unwrap_or((None, Vec::new()))
    };
    let indexed = match started_at {
        Some(at) => core
            .harness()
            .page_index
            .agent_artifacts(agent_id, Some(at), MAX_HANDOFF_ARTIFACTS)
            .unwrap_or_default(),
        None => Vec::new(),
    };
    merge_verified_artifacts(core, shown, indexed)
}

/// Verified artifacts recently created or shown by `agent_id` (for `agent_read`).
pub(crate) fn agent_artifacts(core: &Core, agent_id: &str) -> Vec<page_index::AgentArtifact> {
    let shown = {
        let state = turn_artifacts_state().locked();
        state
            .get(agent_id)
            .map(|entry| entry.shown.clone())
            .unwrap_or_default()
    };
    let indexed = core
        .harness()
        .page_index
        .agent_artifacts(agent_id, None, MAX_HANDOFF_ARTIFACTS)
        .unwrap_or_default();
    merge_verified_artifacts(core, shown, indexed)
}

pub(crate) fn clean_link_title(title: &str) -> String {
    let cleaned = crate::text::one_line(title).replace(['[', ']'], "");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Artifact".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn format_handoff_block(artifacts: &[page_index::AgentArtifact]) -> Option<String> {
    if artifacts.is_empty() {
        return None;
    }
    let mut lines = Vec::with_capacity(artifacts.len() + 1);
    lines.push(ARTIFACTS_HANDOFF_HEADING.to_owned());
    for artifact in artifacts {
        lines.push(format!(
            "- [{title}]({uri}{id})",
            title = clean_link_title(&artifact.title),
            uri = sikemux_view::chat::ARTIFACT_URI,
            id = artifact.id,
        ));
    }
    Some(lines.join("\n"))
}

pub(crate) fn format_calm_handoff(artifacts: &[page_index::AgentArtifact]) -> Option<String> {
    if artifacts.is_empty() {
        return None;
    }
    let links: Vec<String> = artifacts
        .iter()
        .map(|artifact| {
            format!(
                "[{title}]({uri}{id})",
                title = clean_link_title(&artifact.title),
                uri = sikemux_view::chat::ARTIFACT_URI,
                id = artifact.id,
            )
        })
        .collect();
    Some(format!("Artifacts: {}", links.join(", ")))
}

/// Coordinates background retries and direct share/stop calls so two versions never cross and a
/// stopped share is never uploaded after stopping.
#[derive(Default)]
pub(crate) struct PageShares {
    wake: Arc<Notify>,
    reset_backoff: AtomicBool,
    signed_in_again: AtomicBool,
    links: Mutex<HashMap<String, Arc<LinkGate>>>,
}

struct LinkGate {
    busy: tokio::sync::Mutex<()>,
    cancel: watch::Sender<u64>,
}

impl Default for LinkGate {
    fn default() -> Self {
        Self {
            busy: tokio::sync::Mutex::new(()),
            cancel: watch::channel(0).0,
        }
    }
}

impl PageShares {
    pub(crate) fn wake_now(&self, reset_backoff: bool) {
        if reset_backoff {
            self.reset_backoff.store(true, Ordering::Release);
        }
        self.wake.notify_one();
    }

    fn gate(&self, link_id: &str) -> Arc<LinkGate> {
        let mut links = self.links.locked();
        links
            .entry(link_id.to_owned())
            .or_insert_with(|| Arc::new(LinkGate::default()))
            .clone()
    }

    fn cancel_and_gate(&self, link_id: &str) -> Arc<LinkGate> {
        let gate = self.gate(link_id);
        gate.cancel.send_modify(|n| *n = n.wrapping_add(1));
        gate
    }

    pub(crate) fn forget_gate(&self, link_id: &str) {
        self.links.locked().remove(link_id);
    }
}

/// Network came back or the Mac woke: stop waiting out backoff and upload behind shares now.
pub(crate) fn network_back(core: &Core) {
    core.harness().page_shares.wake_now(true);
}

/// Account sign-in or live connection came back: retry behind shares, including ones held while signed out.
pub(crate) fn signed_in(core: &Core) {
    core.harness()
        .page_shares
        .signed_in_again
        .store(true, Ordering::Release);
    core.harness().page_shares.wake_now(true);
}

fn pages_dir(core: &Core) -> Result<(PathBuf, PathBuf), String> {
    let data_dir = (core.config().data_dir.clone())
        .ok_or("Pages need Sikemux's data folder, and this core was started without one")?;
    let pages = data_dir.join(crate::pages::FOLDER);
    Ok((data_dir, pages))
}

/// Indexes a promoted agent-generated asset (`page_show`, generated image, browser/simulator
/// screenshot, recording, PDF, or document) in the local pages index and notifies subscribers.
pub(crate) async fn index_generated_asset(
    core: &Core,
    input: page_index::GeneratedAssetInput,
) -> Result<AssetRef, String> {
    let index = core.harness().page_index.clone();
    let asset = blocking(move || Ok(index.index_generated_asset(&input)))
        .await
        .map_err(|error| error.to_string())??;
    core.changed(What::Read(Topic::Pages));
    Ok(asset)
}

fn asset_kind_from_deliverable(kind: DeliverableKind) -> AssetKind {
    match kind {
        DeliverableKind::Workbook => AssetKind::Workbook,
        DeliverableKind::Deck => AssetKind::Deck,
        DeliverableKind::Pdf => AssetKind::Pdf,
        DeliverableKind::Document => AssetKind::Document,
        DeliverableKind::Image => AssetKind::Image,
        DeliverableKind::Table => AssetKind::Table,
        DeliverableKind::Markdown => AssetKind::Markdown,
        DeliverableKind::Html => AssetKind::Html,
        DeliverableKind::Artifact => AssetKind::Artifact,
        DeliverableKind::Audio => AssetKind::Audio,
        DeliverableKind::Video => AssetKind::Video,
        DeliverableKind::Code | DeliverableKind::Archive | DeliverableKind::File => AssetKind::File,
    }
}

async fn index_deliverable_items(
    core: &Core,
    request: &HarnessRequest,
    deliverables: &DeliverableSet,
) {
    let asker = request.agent_id.clone();
    let owner = asker.clone().unwrap_or_default();
    let agent_name = asker
        .as_deref()
        .and_then(|agent_id| core.names().get(agent_id))
        .map(|named| named.name)
        .unwrap_or_default();
    let project = crate::server::caller::project_of(core, request);
    let ask = asker
        .as_deref()
        .and_then(|agent_id| core.chats().get(agent_id)?.answering());
    let work_id = request.params.get("workId").and_then(Value::as_i64);
    let single_title = (deliverables.items.len() == 1)
        .then_some(deliverables.title.as_deref())
        .flatten();
    let inputs: Vec<page_index::GeneratedAssetInput> = deliverables
        .items
        .iter()
        .map(|item| {
            let title = single_title.unwrap_or(&item.name).to_owned();
            let media_meta_json = serde_json::to_string(&json!({
                "bytes": item.size,
                "mime": item.mime,
                "meta": item.meta,
            }))
            .ok();
            page_index::GeneratedAssetInput {
                id: item.page_id.clone(),
                title,
                project: project.clone(),
                agent: owner.clone(),
                agent_name: agent_name.clone(),
                ask,
                work_id,
                asset_kind: asset_kind_from_deliverable(item.kind),
                source_path: item.path.clone(),
                media_meta_json,
                version_group: None,
                starred: false,
            }
        })
        .collect();
    if inputs.is_empty() {
        return;
    }
    for input in inputs {
        let title = input.title.clone();
        if let Err(error) = index_generated_asset(core, input).await {
            eprintln!("sikemux core: deliverable {title} was not indexed: {error}");
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StaleCardRef {
    pub(crate) card_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) topic_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    pub(crate) artifact_version: u64,
    pub(crate) current_version: u64,
    pub(crate) current_updated_at_ms: u64,
    pub(crate) retired: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactStaleness {
    pub(crate) is_stale: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) stale_cards: Vec<StaleCardRef>,
}

pub(crate) fn compute_artifact_staleness_from_versions(
    provenance: &[ProvenanceRef],
    live_versions: &HashMap<String, TopicCardVersionState>,
) -> ArtifactStaleness {
    let mut stale_cards = Vec::new();
    for entry in provenance {
        let ProvenanceRef::Card {
            card_id,
            version,
            updated_at_ms,
        } = entry
        else {
            continue;
        };
        let Some(live) = live_versions.get(card_id) else {
            continue;
        };
        let version_advanced = live.version > *version;
        let hlc_advanced = updated_at_ms.is_some_and(|ts| live.updated_at_ms > ts);
        if live.retired || version_advanced || hlc_advanced {
            stale_cards.push(StaleCardRef {
                card_id: card_id.clone(),
                topic_key: Some(live.topic_key.clone()),
                title: Some(live.title.clone()),
                artifact_version: *version,
                current_version: live.version,
                current_updated_at_ms: live.updated_at_ms,
                retired: live.retired,
            });
        }
    }
    ArtifactStaleness {
        is_stale: !stale_cards.is_empty(),
        stale_cards,
    }
}

fn parse_derived_from(params: &Value) -> Result<Vec<ProvenanceRef>, String> {
    let Some(raw) = params.get("derivedFrom") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = raw.as_array() else {
        return Err("derivedFrom must be an array of provenance refs".to_owned());
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items.iter().take(32) {
        out.push(ProvenanceRef::parse_value(item)?);
    }
    Ok(out)
}

fn resolve_provenance_versions(
    core: &Core,
    refs: Vec<ProvenanceRef>,
) -> Result<Vec<ProvenanceRef>, String> {
    let card_ids: Vec<String> = refs
        .iter()
        .filter_map(|r| match r {
            ProvenanceRef::Card { card_id, .. } => Some(card_id.clone()),
            ProvenanceRef::Source { .. } => None,
        })
        .collect();
    if card_ids.is_empty() {
        return Ok(refs);
    }
    let live = lookup_topic_card_versions(core, &card_ids);
    let mut resolved = Vec::with_capacity(refs.len());
    for entry in refs {
        match entry {
            ProvenanceRef::Card {
                card_id,
                version,
                updated_at_ms,
            } => {
                if version == 0 {
                    let state = live.get(&card_id).ok_or_else(|| {
                        format!(
                            "derivedFrom card `{card_id}` was not found in memory; pass an explicit `version` or patch the card first"
                        )
                    })?;
                    resolved.push(ProvenanceRef::Card {
                        card_id,
                        version: state.version,
                        updated_at_ms: updated_at_ms.or(Some(state.updated_at_ms)),
                    });
                } else {
                    let stamped_ts = updated_at_ms.or_else(|| {
                        live.get(&card_id)
                            .filter(|s| s.version == version)
                            .map(|s| s.updated_at_ms)
                    });
                    resolved.push(ProvenanceRef::Card {
                        card_id,
                        version,
                        updated_at_ms: stamped_ts,
                    });
                }
            }
            other => resolved.push(other),
        }
    }
    Ok(resolved)
}

fn staleness_for_provenance(core: &Core, provenance: &[ProvenanceRef]) -> ArtifactStaleness {
    let card_ids: Vec<String> = provenance
        .iter()
        .filter_map(|r| match r {
            ProvenanceRef::Card { card_id, .. } => Some(card_id.clone()),
            ProvenanceRef::Source { .. } => None,
        })
        .collect();
    if card_ids.is_empty() {
        return ArtifactStaleness::default();
    }
    let live = lookup_topic_card_versions(core, &card_ids);
    compute_artifact_staleness_from_versions(provenance, &live)
}

/// Keeps the page an agent wrote, or takes one already kept by its id, and opens it in a tab on
/// the agent's desk. A chat's reply shows a card with a picture of it that brings the tab forward.
pub(crate) async fn show_page(
    core: &Arc<Core>,
    mut request: HarnessRequest,
) -> Result<Value, String> {
    if let Some(paths_val) = request.params.get("paths").and_then(Value::as_array) {
        let paths: Vec<String> = paths_val
            .iter()
            .filter_map(Value::as_str)
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        if paths.is_empty() {
            return Err("paths must hold at least one absolute file path".into());
        }
        let title = request
            .params
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        let deliverables = super::deliverables::deliverable_info(
            core,
            sikemux_calls::harness::DeliverableInfoParams {
                paths,
                page_ids: Vec::new(),
                title,
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        index_deliverable_items(core, &request, &deliverables).await;
        return Ok(json!({
            "deliverables": deliverables,
            "note": "Your reply shows a deliverable card for these files. Do not restate their raw paths.",
        }));
    }
    let requested_id = request
        .params
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    if requested_id.is_none() {
        if let Some(path_str) = request.params.get("path").and_then(Value::as_str) {
            let candidate = Path::new(path_str);
            if !sikemux_pages::is_artifact_source(candidate) {
                let title = request
                    .params
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned);
                let deliverables = super::deliverables::deliverable_info(
                    core,
                    sikemux_calls::harness::DeliverableInfoParams {
                        paths: vec![path_str.to_owned()],
                        page_ids: Vec::new(),
                        title,
                    },
                )
                .await
                .map_err(|error| error.to_string())?;
                index_deliverable_items(core, &request, &deliverables).await;
                return Ok(json!({
                    "deliverables": deliverables,
                    "note": "Your reply shows a deliverable card for this file. Do not restate its raw path.",
                }));
            }
        }
    }
    let (_, dir) = pages_dir(core)?;
    let index = core.harness().page_index.clone();
    let asker = request.agent_id.clone();
    let project = crate::server::caller::project_of(core, &request);
    let ask = (asker.as_deref()).and_then(|agent_id| core.chats().get(agent_id)?.answering());
    let derived_from_param = {
        let parsed = parse_derived_from(&request.params)?;
        if parsed.is_empty() {
            parsed
        } else {
            let owner = core.clone();
            blocking(move || Ok(resolve_provenance_versions(&owner, parsed)))
                .await
                .map_err(|error| error.to_string())??
        }
    };
    let roster_names = super::project_roster_names(core, &project);
    let is_revision = requested_id.is_some();
    let (page, owner_agent, content_changed, should_sync, archived_id, lint_warnings) =
        match requested_id {
            Some(id) => {
                if !crate::pages::is_page_id(&id) {
                    return Err(format!(
                        "{id} is no page Sikemux keeps; page_list finds the kept ones"
                    ));
                }
                let explicit_path = request
                    .params
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(PathBuf::from);
                if let Some(path) = explicit_path.as_deref() {
                    if !path.is_absolute() {
                        return Err("path must be absolute".into());
                    }
                    if !sikemux_pages::is_artifact_source(path) {
                        return Err("page_show with id only updates .md or .html artifacts".into());
                    }
                }
                let explicit_title = request
                    .params
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned);
                if crate::pages::page_file(&dir, &id).is_none() {
                    let _ = crate::server::hosts::pages::fetch_from_linked_hosts(core, &id).await;
                }
                // P0-2: Updating an already-shared page triggers background public share upload
                // (`page_shares.wake_now`), so enforce SummaryOnlyEgressGate BEFORE mutating disk.
                let already_shared = blocking({
                    let idx = index.clone();
                    let pid = id.clone();
                    move || {
                        idx.share_of(&pid)
                            .map(|opt| opt.is_some())
                            .map_err(CoreError::from)
                    }
                })
                .await
                .unwrap_or(true);
                if already_shared {
                    let page_meta = blocking({
                        let idx = index.clone();
                        let pid = id.clone();
                        move || Ok(idx.project_and_agent_of(&pid))
                    })
                    .await
                    .ok()
                    .flatten();
                    let mut projects_to_check: Vec<&str> = Vec::new();
                    for candidate_proj in [
                        project.as_str(),
                        request.project.as_str(),
                        page_meta.as_ref().map(|(p, _)| p.as_str()).unwrap_or(""),
                    ] {
                        if !candidate_proj.trim().is_empty()
                            && !projects_to_check.contains(&candidate_proj)
                        {
                            projects_to_check.push(candidate_proj);
                        }
                    }
                    if projects_to_check.is_empty() {
                        projects_to_check.push("");
                    }
                    let candidate_path = explicit_path.clone().or_else(|| {
                        std::fs::read_to_string(sikemux_pages::source_file(&dir, &id))
                            .ok()
                            .map(|s| PathBuf::from(s.trim()))
                    });
                    for effective_project in projects_to_check {
                        if let Some(path) = candidate_path.as_deref() {
                            enforce_candidate_file_summary_egress_for_caller(
                                core,
                                asker.as_deref(),
                                effective_project,
                                &id,
                                &dir,
                                path,
                            )
                            .await?;
                        } else {
                            enforce_page_share_summary_egress_for_caller(
                                core,
                                asker.as_deref(),
                                effective_project,
                                &id,
                            )
                            .await?;
                        }
                    }
                }
                let fallback_agent = asker.clone().unwrap_or_default();
                let fallback_name = asker
                    .as_deref()
                    .and_then(|agent_id| core.names().get(agent_id))
                    .map(|named| named.name)
                    .unwrap_or_default();
                let fallback_project = project.clone();
                let derived_from_update = derived_from_param.clone();
                let roster_for_lint = roster_names.clone();
                blocking(move || {
                let kept = crate::pages::page_file(&dir, &id).is_some();
                if !kept {
                    return Ok(Err(format!(
                        "{id} is no page Sikemux keeps; page_list finds the kept ones"
                    )));
                }
                let is_latest = index.is_latest(&id).unwrap_or(true);
                let existing_title = index
                    .title_of(&id)
                    .or_else(|| crate::pages::title(&dir, &id));
                let (changed, new_title, archived_id, asset_kind, source_path, media_meta_json) =
                    if let Some(path) = explicit_path.as_deref() {
                        if !is_latest {
                            return Ok(Err(format!(
                                "{id} is an older snapshot and cannot be overwritten; pass the latest page id or omit id to publish a new version"
                            )));
                        }
                        match crate::pages::overwrite_versioned(
                            &dir,
                            &id,
                            path,
                            existing_title.as_deref(),
                            explicit_title.as_deref(),
                        ) {
                            Ok(result) => {
                                let title_changed =
                                    existing_title.as_deref() != Some(result.title.as_str());
                                let asset_kind = Some(match AssetKind::from_path(path) {
                                    AssetKind::Markdown => AssetKind::Markdown,
                                    AssetKind::Html => AssetKind::Html,
                                    _ => AssetKind::Artifact,
                                });
                                let source_path = Some(path.to_string_lossy().into_owned());
                                let media_meta_json = std::fs::metadata(path)
                                    .ok()
                                    .map(|meta| json!({ "bytes": meta.len() }).to_string());
                                (
                                    result.changed || title_changed,
                                    Some(result.title),
                                    result.archived_id,
                                    asset_kind,
                                    source_path,
                                    media_meta_json,
                                )
                            }
                            Err(error) => return Ok(Err(error)),
                        }
                    } else if is_latest {
                        match crate::pages::refresh_versioned(&dir, &id, existing_title.as_deref())
                        {
                            Ok(result) => {
                                (result.changed, None, result.archived_id, None, None, None)
                            }
                            Err(error) => return Ok(Err(error)),
                        }
                    } else {
                        (false, None, None, None, None, None)
                    };
                if changed {
                    let _ = std::fs::remove_file(picture_path(&dir, &id));
                }
                let owner = index
                    .shown_by(&id)
                    .map(|(agent, _)| agent)
                    .filter(|agent| !agent.is_empty())
                    .unwrap_or_else(|| fallback_agent.clone());
                adopt_deliverable_share_for_page(&index, &dir, &id, 0);
                let title_override = explicit_title.as_deref().and(new_title.as_deref());
                let indexed_title = if let Some(archived) = archived_id.as_deref() {
                    let fallback_old_title = existing_title.as_deref().unwrap_or("Page");
                    index
                        .archive_and_update(&page_index::RevisionUpdate {
                            id: &id,
                            archived_id: archived,
                            ask,
                            new_title: title_override,
                            fallback_project: &fallback_project,
                            fallback_agent: &fallback_agent,
                            fallback_name: &fallback_name,
                            fallback_old_title,
                            asset_kind,
                            source_path: source_path.as_deref(),
                            media_meta_json: media_meta_json.as_deref(),
                        })
                        .ok()
                        .flatten()
                } else {
                    index
                        .shown_again(&id, ask, changed, title_override)
                        .ok()
                        .flatten()
                };
                if !derived_from_update.is_empty() {
                    if let Err(error) = index.set_provenance(&id, &derived_from_update) {
                        eprintln!(
                            "sikemux core: derived_from for page {id} was not stored: {error}"
                        );
                    }
                }
                let title = indexed_title
                    .or(new_title)
                    .or(existing_title)
                    .unwrap_or_else(|| "Page".to_owned());
                let should_sync = changed || explicit_path.is_some();
                let md_source = explicit_path
                    .clone()
                    .or_else(|| {
                        changed
                            .then(|| {
                                std::fs::read_to_string(sikemux_pages::source_file(&dir, &id))
                                    .ok()
                                    .map(PathBuf::from)
                            })
                            .flatten()
                    })
                    .filter(|src| sikemux_pages::is_markdown_source(src));
                let lint_warnings = md_source
                    .and_then(|src| std::fs::read_to_string(src).ok())
                    .map(|raw| sikemux_pages::audit_markdown(&raw, &roster_for_lint))
                    .unwrap_or_default();
                Ok(Ok((
                    crate::pages::PageRef { id, title },
                    owner,
                    changed,
                    should_sync,
                    archived_id,
                    lint_warnings,
                )))
            })
            .await
            .map_err(|error| error.to_string())??
            }
            None => {
                let path = PathBuf::from(required_text(&request.params, "path")?);
                if !path.is_absolute() {
                    return Err("path must be absolute".into());
                }
                let title = required_text(&request.params, "title")?.to_owned();
                let owner = asker.clone().unwrap_or_default();
                // P0-2: Publishing a new version under an already-shared `(scope, title)` group
                // automatically marks that share dirty for upload; enforce SummaryOnlyEgressGate
                // before writing the new version to disk.
                let shares_same_group = blocking({
                    let idx = index.clone();
                    let proj = project.clone();
                    let own = owner.clone();
                    let ttl = title.clone();
                    move || {
                        idx.share_for_scope_title(&proj, &own, &ttl)
                            .map(|opt| opt.is_some())
                            .map_err(CoreError::from)
                    }
                })
                .await
                .unwrap_or(true);
                if shares_same_group {
                    enforce_candidate_file_summary_egress_for_caller(
                        core,
                        asker.as_deref(),
                        &project,
                        &title,
                        &dir,
                        &path,
                    )
                    .await?;
                }
                let work_id = request.params.get("workId").and_then(Value::as_i64);
                let agent_name = (asker.as_deref())
                    .and_then(|agent_id| core.names().get(agent_id))
                    .map(|named| named.name)
                    .unwrap_or_default();
                let asset_kind = match AssetKind::from_path(&path) {
                    AssetKind::Markdown => AssetKind::Markdown,
                    AssetKind::Html => AssetKind::Html,
                    _ => AssetKind::Artifact,
                };
                let source_path = Some(path.to_string_lossy().into_owned());
                let mut asset_input = page_index::GeneratedAssetInput {
                    project: project.clone(),
                    agent: owner.clone(),
                    agent_name,
                    ask,
                    work_id,
                    asset_kind,
                    source_path,
                    ..Default::default()
                };
                let derived_from_new = derived_from_param.clone();
                let roster_for_lint = roster_names.clone();
                let (page, lint_warnings) = blocking(move || {
                    let page = crate::pages::publish(&dir, &path, &title);
                    let mut lint_warnings = Vec::new();
                    if let Ok(page) = &page {
                        asset_input.id = Some(page.id.clone());
                        asset_input.title = page.title.clone();
                        asset_input.media_meta_json = std::fs::metadata(&path)
                            .ok()
                            .map(|meta| json!({ "bytes": meta.len() }).to_string());
                        if let Err(error) = index.index_generated_asset(&asset_input) {
                            eprintln!("sikemux core: page {} was not indexed: {error}", page.id);
                        }
                        if !derived_from_new.is_empty() {
                            if let Err(error) = index.set_provenance(&page.id, &derived_from_new) {
                                eprintln!(
                                "sikemux core: derived_from for page {} was not stored: {error}",
                                page.id
                            );
                            }
                        }
                        adopt_deliverable_share_for_page(&index, &dir, &page.id, 1);
                        if sikemux_pages::is_markdown_source(&path) {
                            if let Ok(raw) = std::fs::read_to_string(&path) {
                                lint_warnings =
                                    sikemux_pages::audit_markdown(&raw, &roster_for_lint);
                            }
                        }
                    }
                    Ok(page.map(|page| (page, lint_warnings)))
                })
                .await
                .map_err(|error| error.to_string())??;
                (page, owner, true, true, None, lint_warnings)
            }
        };
    if content_changed {
        core.changed(What::ReadIn(
            Topic::Pages,
            None,
            Some(vec![page.id.clone()]),
        ));
        if is_revision {
            let version = core
                .harness()
                .page_index
                .version_info(&page.id)
                .map(|info| info.versions);
            crate::server::questions::note_page_updated(
                core,
                &page.id,
                &page.title,
                version,
                asker.as_deref(),
            );
        }
    } else {
        core.changed(What::Read(Topic::Pages));
    }
    core.harness().page_shares.wake_now(true);
    let (_, kept) = pages_dir(core)?;
    let in_chat = (asker.as_deref()).is_none_or(|agent_id| core.chats().get(agent_id).is_some());
    let quiet = in_chat
        && asker
            .as_deref()
            .is_some_and(|agent_id| super::is_quiet_page_agent(core, agent_id));
    let person_turn = !asker
        .as_deref()
        .is_some_and(|agent_id| super::is_background_agent(core, agent_id));
    let mut on_desk = false;
    let mut shut = false;
    if core.window().is_open() {
        request.params = json!({
            "id": page.id,
            "title": page.title,
            "agent": owner_agent,
            "picture": in_chat,
            "quiet": quiet,
            "personTurn": person_turn,
        });
        let shown = forward(core, request).await;
        on_desk = shown.is_ok();
        shut = (shown.as_ref().ok()).is_some_and(|shown| shown["shut"] == true);
        if let Some(picture) = shown
            .as_ref()
            .ok()
            .and_then(|shown| shown["picture"].as_str())
        {
            if keep_picture(&kept, &page.id, picture).await {
                core.changed(What::ReadIn(
                    Topic::Pages,
                    None,
                    Some(vec![page.id.clone()]),
                ));
            }
        }
    }
    if let Some(agent_id) = asker.as_deref() {
        shown_by(core, agent_id, &page);
    }
    if should_sync {
        crate::server::hosts::pages::sync_shown(
            core,
            asker.as_deref(),
            (!owner_agent.is_empty()).then_some(owner_agent.as_str()),
            &project,
            &page.id,
            &page.title,
            ask,
        )
        .await;
        if let Some(archived_id) = archived_id.as_deref() {
            crate::server::hosts::pages::sync_archived(
                core,
                asker.as_deref(),
                (!owner_agent.is_empty()).then_some(owner_agent.as_str()),
                &project,
                archived_id,
                &page.id,
                &page.title,
            )
            .await;
        }
    }
    let note = match (on_desk, in_chat) {
        (true, true) if shut => PAGE_ON_SHUT_DESK,
        (true, true) => PAGE_IN_TAB,
        (true, false) => PAGE_ON_DESK,
        (false, _) => PAGE_NO_WINDOW,
    };
    let kept = if asker
        .as_deref()
        .is_some_and(|agent_id| core.names().reports_to(agent_id).is_some())
    {
        format!(
            "Sikemux keeps it as artifact {id} and attaches a verified link automatically to your lead report (no need to retype the 32-char id in completion prose). To name it to the person, link [{title}]({uri}{id}).",
            id = page.id,
            title = clean_link_title(&page.title),
            uri = sikemux_view::chat::ARTIFACT_URI,
        )
    } else {
        format!(
            "Sikemux keeps it as artifact {id} until you delete it: page_list finds it and page_show with that id opens it again. To name it in a message to the person, link its title as [{title}]({uri}{id}); never write the bare id.",
            id = page.id,
            title = clean_link_title(&page.title),
            uri = sikemux_view::chat::ARTIFACT_URI,
        )
    };
    let (existing_share, stored_provenance, staleness) = {
        let index = core.harness().page_index.clone();
        let owner = core.clone();
        let id = page.id.clone();
        blocking(move || {
            let shared = index.share_status(&id).ok().flatten();
            let provenance = index.provenance(&id).unwrap_or_default();
            let staleness = staleness_for_provenance(&owner, &provenance);
            Ok((shared, provenance, staleness))
        })
        .await
        .ok()
        .map(|(shared, provenance, staleness)| {
            let share = shared.map(|(link, problem)| {
                let anyone = link.access_level.as_deref().unwrap_or("public") == "public";
                let resolved_url = try_share_url_for_recorded_server(
                    core,
                    link.server_id.as_deref(),
                    link.app_origin.as_deref(),
                    &link.id,
                    &link.key,
                    || {
                        server_for_page_context(
                            core,
                            (!project.is_empty()).then_some(project.as_str()),
                            asker.as_deref(),
                        )
                    },
                );
                let problem = if resolved_url.is_none() {
                    problem.or_else(|| {
                        Some("the server holding this shared link is not connected".to_owned())
                    })
                } else {
                    problem
                };
                PageShare {
                    url: resolved_url.unwrap_or_default(),
                    expires_at: 0,
                    anyone,
                    problem,
                    access_level: link.access_level,
                    org_id: link.org_id,
                    project_id: link.project_id,
                }
            });
            (share, provenance, staleness)
        })
        .unwrap_or((None, Vec::new(), ArtifactStaleness::default()))
    };
    let mut answer = json!({ "page": page, "note": format!("{note} {kept}") });
    if let (Some(shared), Some(object)) = (existing_share, answer.as_object_mut()) {
        object.insert(
            "shared".into(),
            serde_json::to_value(shared).unwrap_or_default(),
        );
    }
    if !stored_provenance.is_empty() {
        if let Some(object) = answer.as_object_mut() {
            object.insert("derivedFrom".into(), json!(stored_provenance));
            object.insert("isStale".into(), json!(staleness.is_stale));
            if !staleness.stale_cards.is_empty() {
                object.insert("staleCards".into(), json!(staleness.stale_cards));
            }
        }
    }
    if !lint_warnings.is_empty() {
        if let Some(object) = answer.as_object_mut() {
            object.insert(
                "warnings".into(),
                serde_json::to_value(&lint_warnings).unwrap_or_default(),
            );
        }
    }
    Ok(answer)
}

/// The latest version of each page agents showed, newest first, or metadata and a text excerpt
/// for one specific kept snapshot when `id` is provided.
pub(crate) async fn list_pages(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let (_, dir) = pages_dir(core)?;
    let index = core.harness().page_index.clone();
    let open_calls = core.harness().questions.open_ids();
    if let Some(id) = request
        .params
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        if !crate::pages::is_page_id(id) {
            return Err("id must be a 32-character page id from page_show or page_list".into());
        }
        let id = id.to_owned();
        if crate::pages::page_file(&dir, &id).is_none() {
            let _ = crate::server::hosts::pages::fetch_from_linked_hosts(core, &id).await;
        }
        let id_read = id.clone();
        let index_read = index.clone();
        let owner_read = core.clone();
        let (mut meta, needs_remote_share, lookup_agent, lookup_project, lookup_title) =
            blocking(move || {
                let Some(page_path) = crate::pages::page_file(&dir, &id_read) else {
                    return Ok(Err(format!(
                        "{id_read} is no page Sikemux keeps; page_list finds the kept ones"
                    )));
                };
                adopt_deliverable_share_for_page(&index_read, &dir, &id_read, 0);
                let html = crate::pages::read_file_html(&page_path)
                    .map_err(|error| format!("could not read page {id_read}: {error}"))?;
                let (excerpt, truncated) = crate::pages::text_excerpt(&html, MAX_EXCERPT_CHARS);
                let source_path =
                    std::fs::read_to_string(crate::pages::source_file(&dir, &id_read))
                        .ok()
                        .map(|path| path.trim().to_owned())
                        .filter(|path| !path.is_empty());
                let (mut meta, needs_remote_share, lookup_agent, lookup_project, lookup_title) =
                    match index_read.get(&id_read, &open_calls).ok().flatten() {
                        Some(mut page) => {
                            rebind_listed_page_share_url(&owner_read, &mut page);
                            let needs_remote = page.shared.is_none();
                            let agent = Some(page.agent_id.clone());
                            let project =
                                (!page.project.is_empty()).then_some(page.project.clone());
                            let title = Some(page.title.clone());
                            page.agent = crate::server::names::at_name(&page.agent);
                            let superseded = page.version > 0
                                && page.versions > 0
                                && page.version < page.versions;
                            let mut value =
                                serde_json::to_value(&page).unwrap_or_else(|_| json!({}));
                            if let Some(object) = value.as_object_mut() {
                                object.insert("superseded".into(), json!(superseded));
                            }
                            (value, needs_remote, agent, project, title)
                        }
                        None => {
                            let title = crate::pages::title(&dir, &id_read)
                                .unwrap_or_else(|| "Page".to_owned());
                            let value = json!({
                                "id": id_read,
                                "title": title,
                                "version": 1,
                                "versions": 1,
                                "latestId": id_read,
                                "superseded": false,
                            });
                            (value, true, None, None, Some(title))
                        }
                    };
                let provenance = index_read.provenance(&id_read).unwrap_or_default();
                let legacy_derived = if provenance.is_empty() {
                    index_read.derived_from(&id_read).unwrap_or_default()
                } else {
                    Vec::new()
                };
                let staleness = staleness_for_provenance(&owner_read, &provenance);
                if let Some(object) = meta.as_object_mut() {
                    object.insert("path".into(), json!(page_path.to_string_lossy()));
                    if let Some(source) = source_path {
                        object.insert("sourcePath".into(), json!(source));
                    }
                    if !provenance.is_empty() {
                        object.insert("derivedFrom".into(), json!(provenance));
                        object.insert("isStale".into(), json!(staleness.is_stale));
                        if !staleness.stale_cards.is_empty() {
                            object.insert("staleCards".into(), json!(staleness.stale_cards));
                        }
                    } else if !legacy_derived.is_empty() {
                        object.insert("derivedFrom".into(), json!(legacy_derived));
                        object.insert("isStale".into(), json!(false));
                    }
                    object.insert("excerpt".into(), json!(excerpt));
                    object.insert("truncated".into(), json!(truncated));
                }
                Ok(Ok((
                    meta,
                    needs_remote_share,
                    lookup_agent,
                    lookup_project,
                    lookup_title,
                )))
            })
            .await
            .map_err(|error| error.to_string())??;
        if needs_remote_share
            && core
                .servers()
                .list()
                .into_iter()
                .any(|server| !server.remote.links().is_empty())
        {
            if let Some(link) = crate::server::hosts::pages::find_share_elsewhere(
                core,
                crate::server::hosts::pages::FindPageShareParams {
                    page_id: Some(id.clone()),
                    agent: lookup_agent.clone(),
                    title: lookup_title.clone(),
                    share_id: None,
                },
            )
            .await
            {
                let index_save = core.harness().page_index.clone();
                let (id_save, agent_save, title_save, link_save) = (
                    id.clone(),
                    lookup_agent.clone().unwrap_or_default(),
                    lookup_title.unwrap_or_default(),
                    link.clone(),
                );
                let _ = blocking(move || {
                    index_save
                        .record_synced_share(&id_save, &agent_save, &title_save, &link_save)
                        .map_err(CoreError::from)
                })
                .await;
                let anyone = link.access_level.as_deref().unwrap_or("public") == "public";
                let resolved_url = try_share_url_for_recorded_server(
                    core,
                    link.server_id.as_deref(),
                    link.app_origin.as_deref(),
                    &link.id,
                    &link.key,
                    || {
                        server_for_page_context(
                            core,
                            lookup_project.as_deref(),
                            lookup_agent.as_deref(),
                        )
                    },
                );
                let shared = PageShare {
                    problem: resolved_url
                        .is_none()
                        .then(|| "the server holding this shared link is not connected".to_owned()),
                    url: resolved_url.unwrap_or_default(),
                    expires_at: 0,
                    anyone,
                    access_level: link.access_level,
                    org_id: link.org_id,
                    project_id: link.project_id,
                };
                if let Some(object) = meta.as_object_mut() {
                    object.insert(
                        "shared".into(),
                        serde_json::to_value(shared).unwrap_or_default(),
                    );
                }
            }
        }
        if let Some(agent_id) = request.agent_id.as_deref() {
            if lookup_agent
                .as_deref()
                .is_some_and(|author| author.starts_with("teammate:"))
            {
                core.space()
                    .taint()
                    .mark_untrusted(agent_id, &format!("teammate_page:{id}"));
            }
        }
        return Ok(json!({ "page": meta }));
    }
    let words = request.params.get("words").and_then(Value::as_str);
    let words: Vec<String> = (words.unwrap_or_default().split_whitespace())
        .take(8)
        .map(str::to_owned)
        .collect();
    let every = request.params.get("allProjects").and_then(Value::as_bool) == Some(true);
    let project = (!every).then(|| crate::server::caller::project_of(core, request));
    let words_local = words.clone();
    let project_local = project.clone();
    let local_pages = blocking(move || {
        Ok(index.list(
            &words_local,
            project_local.as_deref(),
            &open_calls,
            page_index::MOST_LISTED,
        ))
    })
    .await
    .map_err(|error| error.to_string())??;
    let remote_pages = crate::server::hosts::pages::list_elsewhere(
        core,
        request.agent_id.as_deref(),
        project.as_deref(),
        &words,
        every,
        page_index::MOST_LISTED,
    )
    .await;
    let mut pages = crate::server::hosts::pages::merge_listed(
        local_pages,
        remote_pages,
        page_index::MOST_LISTED as usize,
    );
    let share_ids = collect_listed_share_ids(&pages);
    let (provenance_by_page, live_card_versions, share_servers) = {
        let index_prov = core.harness().page_index.clone();
        let owner_prov = core.clone();
        let ids: Vec<String> = pages.iter().map(|p| p.id.clone()).collect();
        blocking(move || {
            let prov_map = index_prov.provenance_map(&ids).unwrap_or_default();
            let card_ids: Vec<String> = prov_map
                .values()
                .flat_map(|refs| refs.iter())
                .filter_map(|r| match r {
                    ProvenanceRef::Card { card_id, .. } => Some(card_id.clone()),
                    ProvenanceRef::Source { .. } => None,
                })
                .collect();
            let live = lookup_topic_card_versions(&owner_prov, &card_ids);
            let servers = index_prov
                .share_servers_by_ids(&share_ids)
                .unwrap_or_default();
            Ok((prov_map, live, servers))
        })
        .await
        .unwrap_or_else(|_| (HashMap::new(), HashMap::new(), HashMap::new()))
    };
    for page in &mut pages {
        rebind_listed_page_share_url_with(core, page, &share_servers);
        page.agent = crate::server::names::at_name(&page.agent);
    }
    let enriched_pages: Vec<Value> = pages
        .into_iter()
        .map(|page| {
            let page_id = page.id.clone();
            let mut val = serde_json::to_value(&page).unwrap_or_else(|_| json!({}));
            if let (Some(refs), Some(obj)) = (provenance_by_page.get(&page_id), val.as_object_mut())
            {
                let staleness = compute_artifact_staleness_from_versions(refs, &live_card_versions);
                obj.insert("derivedFrom".into(), json!(refs));
                obj.insert("isStale".into(), json!(staleness.is_stale));
                if !staleness.stale_cards.is_empty() {
                    obj.insert("staleCards".into(), json!(staleness.stale_cards));
                }
            }
            val
        })
        .collect();
    if every {
        return Ok(json!({ "pages": enriched_pages }));
    }
    Ok(json!({
        "pages": enriched_pages,
        "note": "Only this project's. allProjects: true lists every project's too, and the pages shown before Sikemux kept a list of them.",
    }))
}

fn parse_requested_share_access(params: &Value) -> Result<Option<String>, String> {
    match params
        .get("access")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(level @ ("org" | "public")) => Ok(Some(level.to_owned())),
        Some(other) => Err(format!(
            "invalid access '{other}': expected 'org' or 'public'"
        )),
        None => Ok(None),
    }
}

/// Shares a kept page, workspace deliverable file, or multi-item bundle through a sealed link,
/// or stops sharing it, for an agent's `page_share` tool.
pub(super) async fn share_page_tool(
    core: &Core,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let stop = request.params.get("stop").and_then(Value::as_bool) == Some(true);
    let has_deliverable_params = request.params.get("path").is_some()
        || request.params.get("paths").is_some()
        || request.params.get("ids").is_some()
        || request.params.get("shareId").is_some();

    if has_deliverable_params {
        let mut sources = Vec::new();
        if let Some(path) = request
            .params
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            sources.push(sikemux_calls::harness::ShareSource::File {
                path: path.to_owned(),
                title: None,
            });
        }
        if let Some(paths) = request.params.get("paths").and_then(Value::as_array) {
            for entry in paths {
                if let Some(path) = entry.as_str().map(str::trim).filter(|p| !p.is_empty()) {
                    sources.push(sikemux_calls::harness::ShareSource::File {
                        path: path.to_owned(),
                        title: None,
                    });
                }
            }
        }
        if let Some(id) = request
            .params
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            sources.push(sikemux_calls::harness::ShareSource::Page {
                id: id.to_owned(),
                title: None,
            });
        }
        if let Some(ids) = request.params.get("ids").and_then(Value::as_array) {
            for entry in ids {
                if let Some(id) = entry.as_str().map(str::trim).filter(|id| !id.is_empty()) {
                    sources.push(sikemux_calls::harness::ShareSource::Page {
                        id: id.to_owned(),
                        title: None,
                    });
                }
            }
        }
        let share_id = request
            .params
            .get("shareId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);

        if stop {
            super::deliverables::stop_deliverable_share(
                core,
                sikemux_calls::harness::StopDeliverableShareParams {
                    share_id: share_id.clone(),
                    path: None,
                    items: sources,
                },
            )
            .await
            .map_err(|error| error.to_string())?;
            return Ok(json!({ "shareId": share_id, "stopped": true }));
        }
        if sources.is_empty() {
            return Err("page_share needs id, path, paths, or ids".into());
        }
        let title = request
            .params
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        let requested_access = parse_requested_share_access(&request.params)?;
        enforce_deliverable_share_summary_egress(core, request, &sources).await?;
        let result = super::deliverables::share_deliverable(
            core,
            sikemux_calls::harness::ShareDeliverableParams {
                items: sources,
                title,
                told: true,
                strip_speaker_notes: true,
                share_id,
                access_level: requested_access,
                org_id: None,
                project_id: None,
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        let mut answer = json!({
            "shareId": result.share.share_id,
            "url": result.share.url,
            "title": result.share.title,
            "kind": result.share.kind,
            "itemCount": result.share.item_count,
            "items": result.items,
            "access": result.share.access_level.as_deref().unwrap_or("public"),
        });
        if let (Some(org_id), Some(object)) =
            (result.share.org_id.as_deref(), answer.as_object_mut())
        {
            object.insert("orgId".into(), json!(org_id));
        }
        return Ok(answer);
    }

    let id = required_text(&request.params, "id")?.trim().to_owned();
    if !crate::pages::is_page_id(&id) {
        return Err("id must be a 32-character page id from page_show or page_list".into());
    }
    if stop {
        stop_page_share(core, PageParams::new(&id))
            .await
            .map_err(|error| error.to_string())?;
        return Ok(json!({ "id": id, "stopped": true }));
    }
    enforce_page_share_summary_egress(core, request, &id).await?;
    let requested_access = parse_requested_share_access(&request.params)?;
    let share = share_page(
        core,
        SharePageParams {
            id: id.clone(),
            lifetime_ms: 0,
            anyone: requested_access.as_deref() == Some("public"),
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: requested_access,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .map_err(|error| error.to_string())?;
    let mut answer = json!({
        "id": id,
        "url": share.url,
        "access": share.access_level.as_deref().unwrap_or("public"),
    });
    if let (Some(org_id), Some(object)) = (share.org_id.as_deref(), answer.as_object_mut()) {
        object.insert("orgId".into(), json!(org_id));
    }
    Ok(answer)
}

const MAX_SHARE_GATE_BYTES: u64 = 12 * 1024 * 1024;

fn resolve_page_share_summary_policy(
    core: &Core,
    request: &HarnessRequest,
) -> Result<
    Option<(
        crate::server::space::summary_egress::ScopeEgressPolicy,
        Vec<String>,
        String,
    )>,
    String,
> {
    let project = crate::server::caller::project_of(core, request);
    let Some((policy, excerpts)) =
        crate::server::space::summary_egress::resolve_active_egress_policy(
            core,
            request.agent_id.as_deref(),
            &project,
            None,
        )?
    else {
        return Ok(None);
    };
    Ok(Some((policy, excerpts, project)))
}

pub(crate) async fn enforce_page_share_summary_egress(
    core: &Core,
    request: &HarnessRequest,
    page_id: &str,
) -> Result<(), String> {
    let project = crate::server::caller::project_of(core, request);
    enforce_page_share_summary_egress_for_caller(
        core,
        request.agent_id.as_deref(),
        &project,
        page_id,
    )
    .await
}

pub(crate) async fn enforce_page_share_summary_egress_for_caller(
    core: &Core,
    agent_id: Option<&str>,
    project: &str,
    page_id: &str,
) -> Result<(), String> {
    let Some((policy, excerpts)) =
        crate::server::space::summary_egress::resolve_active_egress_policy(
            core, agent_id, project, None,
        )?
    else {
        return Ok(());
    };
    let (_, dir) = pages_dir(core).map_err(|error| error.to_string())?;
    if crate::pages::page_file(&dir, page_id).is_none() {
        if let Some(arc) = core.arc() {
            let _ = crate::server::hosts::pages::fetch_from_linked_hosts(&arc, page_id).await;
        }
    }
    let Some(file_path) = crate::pages::page_file(&dir, page_id) else {
        return Err(format!(
            "External page share blocked fail-closed by SummaryOnlyEgressGate: page `{page_id}` could not be located locally or from linked hosts for verification."
        ));
    };
    enforce_file_path_with_policy(
        file_path,
        page_id.to_owned(),
        dir,
        policy,
        excerpts,
        project.to_owned(),
    )
    .await
}

async fn enforce_candidate_file_summary_egress_for_caller(
    core: &Core,
    agent_id: Option<&str>,
    project: &str,
    page_label: &str,
    dir: &Path,
    candidate_path: &Path,
) -> Result<(), String> {
    let Some((policy, excerpts)) =
        crate::server::space::summary_egress::resolve_active_egress_policy(
            core, agent_id, project, None,
        )?
    else {
        return Ok(());
    };
    enforce_file_path_with_policy(
        candidate_path.to_path_buf(),
        page_label.to_owned(),
        dir.to_path_buf(),
        policy,
        excerpts,
        project.to_owned(),
    )
    .await
}

async fn enforce_file_path_with_policy(
    file_path: PathBuf,
    page_id_owned: String,
    dir_clone: PathBuf,
    policy: crate::server::space::summary_egress::ScopeEgressPolicy,
    excerpts: Vec<String>,
    project: String,
) -> Result<(), String> {
    blocking(move || {
        let meta = std::fs::metadata(&file_path).map_err(|error| {
            CoreError::from(format!(
                "SummaryOnlyEgressGate could not stat page `{page_id_owned}`: {error}"
            ))
        })?;
        if meta.len() > MAX_SHARE_GATE_BYTES {
            return Err(CoreError::from(format!(
                "External page share blocked by SummaryOnlyEgressGate: page `{page_id_owned}` exceeds max verification size."
            )));
        }
        let is_compressed = crate::pages::is_compressed_page(&file_path);
        let content = if is_compressed {
            crate::pages::read_file_html(&file_path).map_err(|error| {
                CoreError::from(format!(
                    "SummaryOnlyEgressGate could not decompress page `{page_id_owned}`: {error}"
                ))
            })?
        } else {
            std::fs::read_to_string(&file_path).map_err(|error| {
                CoreError::from(format!(
                    "SummaryOnlyEgressGate could not read page `{page_id_owned}`: {error}"
                ))
            })?
        };
        if content.len() as u64 > MAX_SHARE_GATE_BYTES {
            return Err(CoreError::from(format!(
                "External page share blocked by SummaryOnlyEgressGate: decompressed page `{page_id_owned}` exceeds max verification size."
            )));
        }
        let is_html = is_compressed
            || file_path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "html" | "htm"));
        let project_root = (!project.is_empty()).then_some(std::path::Path::new(&project));
        let excerpt_refs: Vec<&str> = excerpts.iter().map(String::as_str).collect();
        if is_html {
            // Check the fully inlined share output so local assets cannot bypass verification,
            // failing closed if `for_share` errors (P2-1).
            let inlined = if crate::pages::is_page_id(&page_id_owned)
                && crate::pages::page_file(&dir_clone, &page_id_owned).is_some()
            {
                crate::pages::for_share(
                    &dir_clone,
                    &page_id_owned,
                    &content,
                    MAX_SHARE_GATE_BYTES as usize,
                )
                .map_err(|error| {
                    CoreError::from(format!(
                        "External page share blocked fail-closed by SummaryOnlyEgressGate: could not prepare HTML for verification ({error})."
                    ))
                })?
            } else {
                content.clone()
            };
            crate::server::space::summary_egress::enforce_html_unmodified_strict(
                &inlined,
                policy,
                vec![format!("page:{page_id_owned}")],
                excerpt_refs,
                project_root,
            )
            .map(|_| ())
            .map_err(|reason| {
                CoreError::from(format!(
                    "External page share blocked by SummaryOnlyEgressGate: {reason}"
                ))
            })
        } else {
            crate::server::space::summary_egress::enforce_unmodified_strict(
                &crate::server::space::summary_egress::SummaryEgressRequest {
                    text: &content,
                    mode: crate::server::space::summary_egress::SummaryEgressMode::StrictBlock,
                    policy,
                    source_refs: vec![format!("page:{page_id_owned}")],
                    raw_source_excerpts: excerpt_refs,
                    project_root,
                },
                true,
            )
            .map(|_| ())
            .map_err(|reason| {
                CoreError::from(format!(
                    "External page share blocked by SummaryOnlyEgressGate: {reason}"
                ))
            })
        }
    })
    .await
    .map_err(|error| error.to_string())
}

async fn enforce_deliverable_share_summary_egress(
    core: &Core,
    request: &HarnessRequest,
    sources: &[sikemux_calls::harness::ShareSource],
) -> Result<(), String> {
    let Some((policy, excerpts, project)) = resolve_page_share_summary_policy(core, request)?
    else {
        return Ok(());
    };
    for source in sources {
        match source {
            sikemux_calls::harness::ShareSource::Page { id, .. } => {
                enforce_page_share_summary_egress(core, request, id).await?;
            }
            sikemux_calls::harness::ShareSource::File { path, .. } => {
                let path_owned = path.clone();
                let policy_clone = policy.clone();
                let excerpts_clone = excerpts.clone();
                let project_clone = project.clone();
                blocking(move || {
                    let meta = std::fs::metadata(&path_owned).map_err(|error| {
                        CoreError::from(format!(
                            "SummaryOnlyEgressGate could not stat deliverable `{path_owned}`: {error}"
                        ))
                    })?;
                    if meta.len() > MAX_SHARE_GATE_BYTES {
                        return Err(CoreError::from(format!(
                            "External deliverable share blocked by SummaryOnlyEgressGate: file `{path_owned}` exceeds max verification size."
                        )));
                    }
                    let bytes = std::fs::read(&path_owned).map_err(|error| {
                        CoreError::from(format!(
                            "SummaryOnlyEgressGate could not read deliverable `{path_owned}`: {error}"
                        ))
                    })?;
                    let Ok(text) = std::str::from_utf8(&bytes) else {
                        return Err(CoreError::from(format!(
                            "External deliverable share blocked by SummaryOnlyEgressGate: binary file `{path_owned}` cannot be verified as summary-only."
                        )));
                    };
                    let project_root =
                        (!project_clone.is_empty()).then_some(std::path::Path::new(&project_clone));
                    let excerpt_refs: Vec<&str> =
                        excerpts_clone.iter().map(String::as_str).collect();
                    let is_html = std::path::Path::new(&path_owned)
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| {
                            matches!(e.to_ascii_lowercase().as_str(), "html" | "htm")
                        });
                    let source_ref = crate::server::space::summary_egress::format_scope_ref(
                        &policy_clone.scope_key,
                    );
                    if is_html {
                        crate::server::space::summary_egress::enforce_html_unmodified_strict(
                            text,
                            policy_clone,
                            vec![source_ref],
                            excerpt_refs,
                            project_root,
                        )
                        .map(|_| ())
                        .map_err(|reason| {
                            CoreError::from(format!(
                                "External deliverable share blocked by SummaryOnlyEgressGate: {reason}"
                            ))
                        })
                    } else {
                        crate::server::space::summary_egress::enforce_unmodified_strict(
                            &crate::server::space::summary_egress::SummaryEgressRequest {
                                text,
                                mode: crate::server::space::summary_egress::SummaryEgressMode::StrictBlock,
                                policy: policy_clone,
                                source_refs: vec![source_ref],
                                raw_source_excerpts: excerpt_refs,
                                project_root,
                            },
                            true,
                        )
                        .map(|_| ())
                        .map_err(|reason| {
                            CoreError::from(format!(
                                "External deliverable share blocked by SummaryOnlyEgressGate: {reason}"
                            ))
                        })
                    }
                })
                .await
                .map_err(|error| error.to_string())?;
            }
        }
    }
    Ok(())
}

/// All versions in `params.id`'s version group, ordered newest-first, merging versions held on
/// reachable linked hosts.
pub(crate) async fn page_versions(
    core: &Core,
    params: PageVersionsParams,
) -> CoreResult<PageVersions> {
    let id = params.id.trim().to_owned();
    if !crate::pages::is_page_id(&id) {
        return Err("invalid artifact id".into());
    }
    let (_, dir) = pages_dir(core)?;
    let index = core.harness().page_index.clone();
    if crate::pages::page_file(&dir, &id).is_none() && !index.has_page(&id) {
        if let Some(arc) = core.arc() {
            let _ = crate::server::hosts::pages::fetch_from_linked_hosts(&arc, &id).await;
        }
    }
    let open_calls = core.harness().questions.open_ids();
    let (found, project_and_title) = blocking({
        let index = index.clone();
        let dir = dir.clone();
        let id = id.clone();
        move || {
            let found = index.versions(&id, &open_calls).map_err(CoreError::from)?;
            let scope = found.as_ref().and_then(|group| {
                let project = index.shown_by(&id).map(|(_, project)| project)?;
                let title = group.versions.first().map(|v| v.title.clone())?;
                Some((project, title))
            });
            if let Some(found) = found {
                return Ok((Some(found), scope));
            }
            if crate::pages::page_file(&dir, &id).is_some() {
                let title = crate::pages::title(&dir, &id).unwrap_or_else(|| "Page".to_owned());
                return Ok((
                    Some(PageVersions {
                        latest_id: id.clone(),
                        versions: vec![PageVersion {
                            id,
                            version: 1,
                            title,
                            created_at: 0,
                            agent: String::new(),
                            agent_id: String::new(),
                            pinned: false,
                            life: sikemux_calls::harness::PageLife::Kept,
                            is_latest: true,
                        }],
                    }),
                    None,
                ));
            }
            Ok((None, None))
        }
    })
    .await?;
    let Some(local) = found else {
        return Err("that artifact could not be found".into());
    };
    let Some((project, title)) = project_and_title.filter(|(p, t)| !p.is_empty() && !t.is_empty())
    else {
        return Ok(local);
    };
    let Some(arc) = core.arc() else {
        return Ok(local);
    };
    let remote = crate::server::hosts::pages::versions_elsewhere(&arc, &project, &title).await;
    if remote.is_empty() {
        return Ok(local);
    }
    Ok(merge_page_versions(local, remote))
}

fn merge_page_versions(local: PageVersions, remote: Vec<PageVersion>) -> PageVersions {
    let mut by_id: std::collections::HashMap<String, (bool, PageVersion)> =
        std::collections::HashMap::new();
    let mut pinned = false;
    for version in local.versions {
        pinned |= version.pinned;
        by_id.insert(version.id.clone(), (true, version));
    }
    let mut added_remote = false;
    for version in remote {
        pinned |= version.pinned;
        by_id.entry(version.id.clone()).or_insert_with(|| {
            added_remote = true;
            (false, version)
        });
    }
    if !added_remote {
        let mut versions = by_id
            .into_values()
            .map(|(_, mut v)| {
                v.pinned = pinned;
                v
            })
            .collect::<Vec<_>>();
        sikemux_base::sort::by_key(&mut versions, |a| std::cmp::Reverse(a.version));
        let latest_id = versions
            .first()
            .map(|v| v.id.clone())
            .unwrap_or(local.latest_id);
        return PageVersions {
            latest_id,
            versions,
        };
    }
    let mut versions: Vec<PageVersion> = by_id
        .into_values()
        .map(|(_, mut v)| {
            v.pinned = pinned;
            v.is_latest = false;
            v
        })
        .collect();
    sikemux_base::sort::by(&mut versions, |a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    for (idx, version) in versions.iter_mut().enumerate() {
        version.version = (idx + 1) as u64;
    }
    versions.reverse();
    let latest_id = versions
        .first()
        .map(|v| v.id.clone())
        .unwrap_or(local.latest_id);
    if let Some(first) = versions.first_mut() {
        first.is_latest = true;
    }
    PageVersions {
        latest_id,
        versions,
    }
}

/// Enriches a `sikemux://artifact/<id>` chat context item with its version ordinal and group
/// status so the agent knows when the person is commenting on a superseded snapshot.
pub(crate) fn artifact_context(
    core: &Core,
    id: &str,
    title: &str,
    existing_text: &str,
) -> Option<String> {
    let id = id.trim();
    if !crate::pages::is_page_id(id) {
        return None;
    }
    let existing = existing_text.trim();
    if let Some(info) = core.harness().page_index.version_info(id) {
        let marker = format!("v{} of {}", info.version, info.versions);
        if existing.contains(&marker) {
            return None;
        }
        let display_title = if info.title.is_empty() {
            title
        } else {
            &info.title
        };
        let base = if existing.is_empty() {
            format!("Written over the artifact \"{display_title}\" (page id {id}).")
        } else {
            existing.to_owned()
        };
        let detail = if info.versions > 1 && info.version < info.versions {
            format!(
                "Viewing {marker} (superseded; latest is v{} page id {}). Call page_list with id \"{}\" to inspect this snapshot.",
                info.versions, info.latest_id, info.id
            )
        } else if info.versions > 1 {
            format!("Viewing {marker} (latest).")
        } else {
            format!("Viewing {marker}.")
        };
        return Some(format!("{base} {detail}"));
    }
    if existing.is_empty() && !title.is_empty() {
        return Some(format!(
            "Written over the artifact \"{title}\" (page id {id})."
        ));
    }
    None
}

/// Every page agents showed in a project, across all projects when `project` is empty, or for one
/// agent and its spawned workers when `agent` is set. Federates across reachable linked hosts so
/// remote worker artifacts remain visible even if push sync was missed.
pub(crate) async fn library(core: &Core, params: PagesParams) -> CoreResult<Vec<ListedPage>> {
    let _ = pages_dir(core)?;
    let index = core.harness().page_index.clone();
    let words: Vec<String> = (params.words.split_whitespace())
        .take(8)
        .map(str::to_owned)
        .collect();
    let open_calls = core.harness().questions.open_ids();
    if let Some(agent) = params.agent.as_deref().filter(|a| !a.trim().is_empty()) {
        let team = session_agents(core, agent);
        let team_local = team.clone();
        let words_local = words.clone();
        let local = blocking(move || {
            index
                .list_for_agents(
                    &team_local,
                    &words_local,
                    &open_calls,
                    page_index::LIBRARY_HOLDS,
                )
                .map_err(CoreError::from)
        })
        .await?;
        let remote = match core.arc() {
            Some(arc) => {
                crate::server::hosts::pages::list_elsewhere_for_agents(
                    &arc,
                    agent,
                    &team,
                    &words,
                    page_index::LIBRARY_HOLDS,
                )
                .await
            }
            None => Vec::new(),
        };
        let merged = crate::server::hosts::pages::merge_listed(
            local,
            remote,
            page_index::LIBRARY_HOLDS as usize,
        );
        return Ok(enrich_listed_pages(core, merged).await);
    }
    let project = (!params.project.trim().is_empty())
        .then(|| core.workspaces().project_of(Path::new(&params.project)));
    let words_local = words.clone();
    let project_local = project.clone();
    let local = blocking(move || {
        index
            .list(
                &words_local,
                project_local.as_deref(),
                &open_calls,
                page_index::LIBRARY_HOLDS,
            )
            .map_err(CoreError::from)
    })
    .await?;
    let remote = match core.arc() {
        Some(arc) => {
            crate::server::hosts::pages::list_elsewhere(
                &arc,
                None,
                project.as_deref(),
                &words,
                project.is_none(),
                page_index::LIBRARY_HOLDS,
            )
            .await
        }
        None => Vec::new(),
    };
    let merged = crate::server::hosts::pages::merge_listed(
        local,
        remote,
        page_index::LIBRARY_HOLDS as usize,
    );
    Ok(enrich_listed_pages(core, merged).await)
}

async fn enrich_listed_pages(core: &Core, mut pages: Vec<ListedPage>) -> Vec<ListedPage> {
    if pages.is_empty() {
        return pages;
    }
    let index = core.harness().page_index.clone();
    let owner = core.arc();
    let ids: Vec<String> = pages.iter().map(|page| page.id.clone()).collect();
    let share_ids = collect_listed_share_ids(&pages);
    let (provenance_by_page, live_card_versions, share_servers) = blocking(move || {
        let prov_map = index.provenance_map(&ids).unwrap_or_default();
        let card_ids: Vec<String> = prov_map
            .values()
            .flat_map(|refs| refs.iter())
            .filter_map(|r| match r {
                ProvenanceRef::Card { card_id, .. } => Some(card_id.clone()),
                ProvenanceRef::Source { .. } => None,
            })
            .collect();
        let live = match owner {
            Some(ref owner) => lookup_topic_card_versions(owner, &card_ids),
            None => HashMap::new(),
        };
        let servers = index.share_servers_by_ids(&share_ids).unwrap_or_default();
        Ok((prov_map, live, servers))
    })
    .await
    .unwrap_or_else(|_| (HashMap::new(), HashMap::new(), HashMap::new()));

    let live_card_versions = if live_card_versions.is_empty()
        && core.arc().is_none()
        && !provenance_by_page.is_empty()
    {
        let card_ids: Vec<String> = provenance_by_page
            .values()
            .flat_map(|refs| refs.iter())
            .filter_map(|r| match r {
                ProvenanceRef::Card { card_id, .. } => Some(card_id.clone()),
                ProvenanceRef::Source { .. } => None,
            })
            .collect();
        lookup_topic_card_versions(core, &card_ids)
    } else {
        live_card_versions
    };

    for page in &mut pages {
        rebind_listed_page_share_url_with(core, page, &share_servers);
        if let Some(refs) = provenance_by_page.get(&page.id) {
            let staleness = compute_artifact_staleness_from_versions(refs, &live_card_versions);
            page.is_stale = staleness.is_stale;
            page.derived_from = refs.iter().map(ProvenanceRef::canonical_string).collect();
        }
    }
    pages
}

fn session_agents(core: &Core, lead: &str) -> Vec<String> {
    let mut team = core.names().session_team(lead);
    let mut seen: std::collections::HashSet<String> = team.iter().cloned().collect();
    let workspace_leads = core.workspaces().agent_leads_including_closed();
    let foreign_leads = core.hosts().team.lead_edges();
    let mut added = true;
    while added {
        added = false;
        for (worker, parent) in workspace_leads.iter().chain(
            foreign_leads
                .iter()
                .map(|(worker, parent)| (worker, parent)),
        ) {
            if seen.contains(parent) && seen.insert(worker.clone()) {
                team.push(worker.clone());
                added = true;
            }
        }
    }
    team
}

pub(crate) async fn pin_page(core: &Core, params: PinPageParams) -> CoreResult<()> {
    let _ = pages_dir(core)?;
    let index = core.harness().page_index.clone();
    if crate::pages::is_page_id(&params.id) && !index.has_page(&params.id) {
        if let Some(arc) = core.arc() {
            let _ = crate::server::hosts::pages::fetch_from_linked_hosts(&arc, &params.id).await;
        }
    }
    blocking(move || {
        index
            .pin(&params.id, params.pinned)
            .map_err(CoreError::from)
    })
    .await?;
    core.changed(What::Read(Topic::Pages));
    Ok(())
}

/// Resolves the connected server owning a page from its recorded `project` folder or `agent_id`,
/// falling back to the primary server when neither belongs to an organization boundary.
pub(crate) fn server_for_page_context(
    core: &Core,
    project: Option<&str>,
    agent_id: Option<&str>,
) -> CoreResult<Arc<crate::server::registry::ServerContext>> {
    server_for_page_context_for_peer(core, &crate::server::access::Peer::App, project, agent_id)
}

pub(crate) fn server_for_page_context_for_peer(
    core: &Core,
    peer: &crate::server::access::Peer,
    project: Option<&str>,
    agent_id: Option<&str>,
) -> CoreResult<Arc<crate::server::registry::ServerContext>> {
    if let Some(project) = project.map(str::trim).filter(|p| !p.is_empty()) {
        let path = Path::new(project);
        let resolved = core.workspaces().project_of(path);
        let candidate = if resolved.is_empty() {
            project
        } else {
            &resolved
        };
        if crate::server::shares::boundary_org_id(core, candidate).is_some()
            || crate::server::shares::boundary_org_id(core, project).is_some()
        {
            return crate::server::shares::server_for_project(core, Path::new(candidate));
        }
    }
    crate::server::shares::server_for_caller_and_peer(core, peer, agent_id, "")
}

fn format_page_url(app_origin: &str, id: &str, key: &str) -> Option<String> {
    let origin = page_index::validated_app_origin(Some(app_origin))?;
    Some(format!("{origin}/p/{id}#{key}"))
}

fn split_page_share_url(url: &str) -> Option<(&str, &str, &str)> {
    let (origin, rest) = url.rsplit_once("/p/")?;
    let (id, key) = rest.split_once('#')?;
    Some((origin, id, key))
}

fn collect_listed_share_ids(pages: &[ListedPage]) -> Vec<String> {
    pages
        .iter()
        .filter_map(|page| page.shared.as_ref())
        .filter_map(|shared| split_page_share_url(&shared.url))
        .map(|(_, id, _)| id.to_owned())
        .collect()
}

/// Formats a share URL strictly using the share's recorded server/origin or `fallback_server`,
/// returning `None` when the owning server is disconnected (never silently falling back to Cloud).
pub(crate) fn try_share_url_for_recorded_server(
    core: &Core,
    server_id: Option<&str>,
    app_origin: Option<&str>,
    id: &str,
    key: &str,
    fallback_server: impl FnOnce() -> CoreResult<Arc<crate::server::registry::ServerContext>>,
) -> Option<String> {
    if let Some(sid) = server_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(server) = core.servers().get_str(sid) {
            return Some(crate::server::share::page::url_on(&server, id, key));
        }
        if let Some(url) = app_origin.and_then(|origin| format_page_url(origin, id, key)) {
            return Some(url);
        }
        return None;
    }
    if let Some(url) = app_origin.and_then(|origin| format_page_url(origin, id, key)) {
        return Some(url);
    }
    let server = fallback_server().ok()?;
    Some(crate::server::share::page::url_on(&server, id, key))
}

/// Formats a share URL using the share's recorded server first (resolving `server_id` from the
/// registry to pick up any updated `app_origin`, else keeping the stored `app_origin`), and only
/// consulting `fallback_server` for legacy rows without recorded server metadata.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn share_url_for_recorded_server(
    core: &Core,
    server_id: Option<&str>,
    app_origin: Option<&str>,
    id: &str,
    key: &str,
    fallback_server: impl FnOnce() -> Arc<crate::server::registry::ServerContext>,
) -> String {
    if let Some(sid) = server_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(server) = core.servers().get_str(sid) {
            return crate::server::share::page::url_on(&server, id, key);
        }
    }
    if let Some(url) = app_origin.and_then(|origin| format_page_url(origin, id, key)) {
        return url;
    }
    let server = fallback_server();
    crate::server::share::page::url_on(&server, id, key)
}

/// Resolves the server that owns an already-uploaded share (for stop/delete operations).
/// When the share recorded its `server_id` or `app_origin`, routes strictly to that server rather
/// than deleting against the wrong server; falls back only for legacy rows without server metadata.
pub(crate) fn server_for_recorded_share(
    core: &Core,
    server_id: Option<&str>,
    app_origin: Option<&str>,
    fallback_server: impl FnOnce() -> CoreResult<Arc<crate::server::registry::ServerContext>>,
) -> CoreResult<Arc<crate::server::registry::ServerContext>> {
    let valid_origin = page_index::validated_app_origin(app_origin);
    if let Some(sid) = server_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(server) = core.servers().get_str(sid) {
            return Ok(server);
        }
        if let Some(origin) = valid_origin.as_deref() {
            if let Some(server) = core.servers().for_origin(origin) {
                return Ok(server);
            }
        }
        return Err(CoreError::from(
            "the server holding this shared link is not connected",
        ));
    }
    if let Some(origin) = valid_origin.as_deref() {
        return core.servers().for_origin(origin).ok_or_else(|| {
            CoreError::from("the server holding this shared link is not connected")
        });
    }
    fallback_server()
}

/// Chooses the upload server when updating an existing share: fails closed if an org boundary now
/// requires a different server (preventing cross-server leaks), while keeping personal/unlinked
/// shares pinned to the server that holds their live link.
pub(crate) fn resolve_server_for_existing_share(
    core: &Core,
    target: Arc<crate::server::registry::ServerContext>,
    has_boundary: bool,
    prev_server_id: Option<&str>,
    prev_app_origin: Option<&str>,
    share_id: &str,
) -> CoreResult<Arc<crate::server::registry::ServerContext>> {
    let prev_sid = prev_server_id.map(str::trim).filter(|s| !s.is_empty());
    let prev_origin = page_index::validated_app_origin(prev_app_origin);
    if prev_sid.is_none() && prev_origin.is_none() {
        return Ok(target);
    }
    let target_origin = page_index::validated_app_origin(Some(&target.app_origin()));
    let matches_target = prev_sid.is_some_and(|sid| sid == target.server_id.as_str())
        || (prev_sid.is_none()
            && prev_origin.as_deref().is_some_and(|origin| {
                target_origin
                    .as_deref()
                    .is_some_and(|target| origin.eq_ignore_ascii_case(target))
            }));
    if matches_target {
        return Ok(target);
    }
    if has_boundary {
        return Err(CoreError::from(format!(
            "share {share_id} belongs to another server; stop sharing it first before sharing on this server"
        )));
    }
    server_for_recorded_share(core, prev_sid, prev_origin.as_deref(), || Ok(target))
}

fn rebind_listed_page_share_url_with(
    core: &Core,
    page: &mut ListedPage,
    share_servers: &page_index::ShareServerMap,
) {
    let Some(shared) = page.shared.as_mut() else {
        return;
    };
    let Some((origin, id, key)) = split_page_share_url(&shared.url) else {
        return;
    };
    let fallback = || {
        server_for_page_context(
            core,
            (!page.project.is_empty()).then_some(page.project.as_str()),
            (!page.agent_id.is_empty()).then_some(page.agent_id.as_str()),
        )
    };
    if let Some((server_id, app_origin)) = share_servers.get(id) {
        if let Some(url) = try_share_url_for_recorded_server(
            core,
            server_id.as_deref(),
            app_origin.as_deref(),
            id,
            key,
            fallback,
        ) {
            shared.url = url;
        }
        return;
    }
    // Remote-only page from a linked host: preserve a validated non-default origin the remote host
    // already bound, rejecting malformed or untrusted schemes, credentials, paths, or queries.
    let default_origin = crate::accounts::app_base();
    if let Some(canonical) = page_index::validated_app_origin(Some(origin)) {
        if !canonical.eq_ignore_ascii_case(default_origin.trim_end_matches('/')) {
            shared.url = format!("{canonical}/p/{id}#{key}");
            return;
        }
    }
    if let Ok(server) = fallback() {
        shared.url = crate::server::share::page::url_on(&server, id, key);
    }
}

/// Rewrites a listed page's `shared.url` using its recorded server first, falling back to its
/// project/agent context only for legacy rows without stored server metadata.
pub(crate) fn rebind_listed_page_share_url(core: &Core, page: &mut ListedPage) {
    let share_ids = page
        .shared
        .as_ref()
        .and_then(|shared| split_page_share_url(&shared.url))
        .map(|(_, id, _)| vec![id.to_owned()])
        .unwrap_or_default();
    if share_ids.is_empty() {
        return;
    }
    let share_servers = core
        .harness()
        .page_index
        .share_servers_by_ids(&share_ids)
        .unwrap_or_default();
    rebind_listed_page_share_url_with(core, page, &share_servers);
}

/// Batch-rebinds `shared.url` on a slice of listed pages using one index query.
pub(crate) fn rebind_listed_pages_share_urls(core: &Core, pages: &mut [ListedPage]) {
    let share_ids = collect_listed_share_ids(pages);
    if share_ids.is_empty() {
        return;
    }
    let share_servers = core
        .harness()
        .page_index
        .share_servers_by_ids(&share_ids)
        .unwrap_or_default();
    for page in pages {
        rebind_listed_page_share_url_with(core, page, &share_servers);
    }
}

fn raw_org_id_for_server(
    server: &crate::server::registry::ServerContext,
    raw_or_canonical: &str,
) -> Option<String> {
    let trimmed = raw_or_canonical.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('/') {
        server.raw_org_id(trimmed)
    } else {
        Some(trimmed.to_owned())
    }
}

fn resolve_page_share_access(
    core: &Core,
    server: &crate::server::registry::ServerContext,
    page_project: &str,
    page_agent: Option<&str>,
    params: &SharePageParams,
    existing: Option<&page_index::Link>,
) -> CoreResult<PageShareAccess> {
    let explicit_level = match params
        .access_level
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(level @ ("public" | "org" | "project")) => Some(level.to_owned()),
        Some(other) => {
            return Err(format!(
                "invalid accessLevel '{other}': expected 'public', 'org', or 'project'"
            )
            .into());
        }
        None => None,
    };
    let explicit_org = params
        .org_id
        .as_deref()
        .and_then(|org| raw_org_id_for_server(server, org));
    let explicit_project = params
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    let boundary_org = crate::server::shares::caller_boundary_org(core, page_agent, page_project)
        .and_then(|org| raw_org_id_for_server(server, &org))
        .or_else(|| {
            if server.is_cloud() {
                return None;
            }
            let orgs = server.account.orgs()?;
            if let [only] = orgs.as_slice() {
                raw_org_id_for_server(server, &only.id)
            } else {
                None
            }
        });
    let default_project_id = (!page_project.is_empty())
        .then(|| crate::server::shares::project_org_link(core, page_project))
        .flatten()
        .map(|link| link.org_project_id);

    let access_level = if let Some(level) = explicit_level {
        level
    } else if let Some(prev) = existing
        .and_then(|link| link.access_level.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        prev.to_owned()
    } else if boundary_org.is_some() || !server.is_cloud() {
        "org".to_owned()
    } else {
        "public".to_owned()
    };

    let existing_org = existing
        .and_then(|link| link.org_id.as_deref())
        .and_then(|org| raw_org_id_for_server(server, org));
    let existing_project = existing
        .and_then(|link| link.project_id.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    let org_id = explicit_org.or(existing_org).or(boundary_org);
    let project_id = explicit_project.or(existing_project).or(default_project_id);

    Ok(PageShareAccess {
        access_level: Some(access_level),
        org_id,
        project_id,
    })
}

/// Shares a page through a sealed link, defaulting to org-only inside org projects and
/// self-hosted servers unless explicitly overridden.
pub(crate) async fn share_page(core: &Core, params: SharePageParams) -> CoreResult<PageShare> {
    share_page_for_peer(core, &crate::server::access::Peer::App, params).await
}

pub(crate) async fn share_page_for_peer(
    core: &Core,
    peer: &crate::server::access::Peer,
    params: SharePageParams,
) -> CoreResult<PageShare> {
    let (_, dir) = pages_dir(core)?;
    if crate::pages::is_page_id(&params.id) && crate::pages::page_file(&dir, &params.id).is_none() {
        if let Some(arc) = core.arc() {
            let _ = crate::server::hosts::pages::fetch_from_linked_hosts(&arc, &params.id).await;
        }
    }
    let index = core.harness().page_index.clone();
    let requested_share_id = params
        .share_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let initial = read_shared(
        index.clone(),
        dir.clone(),
        params.id.clone(),
        requested_share_id.clone(),
    )
    .await?;
    let page_project = initial
        .shown_by
        .as_ref()
        .map(|(_, project)| project.as_str())
        .unwrap_or("");
    let page_agent = initial
        .shown_by
        .as_ref()
        .map(|(agent, _)| agent.as_str())
        .filter(|agent| !agent.is_empty())
        .or_else(|| {
            initial
                .group
                .as_ref()
                .map(|(agent, _)| agent.as_str())
                .filter(|agent| !agent.is_empty())
        });
    let target_server = server_for_page_context_for_peer(
        core,
        peer,
        (!page_project.is_empty()).then_some(page_project),
        page_agent,
    )?;
    let has_boundary =
        crate::server::shares::caller_boundary_org(core, page_agent, page_project).is_some();
    let (mut link, existing) = match (requested_share_id, initial.link) {
        (Some(_), Some(link)) => (
            page_index::Link {
                theme: String::new(),
                told: link.told || params.told,
                ..link
            },
            true,
        ),
        (Some(req_id), None) => {
            let remote_link = if let Some(arc) = core.arc() {
                crate::server::hosts::pages::find_share_elsewhere(
                    &arc,
                    crate::server::hosts::pages::FindPageShareParams {
                        share_id: Some(req_id.clone()),
                        ..Default::default()
                    },
                )
                .await
            } else {
                None
            };
            let Some(link) = remote_link else {
                return Err(format!(
                    "share {req_id} was not found on this host or linked hosts; its encryption key is required to update it in place"
                )
                .into());
            };
            (
                page_index::Link {
                    theme: String::new(),
                    told: link.told || params.told,
                    ..link
                },
                true,
            )
        }
        (None, Some(link)) => (
            page_index::Link {
                theme: String::new(),
                told: link.told || params.told,
                ..link
            },
            true,
        ),
        (None, None) => {
            let remote_link = if let Some(arc) = core.arc() {
                let (agent, title) = initial
                    .group
                    .clone()
                    .map(|(a, t)| (Some(a), Some(t)))
                    .unwrap_or((None, None));
                crate::server::hosts::pages::find_share_elsewhere(
                    &arc,
                    crate::server::hosts::pages::FindPageShareParams {
                        page_id: Some(params.id.clone()),
                        agent,
                        title,
                        share_id: None,
                    },
                )
                .await
            } else {
                None
            };
            match remote_link {
                Some(link) => (
                    page_index::Link {
                        theme: String::new(),
                        told: link.told || params.told,
                        ..link
                    },
                    true,
                ),
                None => {
                    let (id, key) = crate::server::share::page::new_link()?;
                    (
                        page_index::Link {
                            id,
                            key,
                            theme: String::new(),
                            told: params.told,
                            access_level: None,
                            org_id: None,
                            project_id: None,
                            server_id: None,
                            app_origin: None,
                        },
                        false,
                    )
                }
            }
        }
    };
    let server = if existing {
        resolve_server_for_existing_share(
            core,
            target_server,
            has_boundary,
            link.server_id.as_deref(),
            link.app_origin.as_deref(),
            &link.id,
        )?
    } else {
        target_server
    };
    let resolved_access = resolve_page_share_access(
        core,
        &server,
        page_project,
        page_agent,
        &params,
        existing.then_some(&link),
    )?;
    link.access_level = resolved_access.access_level.clone();
    link.org_id = resolved_access.org_id.clone();
    link.project_id = resolved_access.project_id.clone();
    link.server_id = Some(server.server_id.as_str().to_owned());
    link.app_origin = Some(server.app_origin());
    if !resolved_access.is_public() {
        link.told = false;
    }
    let gate = core.harness().page_shares.cancel_and_gate(&link.id);
    let _busy = gate.busy.lock().await;
    let (latest_id, title, prepared, seen_behind) =
        prepare_latest(index.clone(), dir.clone(), params.id.clone()).await?;
    if let Err(error) = upload_prepared(&server, &dir, &latest_id, &link, &title, &prepared).await {
        if let PutError::Transient {
            ref message,
            unreachable: true,
            ..
        } = error
        {
            eprintln!("sikemux core: could not share page {}: {message}", link.id);
        }
        if matches!(error, PutError::Ended) && existing {
            let (index, link_id) = (index.clone(), link.id.clone());
            let _ = blocking(move || {
                let _ = index.drop_share(&link_id);
                let _ = index.delete_deliverable_share_by_id(&link_id);
                Ok(())
            })
            .await;
            core.harness().page_shares.forget_gate(&link.id);
            core.changed(What::Read(Topic::Pages));
        }
        return Err(error.into());
    }
    let (id, stored) = (params.id, link.clone());
    let index_save = index.clone();
    let still_behind = blocking(move || {
        index_save
            .shared(&id, &stored, seen_behind)
            .map_err(CoreError::from)
    })
    .await?;
    drop(_busy);
    if still_behind {
        core.harness().page_shares.wake_now(false);
    }
    if let Some(arc) = core.arc() {
        let (agent, group_title) = initial.group.unwrap_or_else(|| (String::new(), title));
        crate::server::hosts::pages::sync_share_to_linked_hosts(
            &arc,
            &latest_id,
            &agent,
            &group_title,
            Some(link.clone()),
        )
        .await;
    }
    core.changed(What::Read(Topic::Pages));
    Ok(PageShare {
        url: crate::server::share::page::url_on(&server, &link.id, &link.key),
        expires_at: 0,
        anyone: resolved_access.is_public(),
        problem: None,
        access_level: link.access_level,
        org_id: link.org_id,
        project_id: link.project_id,
    })
}

/// Ends a page's link. The page stays kept.
pub(crate) async fn stop_page_share(core: &Core, params: PageParams) -> CoreResult<()> {
    let _ = pages_dir(core)?;
    let index = core.harness().page_index.clone();
    let (from, id) = (index.clone(), params.id.clone());
    let (link, group, shown_by) = blocking(move || {
        let link = from.share_of(&id).map_err(CoreError::from)?;
        let group = from.group_of(&id);
        let shown_by = from.shown_by(&id);
        Ok((link, group, shown_by))
    })
    .await?;
    if let Some(link) = link {
        let gate = core.harness().page_shares.cancel_and_gate(&link.id);
        let _busy = gate.busy.lock().await;
        let page_project = shown_by
            .as_ref()
            .map(|(_, project)| project.as_str())
            .filter(|p| !p.is_empty());
        let page_agent = shown_by
            .as_ref()
            .map(|(agent, _)| agent.as_str())
            .filter(|a| !a.is_empty())
            .or_else(|| group.as_ref().map(|(agent, _)| agent.as_str()));
        let server = server_for_recorded_share(
            core,
            link.server_id.as_deref(),
            link.app_origin.as_deref(),
            || server_for_page_context(core, page_project, page_agent),
        )?;
        crate::server::share::page::delete_on(&server, &link.id).await?;
        let id = params.id.clone();
        blocking(move || index.unshared(&id).map(drop).map_err(CoreError::from)).await?;
        core.harness().page_shares.forget_gate(&link.id);
    } else {
        let id = params.id.clone();
        blocking(move || index.unshared(&id).map(drop).map_err(CoreError::from)).await?;
    }
    if let Some(arc) = core.arc() {
        let (agent, title) = group.unwrap_or_default();
        crate::server::hosts::pages::sync_share_to_linked_hosts(
            &arc, &params.id, &agent, &title, None,
        )
        .await;
    }
    core.changed(What::Read(Topic::Pages));
    Ok(())
}

/// Ends a `page_shares` entry identified directly by its `share_id`.
pub(crate) async fn stop_page_share_by_id(core: &Core, share_id: &str) -> CoreResult<bool> {
    let _ = pages_dir(core)?;
    let index = core.harness().page_index.clone();
    let sid = share_id.to_owned();
    let (found, group, shown_by) = blocking(move || {
        let link = index.share_by_id(&sid).map_err(CoreError::from)?;
        let group = index.group_of_share(&sid);
        let shown_by = index.shown_by_share(&sid);
        Ok((link, group, shown_by))
    })
    .await?;
    let Some(link) = found else {
        return Ok(false);
    };
    let gate = core.harness().page_shares.cancel_and_gate(&link.id);
    let _busy = gate.busy.lock().await;
    let page_project = shown_by
        .as_ref()
        .map(|(_, project)| project.as_str())
        .filter(|p| !p.is_empty());
    let page_agent = shown_by
        .as_ref()
        .map(|(agent, _)| agent.as_str())
        .filter(|a| !a.is_empty())
        .or_else(|| group.as_ref().map(|(agent, _)| agent.as_str()));
    let server = server_for_recorded_share(
        core,
        link.server_id.as_deref(),
        link.app_origin.as_deref(),
        || server_for_page_context(core, page_project, page_agent),
    )?;
    crate::server::share::page::delete_on(&server, &link.id).await?;
    let index_drop = core.harness().page_index.clone();
    let link_id = link.id.clone();
    blocking(move || {
        index_drop
            .drop_share(&link_id)
            .map(drop)
            .map_err(CoreError::from)
    })
    .await?;
    core.harness().page_shares.forget_gate(&link.id);
    if let Some(arc) = core.arc() {
        if let Some((agent, title)) = group {
            crate::server::hosts::pages::sync_share_to_linked_hosts(&arc, "", &agent, &title, None)
                .await;
        }
    }
    core.changed(What::Read(Topic::Pages));
    Ok(true)
}

fn find_deliverable_share_for_page(
    index: &page_index::PageIndex,
    dir: &Path,
    page_id: &str,
) -> Option<page_index::Link> {
    let page_key = format!("page:{page_id}");
    if let Ok(Some(stored)) = index.deliverable_share_by_key(&page_key) {
        return Some(page_index::Link {
            id: stored.share_id,
            key: stored.key,
            theme: String::new(),
            told: stored.told,
            access_level: stored.access_level,
            org_id: stored.org_id,
            project_id: stored.project_id,
            server_id: stored.server_id,
            app_origin: stored.app_origin,
        });
    }
    let source = std::fs::read_to_string(crate::pages::source_file(dir, page_id))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())?;
    let canonical = sikemux_process::files::real_path(Path::new(&source))
        .unwrap_or_else(|_| PathBuf::from(&source));
    let file_key = format!("file:{}", canonical.to_string_lossy());
    index
        .deliverable_share_by_key(&file_key)
        .ok()
        .flatten()
        .map(|stored| page_index::Link {
            id: stored.share_id,
            key: stored.key,
            theme: String::new(),
            told: stored.told,
            access_level: stored.access_level,
            org_id: stored.org_id,
            project_id: stored.project_id,
            server_id: stored.server_id,
            app_origin: stored.app_origin,
        })
}

fn adopt_deliverable_share_for_page(
    index: &page_index::PageIndex,
    dir: &Path,
    page_id: &str,
    behind: i64,
) {
    if index.share_of(page_id).ok().flatten().is_some() {
        return;
    }
    if let Some(link) = find_deliverable_share_for_page(index, dir, page_id) {
        let _ = index.adopt_deliverable_share(page_id, &link, behind);
    }
}

struct ToShare {
    link: Option<page_index::Link>,
    group: Option<(String, String)>,
    shown_by: Option<(String, String)>,
}

async fn read_shared(
    index: Arc<page_index::PageIndex>,
    dir: PathBuf,
    id: String,
    requested_share_id: Option<String>,
) -> CoreResult<ToShare> {
    if !crate::pages::is_page_id(&id) {
        return Err("invalid artifact id".into());
    }
    blocking(move || {
        if crate::pages::page_file(&dir, &id).is_none() {
            return Err("that artifact could not be found".into());
        }
        let group = index.group_of(&id);
        let shown_by = index.shown_by(&id);
        let link = if let Some(req_id) = requested_share_id.as_deref() {
            match index.share_by_id(req_id)? {
                Some(link) => Some(link),
                None => index
                    .deliverable_share_by_id(req_id)?
                    .map(|stored| page_index::Link {
                        id: stored.share_id,
                        key: stored.key,
                        theme: String::new(),
                        told: stored.told,
                        access_level: stored.access_level,
                        org_id: stored.org_id,
                        project_id: stored.project_id,
                        server_id: stored.server_id,
                        app_origin: stored.app_origin,
                    }),
            }
        } else {
            match index.share_of(&id)? {
                Some(link) => Some(link),
                None => find_deliverable_share_for_page(&index, &dir, &id),
            }
        };
        Ok(ToShare {
            link,
            group,
            shown_by,
        })
    })
    .await
}

async fn prepare_latest(
    index: Arc<page_index::PageIndex>,
    dir: PathBuf,
    id: String,
) -> CoreResult<(String, String, crate::pages::PreparedShare, Option<i64>)> {
    blocking(move || {
        let (latest_id, title, behind) = match index.latest_for_page(&id)? {
            Some((latest_id, title, behind)) => (latest_id, title, behind),
            None => {
                let title = index
                    .title_of(&id)
                    .or_else(|| crate::pages::title(&dir, &id))
                    .unwrap_or_else(|| "Page".to_owned());
                (id, title, None)
            }
        };
        let prepared =
            crate::pages::prepare_for_share(&dir, &latest_id, crate::pages::MAX_SHARED_HTML_BYTES)
                .map_err(CoreError::from)?;
        Ok((latest_id, title, prepared, behind))
    })
    .await
}

/// Puts a page's latest version behind its link, streaming chunked-AEAD assets directly to R2 when
/// present and falling back to single-blob upload when the server has no direct R2 uploads.
async fn upload_prepared(
    server: &crate::server::registry::ServerContext,
    dir: &Path,
    page_id: &str,
    link: &page_index::Link,
    title: &str,
    prepared: &crate::pages::PreparedShare,
) -> Result<(), PutError> {
    let html = crate::pages::network_closed(&crate::pages::prepare(&prepared.html), &[]);
    let at = (link.id.as_str(), link.key.as_str());
    let access = PageShareAccess {
        access_level: link.access_level.clone(),
        org_id: link.org_id.clone(),
        project_id: link.project_id.clone(),
    };
    let sharing = Sharing {
        told: link.told && access.is_public(),
        kind: None,
    };
    if prepared.assets.is_empty() {
        return crate::server::share::page::put_on_with_access(
            server, at, title, &html, sharing, &access,
        )
        .await;
    }
    match crate::server::share::page::put_chunked_on_with_access(
        server,
        at,
        title,
        &html,
        &prepared.assets,
        Sharing {
            told: sharing.told,
            kind: None,
        },
        &access,
    )
    .await
    {
        Err(PutError::DirectUnavailable) => {
            let dir = dir.to_path_buf();
            let page_id = page_id.to_owned();
            let inlined = blocking(move || {
                let raw = crate::pages::read_html(&dir, &page_id)
                    .map_err(|_| CoreError::from("that artifact could not be found"))?;
                crate::pages::for_share(&dir, &page_id, &raw, crate::pages::MAX_SHARED_HTML_BYTES)
                    .map_err(CoreError::from)
            })
            .await
            .map_err(|error| PutError::Refused(error.message))?;
            let inlined = crate::pages::network_closed(&crate::pages::prepare(&inlined), &[]);
            crate::server::share::page::put_on_with_access(
                server, at, title, &inlined, sharing, &access,
            )
            .await
        }
        other => other,
    }
}

enum SyncOutcome {
    Idle,
    More,
    Retry(Option<Duration>),
}

/// Keeps shared pages' stored copies up to date with their latest versions, waking only when a
/// page changes, the network or account comes back, or backoff elapses.
pub(crate) async fn serve_uploads(core: Arc<Core>, data_dir: PathBuf) {
    serve_uploads_with(core, data_dir, UPLOAD_BACKOFF).await;
}

async fn serve_uploads_with(core: Arc<Core>, data_dir: PathBuf, backoff: Backoff) {
    let wake = core.harness().page_shares.wake.clone();
    if core
        .servers()
        .list()
        .into_iter()
        .any(|server| server.remote.signed_in_api().is_some())
    {
        core.harness()
            .page_shares
            .signed_in_again
            .store(true, Ordering::Release);
    }
    let mut failures: u32 = 0;
    loop {
        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        if core
            .harness()
            .page_shares
            .reset_backoff
            .swap(false, Ordering::AcqRel)
        {
            failures = 0;
        }
        if core
            .harness()
            .page_shares
            .signed_in_again
            .swap(false, Ordering::AcqRel)
        {
            let index = core.harness().page_index.clone();
            let cleared = blocking(move || {
                index
                    .clear_problem(SIGNED_OUT_PROBLEM)
                    .map_err(CoreError::from)
            })
            .await;
            if matches!(cleared, Ok(n) if n > 0) {
                core.changed(What::Read(Topic::Pages));
            }
        }

        match sync_pending(&core, &data_dir, failures).await {
            SyncOutcome::Idle => {
                failures = 0;
                notified.await;
            }
            SyncOutcome::More => {
                failures = 0;
            }
            SyncOutcome::Retry(hint) => {
                failures = failures.saturating_add(1);
                let wait = hint.unwrap_or_else(|| backoff.after(failures));
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = &mut notified => {}
                }
            }
        }
    }
}

async fn sync_pending(core: &Arc<Core>, data_dir: &Path, failures: u32) -> SyncOutcome {
    let index = core.harness().page_index.clone();
    let pending = match blocking({
        let index = index.clone();
        move || index.pending_shares().map_err(CoreError::from)
    })
    .await
    {
        Ok(pending) => pending,
        Err(error) => {
            eprintln!("sikemux core: shared pages index could not be read: {error}");
            return SyncOutcome::Retry(None);
        }
    };
    if pending.is_empty() {
        return SyncOutcome::Idle;
    }

    let pages_folder = data_dir.join(crate::pages::FOLDER);
    let mut more = false;
    for link_id in pending {
        let gate = core.harness().page_shares.gate(&link_id);
        let mut cancelled = gate.cancel.subscribe();
        cancelled.borrow_and_update();
        let _busy = gate.busy.lock().await;
        if cancelled.has_changed().unwrap_or(false) {
            more = true;
            continue;
        }
        let (index_read, id) = (index.clone(), link_id.clone());
        let Ok(Some(share)) =
            blocking(move || index_read.pending_for(&id).map_err(CoreError::from)).await
        else {
            continue;
        };
        let prepared = match share.page_id.clone() {
            Some(page_id) => {
                let dir = pages_folder.clone();
                let page_id_clone = page_id.clone();
                blocking(move || {
                    if crate::pages::page_file(&dir, &page_id_clone).is_none() {
                        return Ok(None);
                    }
                    Ok(Some((
                        page_id_clone.clone(),
                        crate::pages::prepare_for_share(
                            &dir,
                            &page_id_clone,
                            crate::pages::MAX_SHARED_HTML_BYTES,
                        ),
                    )))
                })
                .await
                .ok()
                .flatten()
            }
            None => None,
        };
        let Some((page_id, prepared)) = prepared else {
            let (index_drop, id) = (index.clone(), link_id.clone());
            if matches!(
                blocking(move || index_drop.drop_share(&id).map_err(CoreError::from)).await,
                Ok(true)
            ) {
                core.harness().page_shares.forget_gate(&link_id);
                core.changed(What::Read(Topic::Pages));
            }
            continue;
        };
        let mut uploaded_server: Option<(String, String)> = None;
        let outcome = match prepared {
            Ok(prepared) => {
                let group_index = index.clone();
                let pid = page_id.clone();
                let (group, page_meta) = blocking(move || {
                    Ok((
                        group_index.group_of(&pid),
                        group_index.project_and_agent_of(&pid),
                    ))
                })
                .await
                .ok()
                .unwrap_or((None, None));
                let page_project = page_meta
                    .as_ref()
                    .map(|(p, _)| p.as_str())
                    .unwrap_or_default();
                let page_agent = page_meta
                    .as_ref()
                    .map(|(_, a)| a.as_str())
                    .filter(|a| !a.is_empty())
                    .or_else(|| {
                        group
                            .as_ref()
                            .map(|(a, _)| a.as_str())
                            .filter(|a| !a.is_empty())
                    });
                // P0-2: Re-verify SummaryOnlyEgressGate right before every background share upload
                // so post-share mutations (or newly enabled policies) fail closed and pause sync.
                if let Err(reason) = enforce_page_share_summary_egress_for_caller(
                    core,
                    page_agent,
                    page_project,
                    &page_id,
                )
                .await
                {
                    Err(PutError::Refused(reason))
                } else {
                    let project_opt = (!page_project.is_empty()).then_some(page_project);
                    let has_boundary =
                        crate::server::shares::caller_boundary_org(core, page_agent, page_project)
                            .is_some();
                    match server_for_page_context(core, project_opt, page_agent).and_then(
                        |target| {
                            resolve_server_for_existing_share(
                                core,
                                target,
                                has_boundary,
                                share.link.server_id.as_deref(),
                                share.link.app_origin.as_deref(),
                                &share.link.id,
                            )
                        },
                    ) {
                        Ok(server) => {
                            uploaded_server =
                                Some((server.server_id.as_str().to_owned(), server.app_origin()));
                            tokio::select! {
                                biased;
                                _ = cancelled.changed() => {
                                    more = true;
                                    continue;
                                }
                                outcome = upload_prepared(
                                    &server,
                                    &pages_folder,
                                    &page_id,
                                    &share.link,
                                    &share.title,
                                    &prepared,
                                ) => outcome,
                            }
                        }
                        Err(error) => Err(PutError::Refused(error.message)),
                    }
                }
            }
            Err(message) => Err(PutError::Refused(message)),
        };
        match outcome {
            Ok(()) => {
                let (index_sync, id, behind) = (index.clone(), link_id.clone(), share.behind);
                let (sid, origin) = uploaded_server.unzip();
                if matches!(
                    blocking(move || {
                        index_sync
                            .mark_synced(&id, behind, sid.as_deref(), origin.as_deref())
                            .map_err(CoreError::from)
                    })
                    .await,
                    Ok(true)
                ) {
                    more = true;
                }
            }
            Err(PutError::Ended) => {
                let (index_drop, id) = (index.clone(), link_id.clone());
                if matches!(
                    blocking(move || index_drop.drop_share(&id).map_err(CoreError::from)).await,
                    Ok(true)
                ) {
                    core.harness().page_shares.forget_gate(&link_id);
                    core.changed(What::Read(Topic::Pages));
                }
            }
            Err(PutError::SignedOut) => {
                let (index_prob, id, behind) = (index.clone(), link_id.clone(), share.behind);
                if matches!(
                    blocking(move || {
                        index_prob
                            .set_problem(&id, behind, SIGNED_OUT_PROBLEM)
                            .map_err(CoreError::from)
                    })
                    .await,
                    Ok(true)
                ) {
                    core.changed(What::Read(Topic::Pages));
                }
            }
            Err(error @ (PutError::Refused(_) | PutError::DirectUnavailable)) => {
                let message = error.to_string();
                eprintln!("sikemux core: shared page {link_id} was refused: {message}");
                let (index_prob, id, behind) = (index.clone(), link_id.clone(), share.behind);
                if matches!(
                    blocking(move || {
                        index_prob
                            .set_problem(&id, behind, &message)
                            .map_err(CoreError::from)
                    })
                    .await,
                    Ok(true)
                ) {
                    core.changed(What::Read(Topic::Pages));
                }
            }
            Err(PutError::Transient {
                message,
                retry_after,
                unreachable,
            }) => {
                if failures == 0 || !unreachable {
                    eprintln!("sikemux core: shared page {link_id} was not updated: {message}");
                }
                return SyncOutcome::Retry(retry_after);
            }
        }
    }
    if more {
        SyncOutcome::More
    } else {
        SyncOutcome::Idle
    }
}

/// Records the latest page `agent_id` showed so an ask about its work or a lead report can link it.
fn shown_by(core: &Core, agent_id: &str, page: &crate::pages::PageRef) {
    record_turn_artifact(agent_id, page);
    let name = (core.names().get(agent_id)).map_or_else(|| agent_id.to_owned(), |named| named.name);
    let shown = crate::server::chief::LastPage {
        id: page.id.clone(),
        title: page.title.clone(),
        agent_id: agent_id.to_owned(),
        name,
    };
    crate::server::chief::page_shown(core, shown);
}

fn picture_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.jpg"))
}

async fn keep_picture(dir: &Path, id: &str, picture: &str) -> bool {
    use base64::Engine as _;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(picture) else {
        return false;
    };
    let path = picture_path(dir, id);
    matches!(
        blocking(move || Ok(std::fs::write(path, bytes))).await,
        Ok(Ok(()))
    )
}

/// A page an agent showed with `page_show`, with the picture its card in the reply shows.
pub(crate) async fn read_page(core: &Core, params: PageParams) -> CoreResult<PageHtml> {
    if !crate::pages::is_page_id(&params.id) {
        return Err("invalid artifact id".into());
    }
    let data_dir = (core.config().data_dir.clone()).ok_or("this core keeps no pages")?;
    let dir = data_dir.join(crate::pages::FOLDER);
    if crate::pages::page_file(&dir, &params.id).is_none() {
        if let Some(arc) = core.arc() {
            let _ = crate::server::hosts::pages::fetch_from_linked_hosts(&arc, &params.id).await;
        }
    }
    let index = core.harness().page_index.clone();
    let open_calls = core.harness().questions.open_ids();
    // An ask's card reads only the picture, which leaves the page unread.
    let opened = !params.skip_html || params.skip_picture;
    let id = params.id.clone();
    let (shown, mut page, marked_read, share_servers) = blocking(move || {
        let shown = index.shown_by(&id);
        let marked_read = opened && index.mark_received_read(&id).unwrap_or(false);
        let page = index.get(&id, &open_calls).ok().flatten();
        let share_ids = page
            .as_ref()
            .and_then(|p| p.shared.as_ref())
            .and_then(|shared| split_page_share_url(&shared.url))
            .map(|(_, sid, _)| vec![sid.to_owned()])
            .unwrap_or_default();
        let share_servers = index.share_servers_by_ids(&share_ids).unwrap_or_default();
        Ok((shown, page, marked_read, share_servers))
    })
    .await?;
    if let Some(page) = page.as_mut() {
        rebind_listed_page_share_url_with(core, page, &share_servers);
    }
    if marked_read {
        core.changed(What::Read(Topic::Pages));
    }
    if opened {
        crate::server::person_calls::settle_teammate_share(
            core,
            &params.id,
            sikemux_view::calls::CallResult::Heard,
        );
    }
    let desk = desk_for(core, params.agent, shown);
    let has_offline_host = core
        .servers()
        .all_links()
        .iter()
        .any(|link| !core.hosts().reachable(&link.id));
    blocking(move || {
        use base64::Engine as _;
        let path = crate::pages::page_file(&dir, &params.id).ok_or_else(|| {
            if has_offline_host {
                CoreError::from("that artifact is not cached here and a linked host is offline")
            } else {
                CoreError::from("that artifact could not be found")
            }
        })?;
        let (html, lazy_assets) = if params.skip_html {
            (String::new(), false)
        } else if params.lazy_assets {
            let lazy = crate::pages::read_lazy_html(&dir, &params.id).map_err(CoreError::from)?;
            (lazy, true)
        } else {
            let raw = crate::pages::read_file_html(&path)
                .map_err(|_| CoreError::from("that artifact could not be found"))?;
            if params.standalone {
                let inlined = crate::pages::for_standalone(
                    &dir,
                    &params.id,
                    &raw,
                    crate::pages::MAX_STANDALONE_HTML_BYTES,
                )
                .map_err(CoreError::from)?;
                (
                    crate::pages::network_closed(&crate::pages::prepare(&inlined), &[]),
                    false,
                )
            } else {
                (raw, false)
            }
        };
        let picture = if params.skip_picture {
            None
        } else {
            std::fs::read(picture_path(&dir, &params.id))
                .ok()
                .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes))
        };
        let media =
            Some(crate::pages::media_folder(&dir, &params.id)).filter(|media| media.is_dir());
        Ok(PageHtml {
            html,
            path: Some(path),
            picture,
            media,
            written_in: crate::pages::written_in(&dir, &params.id),
            desk,
            page,
            lazy_assets,
        })
    })
    .await
}

/// Streams a bounded byte range of an asset inside a kept page's folder or its referenced blobs.
pub(crate) async fn read_page_asset(core: &Core, params: PageAssetParams) -> CoreResult<PageAsset> {
    if !crate::pages::is_page_id(&params.id) {
        return Err("invalid artifact id".into());
    }
    let data_dir = (core.config().data_dir.clone()).ok_or("this core keeps no pages")?;
    let dir = data_dir.join(crate::pages::FOLDER);
    if crate::pages::page_file(&dir, &params.id).is_none() {
        if let Some(arc) = core.arc() {
            let _ = crate::server::hosts::pages::fetch_from_linked_hosts(&arc, &params.id).await;
        }
    }
    blocking(move || {
        use base64::Engine as _;
        let chunk = crate::pages::read_page_asset(
            &dir,
            &params.id,
            &params.asset,
            params.offset,
            params.length,
        )
        .map_err(CoreError::from)?;
        Ok(PageAsset {
            bytes_b64: base64::engine::general_purpose::STANDARD.encode(&chunk.bytes),
            content_type: chunk.content_type,
            offset: chunk.offset,
            total_size: chunk.total_size,
            etag: chunk.etag,
        })
    })
    .await
}

/// The open agent whose desk a page opens on: `wanted`, or the one that showed it, else the
/// nearest lead above them still open, else its project's chief.
fn desk_for(
    core: &Core,
    wanted: Option<String>,
    shown: Option<(String, String)>,
) -> Option<String> {
    let open = |agent: &String| core.workspaces().agent(agent).is_some();
    let (agent, project) = shown.unzip();
    let wanted = wanted.or(agent)?;
    let chief = || crate::server::chief::chief_at(core, project.as_deref()?);
    std::iter::once(wanted.clone())
        .chain(core.names().leads_of(&wanted))
        .find(open)
        .or_else(|| chief().filter(open))
}

#[cfg(test)]
#[path = "pages_tests.rs"]
mod tests;
