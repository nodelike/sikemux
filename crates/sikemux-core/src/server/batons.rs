//! Resumable Baton Handoffs (Decision #392): captures an agent's git worktree state into a
//! non-destructive shadow ref (`refs/sikemux/handoff/<id>`) paired with a compact, secret-scrubbed
//! structured packet so another account, model, linked host, or trusted teammate can pick up
//! mid-task in one tap.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_accounts::peer::{SharedBaton, SharedBatonVerification};
use sikemux_board::server::board::verifier;
use sikemux_calls::baton::{
    BatonGitRef, BatonPacket, BatonReason, BatonResumed, BatonVerification, CreateBatonParams,
    DeleteBatonParams, ListBatonsParams, ResumeBatonParams,
};
use sikemux_calls::chat::PromptChatParams;
use sikemux_chat::server::chat::handoff;
use sikemux_git::baton as git_baton;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_repo::server::worktree::{self, AgentWorktree};
use sikemux_view::changed::Topic;
use sikemux_view::chat::{Handoff, HandoffSide};
use sikemux_view::layout::{At, OpenTab, PaneKind};
use sikemux_view::workspace::{ProjectInfo, WorkspaceAgent};
use sikemux_wire::protocol::PermissionMode;

use crate::server::agent_accounts::Placing;
use crate::server::changed::{ChangedCore, What};
use crate::server::chat_state::ChatParts;
use crate::server::connection::blocking;
use crate::server::hosts;
use crate::server::hosts::open;
use crate::server::kept::Kept as KeptFile;
use crate::server::launching;
use crate::server::layout;
use crate::server::parts::Parts;
use crate::server::peer;
use crate::server::project_move::{Items, ProjectMove};
use crate::server::remote_state::RemoteParts;
use crate::server::workspace::{self, ChatChoice};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, CoreError, CoreResult};
use crate::sessions::asked::may_hold_secret;

const FILE: &str = "batons.json";
const MAX_BATONS: usize = 200;
const MAX_TITLE_CHARS: usize = 120;
const MAX_GOAL_CHARS: usize = 500;
const MAX_SUMMARY_CHARS: usize = 1_200;
const MAX_TAIL_CHARS: usize = 4_000;
const MAX_TOUCHED_FILES: usize = 40;
const MAX_NEXT_STEPS: usize = 16;
const MAX_DECISIONS: usize = 12;
const MAX_VERIFICATIONS: usize = 8;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredBatons {
    #[serde(default)]
    batons: Vec<BatonPacket>,
}

pub(crate) struct Batons {
    file: KeptFile,
    kept: Mutex<StoredBatons>,
}

impl Batons {
    pub(crate) fn new(folder: Option<&Path>) -> Self {
        let file = KeptFile::new(folder, FILE);
        Self {
            kept: Mutex::new(file.load()),
            file,
        }
    }

    fn insert(&self, baton: BatonPacket) {
        let save = {
            let mut kept = self.kept.locked();
            kept.batons.retain(|existing| existing.id != baton.id);
            kept.batons.insert(0, baton);
            if kept.batons.len() > MAX_BATONS {
                kept.batons.truncate(MAX_BATONS);
            }
            self.file.prepare(&*kept)
        };
        if let Some(save) = save {
            save.write_blocking();
        }
    }

    /// Moves a merging project's handoffs; the folder each picks up from stays.
    pub(crate) fn move_project(
        &self,
        moving: &ProjectMove,
        items: &mut Items,
        identity: Option<&str>,
    ) {
        let save = {
            let mut kept = self.kept.locked();
            let mut changed = false;
            for baton in &mut kept.batons {
                if moving.takes(items, &baton.project, &baton.id) {
                    baton.project.clone_from(&moving.into.folder);
                    baton.project_name.clone_from(&moving.into.name);
                    baton.workspace_identity = identity.map(str::to_owned);
                    changed = true;
                }
            }
            changed.then(|| self.file.prepare(&*kept)).flatten()
        };
        if let Some(save) = save {
            save.write_blocking();
        }
    }

    fn get(&self, id: &str) -> Option<BatonPacket> {
        self.kept
            .locked()
            .batons
            .iter()
            .find(|baton| baton.id == id)
            .cloned()
    }

    fn all(&self) -> Vec<BatonPacket> {
        self.kept.locked().batons.clone()
    }

    pub(crate) fn for_project(&self, folder: &str) -> Vec<BatonPacket> {
        self.kept
            .locked()
            .batons
            .iter()
            .filter(|baton| baton.project == folder)
            .cloned()
            .collect()
    }

    pub(crate) fn rename_project(
        &self,
        old_root: &Path,
        new_root: &Path,
        old_worktrees: &Path,
        new_worktrees: &Path,
    ) {
        let rebase = |text: &str| {
            sikemux_process::files::rebase_project_path(
                Path::new(text),
                old_root,
                new_root,
                old_worktrees,
                new_worktrees,
            )
            .map(|rebased| rebased.to_string_lossy().into_owned())
        };
        let old_name = old_root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let new_name = new_root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let save = {
            let mut kept = self.kept.locked();
            let mut changed = false;
            for baton in &mut kept.batons {
                if let Some(next) = rebase(&baton.project) {
                    baton.project = next;
                    if let (Some(old_n), Some(new_n)) = (old_name.as_deref(), new_name.as_deref()) {
                        if baton.project_name == old_n {
                            baton.project_name = new_n.to_owned();
                        }
                    }
                    changed = true;
                }
                if let Some(git) = baton.git.as_mut() {
                    if let Some(root) = git.repo_root.as_mut() {
                        if let Some(next) = rebase(root) {
                            *root = next;
                            changed = true;
                        }
                    }
                }
            }
            changed.then(|| self.file.prepare(&*kept)).flatten()
        };
        if let Some(save) = save {
            save.write_blocking();
        }
    }

    fn mark_resumed(&self, id: &str, agent_id: &str, at: u64) {
        let save = {
            let mut kept = self.kept.locked();
            if let Some(baton) = kept.batons.iter_mut().find(|baton| baton.id == id) {
                baton.resumed_agent_id = Some(agent_id.to_owned());
                baton.resumed_at = Some(at);
                self.file.prepare(&*kept)
            } else {
                None
            }
        };
        if let Some(save) = save {
            save.write_blocking();
        }
    }

    fn remove(&self, id: &str) -> Option<BatonPacket> {
        let (removed, save) = {
            let mut kept = self.kept.locked();
            let pos = kept.batons.iter().position(|baton| baton.id == id)?;
            let removed = kept.batons.remove(pos);
            (removed, self.file.prepare(&*kept))
        };
        if let Some(save) = save {
            save.write_blocking();
        }
        Some(removed)
    }
}

impl super::part::Part for Batons {
    fn flush(&self) {
        let kept = self.kept.locked();
        if let Some(save) = self.file.prepare(&*kept) {
            save.write_blocking();
        }
    }
}

fn looks_like_email(token: &str) -> bool {
    let trimmed = token.trim_matches(|ch: char| {
        !ch.is_ascii_alphanumeric() && !matches!(ch, '@' | '.' | '_' | '-' | '+')
    });
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !local.contains('@')
        && !domain.contains('@')
}

fn scrub_text(input: &str, max_chars: usize) -> Option<String> {
    let mut cleaned_lines = Vec::new();
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if may_hold_secret(trimmed) {
            continue;
        }
        let redacted_words: Vec<&str> = trimmed
            .split_whitespace()
            .map(|word| {
                if looks_like_email(word) {
                    "[redacted]"
                } else {
                    word
                }
            })
            .collect();
        let rebuilt = redacted_words.join(" ");
        if !rebuilt.is_empty() && !may_hold_secret(&rebuilt) {
            cleaned_lines.push(rebuilt);
        }
    }
    if cleaned_lines.is_empty() {
        return None;
    }
    let joined = cleaned_lines.join("\n");
    let clipped: String = joined.chars().take(max_chars).collect();
    if clipped.len() < joined.len() {
        Some(format!("{}...", clipped.trim_end()))
    } else {
        Some(clipped)
    }
}

fn scrub_one_line(input: &str, max_chars: usize) -> Option<String> {
    let single = input.split_whitespace().collect::<Vec<_>>().join(" ");
    scrub_text(&single, max_chars)
}

fn scrub_list(
    items: impl IntoIterator<Item = String>,
    limit: usize,
    max_chars: usize,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if out.len() >= limit {
            break;
        }
        if let Some(clean) = scrub_one_line(&item, max_chars) {
            if seen.insert(clean.clone()) {
                out.push(clean);
            }
        }
    }
    out
}

fn project_for_agent(core: &Core, agent: &WorkspaceAgent) -> Option<ProjectInfo> {
    core.workspaces().project_info(&agent.project).or_else(|| {
        core.workspaces()
            .projects()
            .into_iter()
            .find(|project| project.path == agent.cwd || agent.cwd.starts_with(&project.path))
    })
}

fn resolve_project(core: &Core, query: &str) -> Option<ProjectInfo> {
    let projects = core.workspaces().projects();
    projects
        .iter()
        .find(|project| project.id == query)
        .or_else(|| {
            projects
                .iter()
                .find(|project| project.path.to_string_lossy() == query)
        })
        .or_else(|| {
            projects
                .iter()
                .find(|project| project.identity.as_deref() == Some(query))
        })
        .cloned()
}

fn build_transcript_tail(exchanges: &[handoff::Exchange]) -> Option<String> {
    if exchanges.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    let mut used = 0usize;
    for exchange in exchanges.iter().rev().take(4) {
        let asked = scrub_text(&exchange.asked, 400).unwrap_or_default();
        let answered = scrub_text(&exchange.answered, 700).unwrap_or_default();
        if asked.is_empty() && answered.is_empty() {
            continue;
        }
        let speaker = if exchange.person { "User" } else { "Prompt" };
        let block = if answered.is_empty() {
            format!("{speaker}: {asked}")
        } else if asked.is_empty() {
            format!("Agent: {answered}")
        } else {
            format!("{speaker}: {asked}\nAgent: {answered}")
        };
        let len = block.chars().count();
        if used + len > MAX_TAIL_CHARS && !parts.is_empty() {
            break;
        }
        used += len;
        parts.push(block);
    }
    if parts.is_empty() {
        return None;
    }
    parts.reverse();
    Some(parts.join("\n\n"))
}

fn auto_summary(
    agent: &WorkspaceAgent,
    extracted: &handoff::BatonSourceData,
    touched_files: &[String],
    git_ref: Option<&BatonGitRef>,
) -> String {
    if let Some(note) = extracted
        .handoff_note
        .as_deref()
        .and_then(|note| scrub_text(note, MAX_SUMMARY_CHARS))
    {
        return note;
    }
    if let Some(last) = extracted.exchanges.last() {
        if let Some(clean) = scrub_text(&last.answered, 600) {
            return clean;
        }
    }
    if let Some(first) = extracted.exchanges.first() {
        if let Some(clean) = scrub_text(&first.asked, 400) {
            return format!("In progress: {clean}");
        }
    }
    let branch_note = git_ref
        .and_then(|g| g.branch.as_deref())
        .map(|branch| format!(" on branch {branch}"))
        .unwrap_or_default();
    if !touched_files.is_empty() {
        return format!(
            "Captured {} changed file(s){branch_note} from {}.",
            touched_files.len(),
            agent.title
        );
    }
    format!("Captured session state{branch_note} from {}.", agent.title)
}

fn collect_verifications(
    core: &Core,
    project_folder: &str,
    agent_id: &str,
) -> Vec<BatonVerification> {
    let mut receipts = verifier::by_agent(core, project_folder, agent_id);
    if receipts.is_empty() {
        receipts = verifier::recent(core, project_folder, MAX_VERIFICATIONS);
    }
    receipts
        .into_iter()
        .take(MAX_VERIFICATIONS)
        .filter_map(|receipt| {
            let subject = scrub_one_line(receipt.display_subject(), 140)?;
            let status = if receipt.passed { "passed" } else { "failed" };
            Some(BatonVerification {
                kind: receipt.kind.as_str().to_owned(),
                summary: format!("{subject} ({status})"),
                passed: receipt.passed,
                commit: receipt.commit,
                at: receipt.ran_at,
            })
        })
        .collect()
}

pub(crate) async fn create_baton(
    core: &Arc<Core>,
    params: CreateBatonParams,
) -> CoreResult<BatonPacket> {
    let agent = core.workspaces().agent_or_gone(&params.agent_id)?;
    let project = project_for_agent(core, &agent);
    let project_folder = project
        .as_ref()
        .map(|p| p.path.to_string_lossy().into_owned())
        .unwrap_or_else(|| agent.cwd.to_string_lossy().into_owned());
    let project_name = project
        .as_ref()
        .map(|p| p.name.clone())
        .or_else(|| {
            agent
                .cwd
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "Workspace".to_owned());
    let workspace_identity = project.as_ref().and_then(|p| p.identity.clone());

    let raw_uuid = uuid::Uuid::new_v4().simple().to_string();
    let short_id = raw_uuid.get(..12).unwrap_or(&raw_uuid);
    let baton_id = format!("baton-{short_id}");
    let created_at = epoch_ms();

    let extracted = handoff::extract_for_baton(core, &agent);
    let raw_title = params
        .title
        .as_deref()
        .and_then(|t| scrub_one_line(t, MAX_TITLE_CHARS))
        .or_else(|| {
            extracted
                .exchanges
                .first()
                .and_then(|exchange| scrub_one_line(&exchange.asked, MAX_TITLE_CHARS))
        })
        .or_else(|| scrub_one_line(&agent.title, MAX_TITLE_CHARS))
        .unwrap_or_else(|| "Task baton".to_owned());

    let snapshot_cwd = agent.cwd.clone();
    let snapshot_id = baton_id.clone();
    let snapshot_msg = format!("Sikemux baton: {raw_title}");
    let git_snapshot = blocking(move || {
        git_baton::create_shadow_snapshot(&snapshot_cwd, &snapshot_id, &snapshot_msg)
            .map_err(CoreError::from)
    })
    .await?;

    let mut raw_files = Vec::new();
    if let Some(snap) = &git_snapshot {
        raw_files.extend(snap.touched_files.iter().cloned());
    }
    raw_files.extend(extracted.modified_files.iter().cloned());
    let touched_files = scrub_list(raw_files, MAX_TOUCHED_FILES, 220);

    let git_ref = git_snapshot.map(|snap| BatonGitRef {
        ref_name: snap.ref_name,
        commit: snap.commit,
        base_commit: snap.base_commit,
        branch: snap.branch,
        dirty: snap.dirty,
        inside: snap.inside,
        repo_root: Some(snap.repo_root),
    });

    let goal = extracted
        .exchanges
        .first()
        .and_then(|exchange| scrub_text(&exchange.asked, MAX_GOAL_CHARS));

    let summary = params
        .summary
        .as_deref()
        .and_then(|s| scrub_text(s, MAX_SUMMARY_CHARS))
        .unwrap_or_else(|| auto_summary(&agent, &extracted, &touched_files, git_ref.as_ref()));

    let mut next_steps_raw = params.next_steps;
    next_steps_raw.extend(extracted.open_work.iter().cloned());
    let next_steps = scrub_list(next_steps_raw, MAX_NEXT_STEPS, 260);

    let decisions = scrub_list(extracted.decisions, MAX_DECISIONS, 260);
    let verifications = collect_verifications(core, &project_folder, &agent.id);
    let transcript_tail = if params.include_transcript {
        build_transcript_tail(&extracted.exchanges)
    } else {
        None
    };

    let source_agent_name = agent.name.clone().or_else(|| core.names().name(&agent.id));
    let live_chat = core.chats().get(&agent.id).map(|chat| chat.current_now());
    let source_effort = live_chat
        .as_ref()
        .and_then(|current| current.effort.clone())
        .or_else(|| agent.effort.clone());
    let source_permission_mode = live_chat
        .as_ref()
        .map(|current| current.permission_mode)
        .or(Some(agent.permission_mode));
    let source_read_only = super::swarm_safety::is_read_only(core, &agent.id);
    let source_host = own_host_id(core);
    let reason = params.reason.unwrap_or(BatonReason::Manual);

    let baton = BatonPacket {
        id: baton_id,
        title: raw_title,
        project: project_folder.clone(),
        project_name,
        workspace_identity,
        created_at,
        source_agent_id: Some(agent.id.clone()),
        source_agent_name,
        source_provider: agent.provider.clone(),
        source_model: extracted.model_label.or(agent.model.clone()),
        source_effort,
        source_permission_mode,
        source_read_only,
        source_host,
        reason,
        git: git_ref,
        goal,
        summary,
        touched_files,
        next_steps,
        decisions,
        verifications,
        transcript_tail,
        shared: params.share_with_team,
        from_teammate: None,
        resumed_agent_id: None,
        resumed_at: None,
    };

    core.batons().insert(baton.clone());
    core.changed(What::ReadIn(Topic::Batons, Some(&project_folder), None));
    if baton.shared {
        peer::changed(core);
    }

    Ok(baton)
}

pub(crate) struct ChatSnapshotBundle {
    pub project_folder: String,
    pub project_name: String,
    pub title: String,
    pub agent_name: String,
    pub model: Option<String>,
    pub exchanges: Vec<(String, String)>,
    pub baton: SharedBaton,
    pub transcript_tail: Option<String>,
}

/// Builds a secret-scrubbed chat snapshot and baton packet (without mutating git refs)
/// for direct E2EE delivery to a teammate.
pub(crate) fn snapshot_chat_for_teammate(
    core: &Core,
    agent_id: &str,
) -> CoreResult<ChatSnapshotBundle> {
    let agent = core.workspaces().agent_or_gone(agent_id)?;
    let project = project_for_agent(core, &agent);
    let project_folder = project
        .as_ref()
        .map(|p| p.path.to_string_lossy().into_owned())
        .unwrap_or_else(|| agent.cwd.to_string_lossy().into_owned());
    let project_name = project
        .as_ref()
        .map(|p| p.name.clone())
        .or_else(|| {
            agent
                .cwd
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "Workspace".to_owned());
    let extracted = handoff::extract_for_baton(core, &agent);
    let title = scrub_one_line(&agent.title, MAX_TITLE_CHARS)
        .or_else(|| {
            extracted
                .exchanges
                .first()
                .and_then(|exchange| scrub_one_line(&exchange.asked, MAX_TITLE_CHARS))
        })
        .unwrap_or_else(|| "Shared chat".to_owned());
    let touched_files = scrub_list(extracted.modified_files.clone(), MAX_TOUCHED_FILES, 220);
    let goal = extracted
        .exchanges
        .first()
        .and_then(|exchange| scrub_text(&exchange.asked, MAX_GOAL_CHARS));
    let summary = auto_summary(&agent, &extracted, &touched_files, None);
    let next_steps = scrub_list(extracted.open_work.clone(), MAX_NEXT_STEPS, 260);
    let decisions = scrub_list(extracted.decisions.clone(), MAX_DECISIONS, 260);
    let verifications: Vec<SharedBatonVerification> =
        collect_verifications(core, &project_folder, &agent.id)
            .into_iter()
            .map(|v| SharedBatonVerification {
                kind: v.kind,
                summary: v.summary,
                passed: v.passed,
                commit: v.commit,
                at: v.at,
            })
            .collect();
    let transcript_tail = build_transcript_tail(&extracted.exchanges);
    let scrubbed_exchanges: Vec<(String, String)> = extracted
        .exchanges
        .iter()
        .filter_map(|exchange| {
            let asked = scrub_text(&exchange.asked, 2_400).unwrap_or_default();
            let answered = scrub_text(&exchange.answered, 4_800).unwrap_or_default();
            if asked.is_empty() && answered.is_empty() {
                None
            } else {
                Some((asked, answered))
            }
        })
        .collect();
    let source_agent_name = agent.name.clone().or_else(|| core.names().name(&agent.id));
    let agent_name = source_agent_name
        .clone()
        .unwrap_or_else(|| agent.provider.clone());
    let model = extracted.model_label.or(agent.model.clone());
    let raw_uuid = uuid::Uuid::new_v4().simple().to_string();
    let short_id = raw_uuid.get(..12).unwrap_or(&raw_uuid);
    let baton = SharedBaton {
        id: format!("chat-{short_id}"),
        title: title.clone(),
        created_at: epoch_ms(),
        source_agent_name,
        source_provider: agent.provider.clone(),
        source_model: model.clone(),
        branch: None,
        base_commit: None,
        dirty: false,
        goal,
        summary,
        touched_files,
        next_steps,
        decisions,
        verifications,
    };
    Ok(ChatSnapshotBundle {
        project_folder,
        project_name,
        title,
        agent_name,
        model,
        exchanges: scrubbed_exchanges,
        baton,
        transcript_tail,
    })
}

/// Persists a received teammate chat snapshot as a local BatonPacket so 1-click "Continue here"
/// forks a fresh local chat pre-loaded with the snapshot context.
pub(crate) fn store_received_chat_baton(
    core: &Core,
    shared: SharedBaton,
    transcript_tail: Option<String>,
    from: sikemux_view::teammates::Teammate,
    project_folder: &str,
    project_name: &str,
) -> String {
    let id = shared.id.clone();
    let packet = BatonPacket {
        id: id.clone(),
        title: shared.title,
        project: project_folder.to_owned(),
        project_name: project_name.to_owned(),
        workspace_identity: None,
        created_at: shared.created_at,
        source_agent_id: None,
        source_agent_name: shared.source_agent_name,
        source_provider: shared.source_provider,
        source_model: shared.source_model,
        source_effort: None,
        source_permission_mode: None,
        source_read_only: false,
        source_host: None,
        reason: BatonReason::Handoff,
        git: None,
        goal: shared.goal,
        summary: shared.summary,
        touched_files: shared.touched_files,
        next_steps: shared.next_steps,
        decisions: shared.decisions,
        verifications: shared
            .verifications
            .into_iter()
            .map(|v| BatonVerification {
                kind: v.kind,
                summary: v.summary,
                passed: v.passed,
                commit: v.commit,
                at: v.at,
            })
            .collect(),
        transcript_tail,
        shared: false,
        from_teammate: Some(from),
        resumed_agent_id: None,
        resumed_at: None,
    };
    core.batons().insert(packet);
    core.changed(What::ReadIn(Topic::Batons, Some(project_folder), None));
    id
}

fn matches_project(baton: &BatonPacket, query: &str, resolved: Option<&ProjectInfo>) -> bool {
    if baton.project == query {
        return true;
    }
    if let Some(project) = resolved {
        if baton.project == project.id || baton.project == project.path.to_string_lossy() {
            return true;
        }
        if let (Some(a), Some(b)) = (&baton.workspace_identity, &project.identity) {
            if a == b {
                return true;
            }
        }
    }
    false
}

pub(crate) fn list_batons(core: &Core, params: ListBatonsParams) -> CoreResult<Vec<BatonPacket>> {
    let mut out = core.batons().all();
    if let Some(query) = params.project.as_deref().filter(|q| !q.trim().is_empty()) {
        let resolved = resolve_project(core, query);
        out.retain(|baton| matches_project(baton, query, resolved.as_ref()));
        let folder = resolved
            .as_ref()
            .map(|project| project.path.to_string_lossy().into_owned())
            .unwrap_or_else(|| query.to_owned());
        let project_name = resolved
            .as_ref()
            .map(|project| project.name.clone())
            .unwrap_or_default();
        let identity = resolved
            .as_ref()
            .and_then(|project| project.identity.clone());
        let mut seen: HashSet<String> = out.iter().map(|b| b.id.clone()).collect();
        for (teammate, shared) in peer::batons(core, &folder) {
            if !seen.insert(shared.id.clone()) {
                continue;
            }
            out.push(from_shared_baton(
                shared,
                teammate,
                &folder,
                &project_name,
                identity.clone(),
            ));
        }
    }
    sikemux_base::sort::by_key(&mut out, |baton| std::cmp::Reverse(baton.created_at));
    Ok(out)
}

fn from_shared_baton(
    shared: SharedBaton,
    teammate: sikemux_view::teammates::Teammate,
    folder: &str,
    project_name: &str,
    workspace_identity: Option<String>,
) -> BatonPacket {
    let git = shared.base_commit.clone().map(|base_commit| BatonGitRef {
        ref_name: format!("{}{}", git_baton::HANDOFF_REF_PREFIX, shared.id),
        commit: base_commit.clone(),
        base_commit,
        branch: shared.branch.clone(),
        dirty: shared.dirty,
        inside: String::new(),
        repo_root: None,
    });
    BatonPacket {
        id: shared.id,
        title: shared.title,
        project: folder.to_owned(),
        project_name: project_name.to_owned(),
        workspace_identity,
        created_at: shared.created_at,
        source_agent_id: None,
        source_agent_name: shared.source_agent_name,
        source_provider: shared.source_provider,
        source_model: shared.source_model,
        source_effort: None,
        source_permission_mode: None,
        source_read_only: false,
        source_host: None,
        reason: BatonReason::Handoff,
        git,
        goal: shared.goal,
        summary: shared.summary,
        touched_files: shared.touched_files,
        next_steps: shared.next_steps,
        decisions: shared.decisions,
        verifications: shared
            .verifications
            .into_iter()
            .map(|v| BatonVerification {
                kind: v.kind,
                summary: v.summary,
                passed: v.passed,
                commit: v.commit,
                at: v.at,
            })
            .collect(),
        transcript_tail: None,
        shared: true,
        from_teammate: Some(teammate),
        resumed_agent_id: None,
        resumed_at: None,
    }
}

pub(crate) fn shared_batons_for(core: &Core, folder: &str) -> Vec<SharedBaton> {
    let resolved = resolve_project(core, folder);
    core.batons()
        .all()
        .into_iter()
        .filter(|baton| baton.shared && matches_project(baton, folder, resolved.as_ref()))
        .take(12)
        .filter_map(|baton| {
            let title = scrub_one_line(&baton.title, MAX_TITLE_CHARS)?;
            let summary = scrub_text(&baton.summary, MAX_SUMMARY_CHARS)?;
            Some(SharedBaton {
                id: baton.id,
                title,
                created_at: baton.created_at,
                source_agent_name: baton
                    .source_agent_name
                    .and_then(|name| scrub_one_line(&name, 64)),
                source_provider: baton.source_provider,
                source_model: baton.source_model,
                branch: baton.git.as_ref().and_then(|g| g.branch.clone()),
                base_commit: baton.git.as_ref().map(|g| g.base_commit.clone()),
                dirty: baton.git.as_ref().is_some_and(|g| g.dirty),
                goal: baton.goal.and_then(|g| scrub_text(&g, MAX_GOAL_CHARS)),
                summary,
                touched_files: scrub_list(baton.touched_files, MAX_TOUCHED_FILES, 220),
                next_steps: scrub_list(baton.next_steps, MAX_NEXT_STEPS, 260),
                decisions: scrub_list(baton.decisions, MAX_DECISIONS, 260),
                verifications: baton
                    .verifications
                    .into_iter()
                    .take(MAX_VERIFICATIONS)
                    .filter_map(|v| {
                        let summary = scrub_one_line(&v.summary, 180)?;
                        Some(SharedBatonVerification {
                            kind: v.kind,
                            summary,
                            passed: v.passed,
                            commit: v.commit,
                            at: v.at,
                        })
                    })
                    .collect(),
            })
        })
        .collect()
}

pub(crate) fn delete_baton(core: &Core, params: DeleteBatonParams) -> CoreResult<()> {
    let Some(removed) = core.batons().remove(&params.baton_id) else {
        return Ok(());
    };
    if let Some(git) = &removed.git {
        if let Some(repo_root) = &git.repo_root {
            let _ = git_baton::delete_shadow_ref(Path::new(repo_root), &git.ref_name);
        }
    }
    core.changed(What::ReadIn(Topic::Batons, Some(&removed.project), None));
    if removed.shared {
        peer::changed(core);
    }
    Ok(())
}

fn find_baton(core: &Core, baton_id: &str, project_hint: Option<&str>) -> Option<BatonPacket> {
    if let Some(local) = core.batons().get(baton_id) {
        return Some(local);
    }
    let candidates: Vec<ProjectInfo> = match project_hint.and_then(|q| resolve_project(core, q)) {
        Some(project) => vec![project],
        None => core.workspaces().projects(),
    };
    for project in candidates {
        let folder = project.path.to_string_lossy().into_owned();
        for (teammate, shared) in peer::batons(core, &folder) {
            if shared.id == baton_id {
                return Some(from_shared_baton(
                    shared,
                    teammate,
                    &folder,
                    &project.name,
                    project.identity,
                ));
            }
        }
    }
    None
}

fn format_baton_markdown(baton: &BatonPacket, worktree_note: Option<&str>) -> String {
    let mut sections = Vec::new();
    let origin = match (&baton.from_teammate, &baton.source_agent_name) {
        (Some(teammate), Some(agent)) => format!(
            "Picked up from teammate {} (@{}, {}).",
            teammate.name, agent, baton.source_provider
        ),
        (Some(teammate), None) => {
            format!(
                "Picked up from teammate {} ({}).",
                teammate.name, baton.source_provider
            )
        }
        (None, Some(agent)) => format!(
            "Picked up from @{} ({}{}).",
            agent,
            baton.source_provider,
            baton
                .source_model
                .as_deref()
                .map(|m| format!(", {m}"))
                .unwrap_or_default()
        ),
        (None, None) => format!("Picked up from {}.", baton.source_provider),
    };
    sections.push(format!("# Baton Handoff: {}\n\n{origin}", baton.title));
    if let Some(note) = worktree_note {
        sections.push(format!("## Checkout\n\n{note}"));
    } else if let Some(git) = &baton.git {
        let branch = git.branch.as_deref().unwrap_or("detached HEAD");
        let state = if git.dirty {
            "included uncommitted changes"
        } else {
            "clean commit"
        };
        sections.push(format!(
            "## Source Git State\n\n- Branch: `{branch}`\n- Base commit: `{}`\n- Snapshot: `{}` ({state})",
            sikemux_git::short(&git.base_commit),
            git.ref_name
        ));
    }
    if let Some(goal) = &baton.goal {
        sections.push(format!("## Goal\n\n{goal}"));
    }
    sections.push(format!("## Summary of Work Done\n\n{}", baton.summary));
    if !baton.touched_files.is_empty() {
        let lines: Vec<String> = baton
            .touched_files
            .iter()
            .map(|path| format!("- `{path}`"))
            .collect();
        sections.push(format!("## Touched Files\n\n{}", lines.join("\n")));
    }
    if !baton.next_steps.is_empty() {
        let lines: Vec<String> = baton
            .next_steps
            .iter()
            .map(|step| format!("- {step}"))
            .collect();
        sections.push(format!("## Open Next Steps\n\n{}", lines.join("\n")));
    }
    if !baton.decisions.is_empty() {
        let lines: Vec<String> = baton
            .decisions
            .iter()
            .map(|dec| {
                if dec.starts_with("- ") {
                    dec.clone()
                } else {
                    format!("- {dec}")
                }
            })
            .collect();
        sections.push(format!("## Decisions & Provenance\n\n{}", lines.join("\n")));
    }
    if !baton.verifications.is_empty() {
        let lines: Vec<String> = baton
            .verifications
            .iter()
            .map(|v| {
                let sha = v
                    .commit
                    .as_deref()
                    .map(|c| format!(" @ {}", sikemux_git::short(c)))
                    .unwrap_or_default();
                format!("- [{}] {}{sha}", v.kind, v.summary)
            })
            .collect();
        sections.push(format!("## Verification Receipts\n\n{}", lines.join("\n")));
    }
    if let Some(tail) = &baton.transcript_tail {
        sections.push(format!("## Recent Exchanges\n\n{tail}"));
    }
    sections.join("\n\n")
}

fn pick_launcher(
    core: &Core,
    baton: &BatonPacket,
    project_cwd: &Path,
    provider: Option<&str>,
    profile_id: Option<&str>,
    model: Option<&str>,
) -> CoreResult<String> {
    let launchers = core.workspaces().view().launchers;
    let book = core.workspaces().accounts().unwrap_or_default();

    if let (Some(provider), Some(profile)) = (provider, profile_id) {
        let candidate = format!("{provider}:{profile}");
        if launchers.iter().any(|l| l.id == candidate) {
            return Ok(candidate);
        }
    }

    let wanted_provider = if let Some(provider) = provider {
        provider.to_owned()
    } else if baton.reason == BatonReason::QuotaLimit {
        let placing = Placing {
            cwd: Some(project_cwd.to_path_buf()),
            model: model.map(str::to_owned),
            person: true,
        };
        if super::agent_accounts::with_quota(&book, &baton.source_provider, &placing).is_some() {
            baton.source_provider.clone()
        } else if let Some(other) =
            super::agent_accounts::other_agent_with_room(&book, &baton.source_provider, project_cwd)
        {
            other.to_owned()
        } else {
            baton.source_provider.clone()
        }
    } else {
        baton.source_provider.clone()
    };

    if profile_id.is_none() {
        let placing = Placing {
            cwd: Some(project_cwd.to_path_buf()),
            model: model.map(str::to_owned),
            person: true,
        };
        if let Some(placement) =
            super::agent_accounts::with_quota(&book, &wanted_provider, &placing)
        {
            let candidate = format!("{wanted_provider}:{}", placement.id);
            if launchers.iter().any(|l| l.id == candidate) {
                return Ok(candidate);
            }
        }
    }

    let ids = launchers
        .iter()
        .map(|launcher| (launcher.id.as_str(), launcher.provider.as_str()));
    let accounts = core.workspaces().accounts();
    workspace::launcher_for(ids, accounts.as_ref(), &wanted_provider)
        .or_else(|| launchers.first().map(|l| l.id.clone()))
        .ok_or_else(|| CoreError::from(format!("{wanted_provider} is not set up on this host")))
}

fn prepare_local_worktree(
    baton: &BatonPacket,
    project: &ProjectInfo,
    fresh_worktree: bool,
) -> Result<Option<(AgentWorktree, PathBuf, String)>, String> {
    if !fresh_worktree {
        return Ok(None);
    }
    let Some(git) = &baton.git else {
        return Ok(None);
    };
    let repo_root = git
        .repo_root
        .as_deref()
        .map(PathBuf::from)
        .filter(|path| path.exists())
        .unwrap_or_else(|| project.path.clone());
    let start_ref = if git_baton::has_commit_or_ref(&repo_root, &git.ref_name) {
        git.ref_name.clone()
    } else if git_baton::has_commit_or_ref(&repo_root, &git.commit) {
        git.commit.clone()
    } else if git_baton::has_commit_or_ref(&repo_root, &git.base_commit) {
        git.base_commit.clone()
    } else {
        return Ok(None);
    };
    let branch_hint = worktree::branch_for(&baton.title);
    let (branch, path) = worktree::cut(&repo_root, &branch_hint, &start_ref)?;
    worktree::copy_included(&repo_root, &path);
    if git.dirty && start_ref != git.base_commit {
        git_baton::reset_worktree_to_base(&path, &git.base_commit)?;
    }
    let cwd = if git.inside.is_empty() {
        path.clone()
    } else {
        path.join(&git.inside)
    };
    let checkout_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let aw = AgentWorktree {
        repo: repo_root,
        path: path.clone(),
        branch: branch.clone(),
        base: git.branch.clone(),
        start_sha: git.base_commit.clone(),
        name: checkout_name,
        first_port: None,
    };
    let note = if git.dirty {
        format!(
            "Restored baton snapshot `{}` into fresh worktree `{}` on branch `{branch}` (uncommitted edits restored onto base `{}`).",
            git.ref_name,
            path.display(),
            sikemux_git::short(&git.base_commit)
        )
    } else {
        format!(
            "Restored baton snapshot `{}` into fresh worktree `{}` on branch `{branch}` at commit `{}`.",
            git.ref_name,
            path.display(),
            sikemux_git::short(&git.base_commit)
        )
    };
    Ok(Some((aw, cwd, note)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BatonLaunchOptions {
    model: Option<String>,
    effort: Option<String>,
    permission_mode: PermissionMode,
    read_only: bool,
}

fn resolve_baton_launch_options(
    baton: &BatonPacket,
    params: &ResumeBatonParams,
    chosen_provider: &str,
) -> BatonLaunchOptions {
    let same_provider = chosen_provider.eq_ignore_ascii_case(&baton.source_provider);
    let model = params
        .model
        .clone()
        .or_else(|| same_provider.then(|| baton.source_model.clone()).flatten());
    let effort = params
        .effort
        .as_deref()
        .or_else(|| {
            same_provider
                .then_some(baton.source_effort.as_deref())
                .flatten()
        })
        .and_then(|effort| crate::agent_accounts::defaults::clean_effort(chosen_provider, effort));
    let permission_mode = params
        .permission_mode
        .or(baton.source_permission_mode)
        .unwrap_or(PermissionMode::Auto);
    let read_only = params.read_only.unwrap_or(baton.source_read_only);
    BatonLaunchOptions {
        model,
        effort,
        permission_mode,
        read_only,
    }
}

async fn start_local_baton(
    core: &Arc<Core>,
    baton: &BatonPacket,
    project: ProjectInfo,
    work_override: Option<PathBuf>,
    params: &ResumeBatonParams,
) -> CoreResult<BatonResumed> {
    let (agent_worktree, cwd, worktree_note) = if let Some(work_dir) = work_override {
        let note = format!(
            "Restored baton worktree at `{}` on this host.",
            work_dir.display()
        );
        (None, work_dir, Some(note))
    } else {
        let baton_clone = baton.clone();
        let project_clone = project.clone();
        let fresh = params.fresh_worktree;
        let prepared = blocking(move || {
            prepare_local_worktree(&baton_clone, &project_clone, fresh).map_err(CoreError::from)
        })
        .await?;
        match prepared {
            Some((aw, cwd, note)) => (Some(aw), cwd, Some(note)),
            None => (None, project.path.clone(), None),
        }
    };

    let launcher = pick_launcher(
        core,
        baton,
        &cwd,
        params.provider.as_deref(),
        params.profile_id.as_deref(),
        params.model.as_deref(),
    )?;
    let chosen_provider = crate::server::workspace::LauncherId::parse(&launcher).kind;
    let options = resolve_baton_launch_options(baton, params, chosen_provider);

    let choice = ChatChoice {
        launcher,
        project: project.id.clone(),
        permission_mode: Some(options.permission_mode),
        model: options.model,
        effort: options.effort,
        resume_id: None,
        cwd: Some(cwd.clone()),
        title: Some(baton.title.clone()),
        terminal: false,
    };

    let (agent_id, _) = launching::start_new(core, None, choice).await?;
    if options.read_only {
        super::swarm_safety::mark_read_only(core, &agent_id);
    }

    let (worktree_path, branch) = if let Some(aw) = agent_worktree {
        let wt_path = aw.path.to_string_lossy().into_owned();
        let wt_branch = aw.branch.clone();
        let _ = core.workspaces().edit_agent(&agent_id, |agent| {
            agent.worktree = Some(aw);
        });
        (Some(wt_path), Some(wt_branch))
    } else {
        (None, None)
    };

    let body = format_baton_markdown(baton, worktree_note.as_deref());
    let context_title = format!("Baton handoff: {}", baton.title);
    let context = crate::sessions::for_agent::sikemux_context("baton", &context_title, &body);
    let from = Some(HandoffSide {
        agent: baton.source_provider.clone(),
        model: baton.source_model.clone(),
        maker: crate::agent_catalog::agent(&baton.source_provider)
            .and_then(|entry| entry.maker)
            .map(str::to_owned),
    });
    let shown = Some(Handoff {
        from: baton.source_provider.clone(),
        forked_from: baton.source_agent_id.clone(),
        tokens: body.chars().count().div_ceil(4) as u64,
        request: baton.goal.is_some(),
        exchanges: 1,
        left_out: 0,
        commands: baton.verifications.len() as u32,
    });
    core.chats()
        .handoffs
        .stage_baton(&agent_id, context, from, shown);
    handoff::tell(core, &agent_id);

    let _ = layout::open_tab(
        core,
        OpenTab::new(At::project(&project.id), PaneKind::Agent, &agent_id),
    );

    if params.auto_start {
        let kickoff = params
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                "Pick up this task from the attached Baton Handoff packet. Review the current workspace state and continue seamlessly from the open next steps.".to_owned()
            });
        let core_clone = core.clone();
        let agent_clone = agent_id.clone();
        sikemux_base::runtime::spawn_task(async move {
            if let Err(error) = super::chat::calls::prompt_chat(
                &core_clone,
                PromptChatParams::new(agent_clone.clone(), kickoff),
            )
            .await
            {
                eprintln!("sikemux core: baton kickoff prompt failed for {agent_clone}: {error}");
            }
        });
    }

    Ok(BatonResumed {
        baton_id: baton.id.clone(),
        agent_id,
        project: project.id,
        host: own_host_id(core),
        host_name: None,
        worktree_path,
        branch,
    })
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TakeBatonParams {
    pub baton: BatonPacket,
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default = "default_true")]
    pub auto_start: bool,
}

fn default_true() -> bool {
    true
}

async fn resume_on_host(
    core: &Arc<Core>,
    baton: &BatonPacket,
    params: &ResumeBatonParams,
    host_id: &str,
) -> CoreResult<BatonResumed> {
    let link = hosts::find(core, host_id)?;
    let (remote_project, remote_work) = if let Some(git) = &baton.git {
        if let Some(repo_root) = git.repo_root.as_deref() {
            let repo_path = PathBuf::from(repo_root);
            let base = git.base_commit.clone();
            let snap = git.commit.clone();
            let branch = git.branch.clone();
            let inside = git.inside.clone();
            let opened = open::open_baton_there(
                core,
                &link,
                repo_path,
                base,
                snap,
                branch,
                inside,
                params.fresh_worktree,
            )
            .await?;
            let proj = opened
                .get("project")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let work = opened
                .get("work")
                .and_then(Value::as_str)
                .map(str::to_owned);
            (proj, work)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let take = TakeBatonParams {
        baton: baton.clone(),
        project: remote_project,
        work: remote_work.clone(),
        provider: params.provider.clone(),
        model: params.model.clone(),
        effort: params.effort.clone(),
        permission_mode: params.permission_mode,
        read_only: params.read_only,
        prompt: params.prompt.clone(),
        auto_start: params.auto_start,
    };
    let answer = open::send_baton(core, &link, &take).await?;
    let agent_id = answer
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or_else(|| CoreError::from(format!("{} did not start the baton agent", link.name)))?
        .to_owned();
    let project = answer
        .get("project")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    core.batons().mark_resumed(&baton.id, &agent_id, epoch_ms());
    core.changed(What::ReadIn(Topic::Batons, Some(&baton.project), None));
    Ok(BatonResumed {
        baton_id: baton.id.clone(),
        agent_id,
        project,
        host: Some(link.id),
        host_name: Some(link.name),
        worktree_path: remote_work,
        branch: baton.git.as_ref().and_then(|g| g.branch.clone()),
    })
}

pub(crate) async fn take_baton_here(
    core: &Arc<Core>,
    params: TakeBatonParams,
) -> Result<Value, String> {
    let project = params
        .project
        .as_deref()
        .and_then(|id| resolve_project(core, id))
        .or_else(|| {
            params
                .baton
                .workspace_identity
                .as_deref()
                .and_then(|id| resolve_project(core, id))
        })
        .or_else(|| resolve_project(core, &params.baton.project))
        .ok_or_else(|| "matching project not found on this host".to_owned())?;
    let resume_params = ResumeBatonParams {
        baton_id: params.baton.id.clone(),
        project: Some(project.id.clone()),
        provider: params.provider,
        profile_id: None,
        model: params.model,
        effort: params.effort,
        permission_mode: params.permission_mode,
        read_only: params.read_only,
        model_provider: None,
        host: None,
        fresh_worktree: false,
        prompt: params.prompt,
        auto_start: params.auto_start,
    };
    let work_override = params.work.map(PathBuf::from);
    let resumed = start_local_baton(core, &params.baton, project, work_override, &resume_params)
        .await
        .map_err(|error| error.to_string())?;
    Ok(json!({
        "agentId": resumed.agent_id,
        "project": resumed.project,
    }))
}

pub(crate) async fn resume_baton(
    core: &Arc<Core>,
    params: ResumeBatonParams,
) -> CoreResult<BatonResumed> {
    let baton = find_baton(core, &params.baton_id, params.project.as_deref())
        .ok_or_else(|| CoreError::from("that baton no longer exists"))?;

    if let Some(host_id) = params.host.as_deref().filter(|h| !h.is_empty()) {
        if !is_own_host_id(core, host_id) {
            return resume_on_host(core, &baton, &params, host_id).await;
        }
    }

    let project = params
        .project
        .as_deref()
        .and_then(|q| resolve_project(core, q))
        .or_else(|| resolve_project(core, &baton.project))
        .or_else(|| {
            baton
                .workspace_identity
                .as_deref()
                .and_then(|id| resolve_project(core, id))
        })
        .ok_or_else(|| CoreError::from("that project is not open on this host"))?;

    let resumed = start_local_baton(core, &baton, project, None, &params).await?;
    core.batons()
        .mark_resumed(&baton.id, &resumed.agent_id, epoch_ms());
    core.changed(What::ReadIn(Topic::Batons, Some(&baton.project), None));
    Ok(resumed)
}

fn own_host_id(core: &Core) -> Option<String> {
    core.remote().core_id().or_else(|| {
        core.servers()
            .list()
            .into_iter()
            .find_map(|server| server.remote.core_id())
    })
}

fn is_own_host_id(core: &Core, host_id: &str) -> bool {
    core.servers()
        .list()
        .into_iter()
        .any(|server| server.remote.core_id().as_deref() == Some(host_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_baton() -> BatonPacket {
        BatonPacket {
            id: "baton-1".into(),
            title: "Test baton".into(),
            project: "/tmp/proj".into(),
            project_name: "proj".into(),
            workspace_identity: None,
            created_at: 1,
            source_agent_id: Some("agent-src".into()),
            source_agent_name: None,
            source_provider: "claude".into(),
            source_model: Some("claude-opus-4-6".into()),
            source_effort: Some("high".into()),
            source_permission_mode: Some(PermissionMode::Bypass),
            source_read_only: true,
            source_host: None,
            reason: BatonReason::default(),
            git: None,
            goal: None,
            summary: "summary".into(),
            touched_files: Vec::new(),
            next_steps: Vec::new(),
            decisions: Vec::new(),
            verifications: Vec::new(),
            transcript_tail: None,
            shared: false,
            from_teammate: None,
            resumed_agent_id: None,
            resumed_at: None,
        }
    }

    #[test]
    fn resolve_baton_launch_options_preserves_yolo_read_only_model_and_effort() {
        let baton = sample_baton();
        let defaults = ResumeBatonParams {
            baton_id: baton.id.clone(),
            project: None,
            provider: None,
            profile_id: None,
            model: None,
            effort: None,
            permission_mode: None,
            read_only: None,
            model_provider: None,
            host: None,
            fresh_worktree: false,
            prompt: None,
            auto_start: false,
        };

        let same = resolve_baton_launch_options(&baton, &defaults, "claude");
        assert_eq!(same.permission_mode, PermissionMode::Bypass);
        assert!(same.read_only);
        assert_eq!(same.model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(same.effort.as_deref(), Some("high"));

        let switched = resolve_baton_launch_options(&baton, &defaults, "codex");
        assert_eq!(switched.permission_mode, PermissionMode::Bypass);
        assert!(switched.read_only);
        assert_eq!(switched.model, None);
        assert_eq!(switched.effort, None);

        let overridden = ResumeBatonParams {
            model: Some("claude-sonnet-4-6".into()),
            effort: Some("medium".into()),
            permission_mode: Some(PermissionMode::WorkspaceWrite),
            read_only: Some(false),
            ..defaults
        };
        let explicit = resolve_baton_launch_options(&baton, &overridden, "claude");
        assert_eq!(explicit.permission_mode, PermissionMode::WorkspaceWrite);
        assert!(!explicit.read_only);
        assert_eq!(explicit.model.as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(explicit.effort.as_deref(), Some("medium"));
    }
}
