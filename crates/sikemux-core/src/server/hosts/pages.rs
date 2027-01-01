//! Cross-host visibility for pages shown with `page_show`.
//!
//! When an agent on a linked host shows a page, its self-contained bundle (HTML, optional preview
//! picture, and any media files) is pushed to the team's lead host and project home so the lead
//! can immediately list, open, or attach it to `ask`. `page_list` merges pages across linked
//! hosts holding the project, and any lookup by page id fetches missing pages on demand.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_calls::harness::{ListedPage, PageVersion};
use tempfile::NamedTempFile;
use tokio::task::JoinSet;

use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::connection::blocking;
use crate::server::harness::page_index;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use super::calls::{self as asks, params_of, HostAsk, PulledFile};
use super::link::{Answer, Received, Refusal};
use super::{ask, pull, route};

const BUNDLE_MAGIC: &[u8; 5] = b"SMXP1";
const MAX_META_BYTES: usize = 64 * 1024;
const MAX_HTML_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PICTURE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_MEDIA_FILES: u32 = 512;
const MAX_MEDIA_PATH_BYTES: usize = 1024;
const MAX_MEDIA_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

const SYNC_WAIT: Duration = Duration::from_secs(10);
const LIST_WAIT: Duration = Duration::from_secs(3);
const FETCH_WAIT: Duration = Duration::from_secs(5);
const SHARE_WAIT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncedShare {
    pub id: String,
    pub key: String,
    #[serde(default)]
    pub told: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_origin: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncPageShareParams {
    pub page_id: String,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<SyncedShare>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FindPageShareParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeepPageParams {
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullPageParams {
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListPagesParams {
    #[serde(default)]
    pub words: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_agent_id: Option<String>,
    #[serde(default)]
    pub all_projects: bool,
    #[serde(default = "default_list_limit")]
    pub limit: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub all_versions: bool,
}

fn default_list_limit() -> i64 {
    page_index::MOST_LISTED
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageMeta {
    id: String,
    title: String,
    #[serde(default)]
    agent: String,
    #[serde(default)]
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ask: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    share: Option<SyncedShare>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archived_for: Option<String>,
}

/// Pushes a page just shown here to the team's lead host, owner host, and the project's home host.
pub(crate) async fn sync_shown(
    core: &Arc<Core>,
    agent_id: Option<&str>,
    owner_agent: Option<&str>,
    project: &str,
    id: &str,
    title: &str,
    ask_num: Option<u64>,
) {
    sync_page(
        core,
        agent_id,
        owner_agent,
        project,
        id,
        title,
        ask_num,
        None,
    )
    .await;
}

/// Pushes a historical snapshot archived during an in-place `page_show(id:)` revision so linked
/// hosts keep the full version history locally.
pub(crate) async fn sync_archived(
    core: &Arc<Core>,
    agent_id: Option<&str>,
    owner_agent: Option<&str>,
    project: &str,
    archived_id: &str,
    latest_id: &str,
    title: &str,
) {
    sync_page(
        core,
        agent_id,
        owner_agent,
        project,
        archived_id,
        title,
        None,
        Some(latest_id),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn sync_page(
    core: &Arc<Core>,
    agent_id: Option<&str>,
    owner_agent: Option<&str>,
    project: &str,
    id: &str,
    title: &str,
    ask_num: Option<u64>,
    archived_for: Option<&str>,
) {
    if core.servers().all_links().is_empty() || !crate::pages::is_page_id(id) {
        return;
    }
    let targets = sync_targets(core, agent_id, owner_agent, project);
    if targets.is_empty() {
        return;
    }
    let Some(data_dir) = core.config().data_dir.clone() else {
        return;
    };
    let dir = data_dir.join(crate::pages::FOLDER);
    let core_pack = core.clone();
    let agent = owner_agent
        .filter(|agent| !agent.is_empty())
        .or(agent_id)
        .unwrap_or_default()
        .to_owned();
    let project = project.to_owned();
    let id_owned = id.to_owned();
    let title_owned = title.to_owned();
    let archived_for = archived_for.map(str::to_owned);
    let packed = blocking(move || {
        let mut meta = build_meta(
            &core_pack,
            &id_owned,
            &title_owned,
            &agent,
            &project,
            ask_num,
        );
        if archived_for.is_some() {
            meta.share = None;
            meta.archived_for = archived_for;
        }
        pack_page_to_temp(&dir, &meta).map_err(crate::server::CoreError::from)
    })
    .await;
    let Ok(bundle) = packed else {
        return;
    };
    let bundle = Arc::new(bundle);
    let params = params_of::<asks::KeepPage>(&KeepPageParams { id: id.to_owned() });
    let mut sends = JoinSet::new();
    for host in targets {
        let (core, params, bundle) = (core.clone(), params.clone(), bundle.clone());
        sends.spawn(async move {
            let result = ask(
                &core,
                &host,
                asks::KeepPage::METHOD,
                params,
                Some(bundle.path()),
                SYNC_WAIT,
            )
            .await;
            if let Err(error) = result {
                eprintln!(
                    "sikemux core: could not sync page to host {}: {error}",
                    super::name_of(&core, &host)
                );
            }
        });
    }
    while sends.join_next().await.is_some() {}
}

/// Stores and indexes a page bundle pushed by a linked host.
pub(super) async fn keep_here(
    core: &Arc<Core>,
    _host: &str,
    params: KeepPageParams,
    body: Option<Received>,
) -> Answer {
    if !crate::pages::is_page_id(&params.id) {
        return Err("invalid artifact id".into());
    }
    let body = body.ok_or_else(|| "keepPage requires a page bundle".to_owned())?;
    let data_dir = core
        .config()
        .data_dir
        .clone()
        .ok_or_else(|| "this core keeps no pages".to_owned())?;
    let dir = data_dir.join(crate::pages::FOLDER);
    let core_store = core.clone();
    let expected = params.id.clone();
    blocking(move || {
        let before_bytes =
            crate::pages::page_file(&dir, &expected).and_then(|path| std::fs::read(path).ok());
        let before_info = core_store.harness().page_index.version_info(&expected);
        let meta = unpack_page_from_path(&dir, body.path(), Some(&expected))
            .map_err(crate::server::CoreError::from)?;
        store_unpacked(&core_store, &meta, true);
        if meta.archived_for.is_none() {
            let after_bytes =
                crate::pages::page_file(&dir, &meta.id).and_then(|path| std::fs::read(path).ok());
            let after_info = core_store.harness().page_index.version_info(&meta.id);
            let content_changed = match (&before_bytes, &after_bytes) {
                (Some(before), Some(after)) => before != after,
                _ => false,
            };
            let title_changed = before_info
                .as_ref()
                .is_some_and(|info| info.title != meta.title);
            let version_changed = match (&before_info, &after_info) {
                (Some(before), Some(after)) => after.versions > before.versions,
                _ => false,
            };
            let first_sync_of_updated_ask_page = before_bytes.is_none()
                && before_info.is_none()
                && crate::server::person_calls::shown(&core_store)
                    .into_iter()
                    .any(|call| {
                        call.state == sikemux_view::calls::CallState::Open
                            && call.pages().any(|page| page.id == meta.id)
                            && (after_info.as_ref().is_some_and(|info| info.versions > 1)
                                || call.updating.as_ref().is_some_and(|u| {
                                    matches!(
                                        u.state,
                                        sikemux_view::calls::CallUpdateState::Replied
                                            | sikemux_view::calls::CallUpdateState::Updating
                                    )
                                }))
                    });
            if content_changed || title_changed || version_changed || first_sync_of_updated_ask_page
            {
                let version = after_info.map(|info| info.versions);
                crate::server::questions::note_page_updated(
                    &core_store,
                    &meta.id,
                    &meta.title,
                    version,
                    (!meta.agent.is_empty()).then_some(meta.agent.as_str()),
                );
            }
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

/// Packs a locally kept page into a temporary bundle file for a linked host's `PullPage`.
pub(super) async fn pull_here(
    core: &Arc<Core>,
    params: PullPageParams,
) -> Result<PulledFile, Refusal> {
    if !crate::pages::is_page_id(&params.id) {
        return Err(Refusal::from("invalid artifact id"));
    }
    let data_dir = core
        .config()
        .data_dir
        .clone()
        .ok_or_else(|| Refusal::from("this core keeps no pages"))?;
    let dir = data_dir.join(crate::pages::FOLDER);
    let core_pack = core.clone();
    let id = params.id;
    let temp = blocking(move || {
        if crate::pages::page_file(&dir, &id).is_none() {
            return Err(crate::server::CoreError::from(
                "that artifact could not be found",
            ));
        }
        let open_calls = core_pack.harness().questions.open_ids();
        let indexed = core_pack
            .harness()
            .page_index
            .get(&id, &open_calls)
            .ok()
            .flatten();
        let (agent, project) = core_pack
            .harness()
            .page_index
            .shown_by(&id)
            .unwrap_or_default();
        let title = indexed
            .as_ref()
            .map(|row| row.title.clone())
            .or_else(|| crate::pages::title(&dir, &id))
            .unwrap_or_else(|| "Page".to_owned());
        let mut meta = build_meta(&core_pack, &id, &title, &agent, &project, None);
        if meta.name.is_empty() {
            if let Some(row) = indexed {
                meta.name = row.agent;
            }
        }
        pack_page_to_temp(&dir, &meta).map_err(crate::server::CoreError::from)
    })
    .await
    .map_err(|error| Refusal::from(error.to_string()))?;
    Ok(PulledFile::Temp(temp))
}

/// Fetches a missing page by id from linked hosts and stores it locally. Returns whether it was
/// found and stored.
pub(crate) async fn fetch_from_linked_hosts(core: &Arc<Core>, id: &str) -> bool {
    if !crate::pages::is_page_id(id) {
        return false;
    }
    let Some(data_dir) = core.config().data_dir.clone() else {
        return false;
    };
    let hosts: Vec<String> = core
        .servers()
        .all_links()
        .into_iter()
        .filter(|link| core.hosts().reachable(&link.id))
        .map(|link| link.id)
        .collect();
    if hosts.is_empty() {
        return false;
    }
    let params = params_of::<asks::PullPage>(&PullPageParams { id: id.to_owned() });
    let mut pulls = JoinSet::new();
    for host in hosts {
        let (core, params) = (core.clone(), params.clone());
        pulls.spawn(async move {
            tokio::time::timeout(
                FETCH_WAIT,
                pull(&core, &host, asks::PullPage::METHOD, params),
            )
            .await
            .ok()?
            .ok()
        });
    }
    let until = tokio::time::Instant::now() + FETCH_WAIT;
    let mut received = None;
    while let Ok(Some(done)) = tokio::time::timeout_at(until, pulls.join_next()).await {
        if let Ok(Some(file)) = done {
            received = Some(file);
            break;
        }
    }
    pulls.abort_all();
    let Some(body) = received else {
        return false;
    };
    let dir = data_dir.join(crate::pages::FOLDER);
    let core_store = core.clone();
    let expected = id.to_owned();
    blocking(move || {
        let meta = unpack_page_from_path(&dir, body.path(), Some(&expected))
            .map_err(crate::server::CoreError::from)?;
        store_unpacked(&core_store, &meta, false);
        Ok(())
    })
    .await
    .is_ok()
}

/// Lists pages held on linked hosts matching `words` and scope.
pub(crate) async fn list_elsewhere(
    core: &Arc<Core>,
    agent_id: Option<&str>,
    project: Option<&str>,
    words: &[String],
    every: bool,
    limit: i64,
) -> Vec<ListedPage> {
    let links = core.servers().all_links();
    if links.is_empty() {
        return Vec::new();
    }
    let lead = agent_id.and_then(|agent| route::lead_remote(core, agent));
    let (identity, root_commit) = if !every {
        if let Some(project_path) = project.filter(|path| !path.is_empty()) {
            let core_repo = core.clone();
            let path = project_path.to_owned();
            blocking(move || Ok(project_repo_markers(&core_repo, &path)))
                .await
                .unwrap_or((None, None))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let mut worker_hosts: HashMap<String, Option<String>> = HashMap::new();
    if let Some(project_path) = project {
        for foreign in core.hosts().team.all_including_closed() {
            if !foreign.project.is_empty()
                && core.workspaces().project_of(Path::new(&foreign.project)) == project_path
            {
                let candidate = foreign.parent.or(Some(foreign.agent_id));
                worker_hosts
                    .entry(foreign.host)
                    .and_modify(|existing| {
                        if existing.is_none() {
                            *existing = candidate.clone();
                        }
                    })
                    .or_insert(candidate);
            }
        }
    }

    let mut targets: Vec<(String, Option<String>)> = Vec::new();
    for link in links {
        if !core.hosts().reachable(&link.id) {
            continue;
        }
        if every {
            targets.push((link.id, None));
            continue;
        }
        let is_lead_host = lead.as_ref().is_some_and(|(host, _)| *host == link.id);
        let is_worker_host = worker_hosts.contains_key(&link.id);
        let holds_repo = (identity.is_some() || root_commit.is_some())
            && core
                .hosts()
                .copies
                .has_repo(&link.id, identity.as_deref(), root_commit.as_deref());
        if !is_lead_host && !is_worker_host && !holds_repo {
            continue;
        }
        let lead_agent_id = if is_lead_host {
            lead.as_ref().map(|(_, id)| id.clone())
        } else if is_worker_host {
            agent_id
                .map(str::to_owned)
                .or_else(|| worker_hosts.get(&link.id).cloned().flatten())
        } else {
            None
        };
        targets.push((link.id, lead_agent_id));
    }
    if targets.is_empty() {
        return Vec::new();
    }

    let mut asking = JoinSet::new();
    for (host, lead_agent_id) in targets {
        let params = params_of::<asks::ListPages>(&ListPagesParams {
            words: words.to_vec(),
            identity: identity.clone(),
            root_commit: root_commit.clone(),
            lead_agent_id,
            all_projects: every,
            limit,
            agents: Vec::new(),
            title: None,
            all_versions: false,
        });
        let core = core.clone();
        asking.spawn(async move {
            let asked = ask(
                &core,
                &host,
                asks::ListPages::METHOD,
                params,
                None,
                LIST_WAIT,
            );
            let value = tokio::time::timeout(LIST_WAIT, asked).await.ok()?.ok()?;
            serde_json::from_value::<Vec<ListedPage>>(value).ok()
        });
    }
    let until = tokio::time::Instant::now() + LIST_WAIT;
    let mut found = Vec::new();
    while let Ok(Some(done)) = tokio::time::timeout_at(until, asking.join_next()).await {
        if let Ok(Some(pages)) = done {
            found.extend(pages);
        }
    }
    asking.abort_all();
    normalize_remote_projects(core, found, project)
}

/// Lists pages held on linked hosts created by any agent in `team` (used by the session artifact
/// switcher so remote workers remain visible even if push sync was missed).
pub(crate) async fn list_elsewhere_for_agents(
    core: &Arc<Core>,
    lead_agent_id: &str,
    team: &[String],
    words: &[String],
    limit: i64,
) -> Vec<ListedPage> {
    let links = core.servers().all_links();
    if links.is_empty() || team.is_empty() {
        return Vec::new();
    }
    let team_set: HashSet<&str> = team.iter().map(String::as_str).collect();
    let local_project = local_project_path(core, Some(lead_agent_id), None, None, None);
    let (identity, root_commit) = if let Some(project_path) = local_project.as_deref() {
        let core_repo = core.clone();
        let path = project_path.to_owned();
        blocking(move || Ok(project_repo_markers(&core_repo, &path)))
            .await
            .unwrap_or((None, None))
    } else {
        (None, None)
    };
    let worker_hosts: HashSet<String> = core
        .hosts()
        .team
        .all_including_closed()
        .into_iter()
        .filter(|foreign| team_set.contains(foreign.agent_id.as_str()))
        .map(|foreign| foreign.host)
        .collect();
    let lead = route::lead_remote(core, lead_agent_id);
    let targets: Vec<String> = links
        .into_iter()
        .filter(|link| core.hosts().reachable(&link.id))
        .filter(|link| {
            let is_lead_host = lead.as_ref().is_some_and(|(host, _)| *host == link.id);
            let is_worker_host = worker_hosts.contains(&link.id);
            let holds_repo = (identity.is_some() || root_commit.is_some())
                && core.hosts().copies.has_repo(
                    &link.id,
                    identity.as_deref(),
                    root_commit.as_deref(),
                );
            is_lead_host || is_worker_host || holds_repo
        })
        .map(|link| link.id)
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let mut asking = JoinSet::new();
    for host in targets {
        let params = params_of::<asks::ListPages>(&ListPagesParams {
            words: words.to_vec(),
            identity: identity.clone(),
            root_commit: root_commit.clone(),
            lead_agent_id: Some(lead_agent_id.to_owned()),
            all_projects: false,
            limit,
            agents: team.to_vec(),
            title: None,
            all_versions: false,
        });
        let core = core.clone();
        asking.spawn(async move {
            let asked = ask(
                &core,
                &host,
                asks::ListPages::METHOD,
                params,
                None,
                LIST_WAIT,
            );
            let value = tokio::time::timeout(LIST_WAIT, asked).await.ok()?.ok()?;
            serde_json::from_value::<Vec<ListedPage>>(value).ok()
        });
    }
    let until = tokio::time::Instant::now() + LIST_WAIT;
    let mut found = Vec::new();
    while let Ok(Some(done)) = tokio::time::timeout_at(until, asking.join_next()).await {
        if let Ok(Some(pages)) = done {
            found.extend(pages);
        }
    }
    asking.abort_all();
    normalize_remote_projects(core, found, local_project.as_deref())
}

/// Lists all versions of `(project, title)` held on reachable linked hosts so the version
/// switcher surfaces cross-host versions even before every snapshot has been pulled locally.
pub(crate) async fn versions_elsewhere(
    core: &Arc<Core>,
    project: &str,
    title: &str,
) -> Vec<PageVersion> {
    let links = core.servers().all_links();
    if links.is_empty() || project.is_empty() || title.is_empty() {
        return Vec::new();
    }
    let core_repo = core.clone();
    let project_owned = project.to_owned();
    let (identity, root_commit) =
        blocking(move || Ok(project_repo_markers(&core_repo, &project_owned)))
            .await
            .unwrap_or((None, None));
    let mut worker_hosts: HashMap<String, Option<String>> = HashMap::new();
    for foreign in core.hosts().team.all_including_closed() {
        if !foreign.project.is_empty()
            && core.workspaces().project_of(Path::new(&foreign.project)) == project
        {
            let candidate = foreign.parent.or(Some(foreign.agent_id));
            worker_hosts
                .entry(foreign.host)
                .and_modify(|existing| {
                    if existing.is_none() {
                        *existing = candidate.clone();
                    }
                })
                .or_insert(candidate);
        }
    }
    let targets: Vec<(String, Option<String>)> = links
        .into_iter()
        .filter(|link| core.hosts().reachable(&link.id))
        .filter(|link| {
            worker_hosts.contains_key(&link.id)
                || ((identity.is_some() || root_commit.is_some())
                    && core.hosts().copies.has_repo(
                        &link.id,
                        identity.as_deref(),
                        root_commit.as_deref(),
                    ))
        })
        .map(|link| {
            let lead = worker_hosts.get(&link.id).cloned().flatten();
            (link.id, lead)
        })
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let mut asking = JoinSet::new();
    for (host, lead_agent_id) in targets {
        let params = params_of::<asks::ListPages>(&ListPagesParams {
            words: Vec::new(),
            identity: identity.clone(),
            root_commit: root_commit.clone(),
            lead_agent_id,
            all_projects: false,
            limit: page_index::LIBRARY_HOLDS,
            agents: Vec::new(),
            title: Some(title.to_owned()),
            all_versions: true,
        });
        let core = core.clone();
        asking.spawn(async move {
            let asked = ask(
                &core,
                &host,
                asks::ListPages::METHOD,
                params,
                None,
                LIST_WAIT,
            );
            let value = tokio::time::timeout(LIST_WAIT, asked).await.ok()?.ok()?;
            serde_json::from_value::<Vec<PageVersion>>(value).ok()
        });
    }
    let until = tokio::time::Instant::now() + LIST_WAIT;
    let mut found = Vec::new();
    while let Ok(Some(done)) = tokio::time::timeout_at(until, asking.join_next()).await {
        if let Ok(Some(versions)) = done {
            found.extend(versions);
        }
    }
    asking.abort_all();
    found
}

fn normalize_remote_projects(
    core: &Core,
    mut pages: Vec<ListedPage>,
    scoped_project: Option<&str>,
) -> Vec<ListedPage> {
    for page in &mut pages {
        if page.from_teammate.is_some() && page.project.is_empty() {
            continue;
        }
        if let Some(local) = scoped_project.filter(|path| !path.is_empty()) {
            page.project = local.to_owned();
        } else if let Some(local) = local_project_path(
            core,
            (!page.agent_id.is_empty()).then_some(page.agent_id.as_str()),
            None,
            None,
            None,
        ) {
            page.project = local;
        }
    }
    pages
}

/// Answers a linked host's `ListPages` ask from this host's page index.
pub(super) async fn list_here(core: &Arc<Core>, params: ListPagesParams) -> Answer {
    if core.config().data_dir.is_none() {
        return Ok(json!([]));
    }
    let core_list = core.clone();
    if params.all_versions {
        let Some(title) = params.title.clone().filter(|t| !t.is_empty()) else {
            return Ok(json!([]));
        };
        let versions = blocking(move || {
            let projects = matching_local_projects(
                &core_list,
                params.lead_agent_id.as_deref(),
                params.identity.as_deref(),
                params.root_commit.as_deref(),
            );
            if projects.is_empty() {
                return Ok(Vec::new());
            }
            let open_calls = core_list.harness().questions.open_ids();
            core_list
                .harness()
                .page_index
                .versions_by_title(&projects, &title, &open_calls)
                .map_err(crate::server::CoreError::from)
        })
        .await
        .map_err(|error| error.to_string())?;
        return serde_json::to_value(versions).map_err(|error| error.to_string());
    }
    let pages = blocking(move || {
        let open_calls = core_list.harness().questions.open_ids();
        let limit = params.limit.clamp(1, page_index::LIBRARY_HOLDS);
        let mut pages = if !params.agents.is_empty() {
            core_list
                .harness()
                .page_index
                .list_for_agents(&params.agents, &params.words, &open_calls, limit)
                .map_err(crate::server::CoreError::from)?
        } else if params.all_projects {
            core_list
                .harness()
                .page_index
                .list(&params.words, None, &open_calls, limit)
                .map_err(crate::server::CoreError::from)?
        } else {
            let projects = matching_local_projects(
                &core_list,
                params.lead_agent_id.as_deref(),
                params.identity.as_deref(),
                params.root_commit.as_deref(),
            );
            if projects.is_empty() {
                return Ok(Vec::new());
            }
            core_list
                .harness()
                .page_index
                .list_for_projects(&projects, &params.words, &open_calls, limit)
                .map_err(crate::server::CoreError::from)?
        };
        crate::server::harness::pages::rebind_listed_pages_share_urls(&core_list, &mut pages);
        Ok(pages)
    })
    .await
    .map_err(|error| error.to_string())?;
    serde_json::to_value(pages).map_err(|error| error.to_string())
}

/// Merges local and remote page lists, deduplicating by id and by canonical version group.
pub(crate) fn merge_listed(
    local: Vec<ListedPage>,
    remote: Vec<ListedPage>,
    limit: usize,
) -> Vec<ListedPage> {
    if remote.is_empty() {
        return local;
    }
    let mut by_id: HashMap<String, (bool, ListedPage)> = HashMap::new();
    for page in local {
        by_id.insert(page.id.clone(), (true, page));
    }
    for page in remote {
        by_id
            .entry(page.id.clone())
            .and_modify(|(is_local, existing)| {
                if !*is_local && page.shown_at > existing.shown_at {
                    let prev_shared = existing.shared.clone();
                    *existing = page.clone();
                    if existing.shared.is_none() {
                        existing.shared = prev_shared;
                    }
                } else {
                    existing.versions = existing.versions.max(page.versions);
                    existing.version = existing.version.max(page.version);
                    if existing.latest_id.is_empty() {
                        existing.latest_id = page.latest_id.clone();
                    }
                    if existing.shared.is_none() {
                        existing.shared = page.shared.clone();
                    }
                    existing.pinned |= page.pinned;
                    if existing.shared.is_none() {
                        existing.shared = page.shared.clone();
                    }
                }
            })
            .or_insert((false, page));
    }
    struct GroupEntry {
        is_local: bool,
        page: ListedPage,
        seen_ids: HashSet<String>,
    }
    let mut by_group: HashMap<(String, String), GroupEntry> = HashMap::new();
    for (is_local, page) in by_id.into_values() {
        let agent_key = if !page.agent_id.is_empty() {
            page.agent_id.as_str()
        } else {
            page.agent.as_str()
        };
        let scope = page_index::group_scope(
            &page.id,
            &page.project,
            agent_key,
            page.from_teammate.is_some(),
        );
        let key = (scope, page.title.clone());
        match by_group.get_mut(&key) {
            Some(entry) => {
                entry.seen_ids.insert(page.id.clone());
                let versions = entry
                    .page
                    .versions
                    .max(page.versions)
                    .max(entry.seen_ids.len() as u64);
                let pinned = entry.page.pinned || page.pinned;
                let shared = entry.page.shared.clone().or_else(|| page.shared.clone());
                let replace = page.shown_at > entry.page.shown_at
                    || (page.shown_at == entry.page.shown_at && is_local && !entry.is_local);
                if replace {
                    entry.page = page;
                    entry.is_local = is_local;
                }
                entry.page.versions = versions;
                entry.page.version = versions;
                entry.page.latest_id = entry.page.id.clone();
                entry.page.pinned = pinned;
                if entry.page.shared.is_none() {
                    entry.page.shared = shared;
                }
            }
            None => {
                let mut seen_ids = HashSet::new();
                seen_ids.insert(page.id.clone());
                by_group.insert(
                    key,
                    GroupEntry {
                        is_local,
                        page,
                        seen_ids,
                    },
                );
            }
        }
    }
    let mut merged: Vec<ListedPage> = by_group.into_values().map(|entry| entry.page).collect();
    sikemux_base::sort::by_key(&mut merged, |page| (!page.pinned, Reverse(page.shown_at)));
    merged.truncate(limit);
    merged
}

/// Broadcasts a canonical page share (or its removal when `share` is `None`) to reachable linked
/// hosts so UI and remote agents always update the same `/p/<id>#<key>` link.
pub(crate) async fn sync_share_to_linked_hosts(
    core: &Arc<Core>,
    page_id: &str,
    agent: &str,
    title: &str,
    share: Option<page_index::Link>,
) {
    let hosts: Vec<String> = core
        .servers()
        .all_links()
        .into_iter()
        .filter(|link| core.hosts().reachable(&link.id))
        .map(|link| link.id)
        .collect();
    if hosts.is_empty() {
        return;
    }
    let payload = SyncPageShareParams {
        page_id: page_id.to_owned(),
        agent: agent.to_owned(),
        title: title.to_owned(),
        share: share.map(|link| SyncedShare {
            id: link.id,
            key: link.key,
            told: link.told,
            access_level: link.access_level,
            org_id: link.org_id,
            project_id: link.project_id,
            server_id: link.server_id,
            app_origin: link.app_origin,
        }),
    };
    let params = params_of::<asks::SyncPageShare>(&payload);
    let mut sends = JoinSet::new();
    for host in hosts {
        let (core, params) = (core.clone(), params.clone());
        sends.spawn(async move {
            let _ = tokio::time::timeout(
                SHARE_WAIT,
                ask(
                    &core,
                    &host,
                    asks::SyncPageShare::METHOD,
                    params,
                    None,
                    SHARE_WAIT,
                ),
            )
            .await;
        });
    }
    let until = tokio::time::Instant::now() + SHARE_WAIT;
    while tokio::time::timeout_at(until, sends.join_next())
        .await
        .ok()
        .flatten()
        .is_some()
    {}
    sends.abort_all();
}

/// Records or clears a page share pushed by a linked host.
pub(super) async fn sync_share_here(core: &Arc<Core>, params: SyncPageShareParams) -> Answer {
    if core.config().data_dir.is_none() {
        return Ok(Value::Null);
    }
    let index = core.harness().page_index.clone();
    match params.share {
        Some(synced) => {
            let link = page_index::Link {
                id: synced.id,
                key: synced.key,
                theme: String::new(),
                told: synced.told,
                access_level: synced.access_level,
                org_id: synced.org_id,
                project_id: synced.project_id,
                server_id: synced.server_id,
                app_origin: page_index::validated_app_origin(synced.app_origin.as_deref()),
            };
            let updated = blocking(move || {
                index
                    .record_synced_share(&params.page_id, &params.agent, &params.title, &link)
                    .map_err(crate::server::CoreError::from)
            })
            .await
            .map_err(|error| error.to_string())?;
            if updated {
                core.changed(What::Read(Topic::Pages));
            }
        }
        None => {
            let removed = blocking(move || {
                index
                    .drop_synced_share(&params.page_id, &params.agent, &params.title)
                    .map_err(crate::server::CoreError::from)
            })
            .await
            .map_err(|error| error.to_string())?;
            if let Some(link_id) = removed {
                core.harness().page_shares.forget_gate(&link_id);
                core.changed(What::Read(Topic::Pages));
            }
        }
    }
    Ok(Value::Null)
}

/// Queries reachable linked hosts for an existing share link by `share_id`, `page_id`, or
/// `(agent, title)`.
pub(crate) async fn find_share_elsewhere(
    core: &Arc<Core>,
    query: FindPageShareParams,
) -> Option<page_index::Link> {
    let hosts: Vec<String> = core
        .servers()
        .all_links()
        .into_iter()
        .filter(|link| core.hosts().reachable(&link.id))
        .map(|link| link.id)
        .collect();
    if hosts.is_empty() {
        return None;
    }
    let params = params_of::<asks::FindPageShare>(&query);
    let mut asks = JoinSet::new();
    for host in hosts {
        let (core, params) = (core.clone(), params.clone());
        asks.spawn(async move {
            let value = tokio::time::timeout(
                SHARE_WAIT,
                ask(
                    &core,
                    &host,
                    asks::FindPageShare::METHOD,
                    params,
                    None,
                    SHARE_WAIT,
                ),
            )
            .await
            .ok()?
            .ok()?;
            serde_json::from_value::<Option<SyncedShare>>(value)
                .ok()
                .flatten()
        });
    }
    let until = tokio::time::Instant::now() + SHARE_WAIT;
    let mut found = None;
    while let Ok(Some(done)) = tokio::time::timeout_at(until, asks.join_next()).await {
        if let Ok(Some(synced)) = done {
            found = Some(page_index::Link {
                id: synced.id,
                key: synced.key,
                theme: String::new(),
                told: synced.told,
                access_level: synced.access_level,
                org_id: synced.org_id,
                project_id: synced.project_id,
                server_id: synced.server_id,
                app_origin: page_index::validated_app_origin(synced.app_origin.as_deref()),
            });
            break;
        }
    }
    asks.abort_all();
    found
}

/// Answers a linked host's `FindPageShare` lookup from this host's local share tables.
pub(super) async fn find_share_here(core: &Arc<Core>, params: FindPageShareParams) -> Answer {
    if core.config().data_dir.is_none() {
        return Ok(Value::Null);
    }
    let index = core.harness().page_index.clone();
    let found = blocking(move || {
        if let Some(share_id) = params
            .share_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            if let Some(link) = index
                .share_by_id(share_id)
                .map_err(crate::server::CoreError::from)?
            {
                return Ok(Some(SyncedShare {
                    id: link.id,
                    key: link.key,
                    told: link.told,
                    access_level: link.access_level,
                    org_id: link.org_id,
                    project_id: link.project_id,
                    server_id: link.server_id,
                    app_origin: link.app_origin,
                }));
            }
            if let Some(stored) = index
                .deliverable_share_by_id(share_id)
                .map_err(crate::server::CoreError::from)?
            {
                return Ok(Some(SyncedShare {
                    id: stored.share_id,
                    key: stored.key,
                    told: stored.told,
                    access_level: stored.access_level,
                    org_id: stored.org_id,
                    project_id: stored.project_id,
                    server_id: stored.server_id,
                    app_origin: stored.app_origin,
                }));
            }
            return Ok(None);
        }
        if let Some(page_id) = params
            .page_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            if let Some(link) = index
                .share_of(page_id)
                .map_err(crate::server::CoreError::from)?
            {
                return Ok(Some(SyncedShare {
                    id: link.id,
                    key: link.key,
                    told: link.told,
                    access_level: link.access_level,
                    org_id: link.org_id,
                    project_id: link.project_id,
                    server_id: link.server_id,
                    app_origin: link.app_origin,
                }));
            }
            let key = format!("page:{page_id}");
            if let Some(stored) = index
                .deliverable_share_by_key(&key)
                .map_err(crate::server::CoreError::from)?
            {
                return Ok(Some(SyncedShare {
                    id: stored.share_id,
                    key: stored.key,
                    told: stored.told,
                    access_level: stored.access_level,
                    org_id: stored.org_id,
                    project_id: stored.project_id,
                    server_id: stored.server_id,
                    app_origin: stored.app_origin,
                }));
            }
        }
        if let (Some(agent), Some(title)) = (
            params.agent.as_deref(),
            params.title.as_deref().filter(|t| !t.is_empty()),
        ) {
            if let Some(link) = index
                .share_by_group(agent, title)
                .map_err(crate::server::CoreError::from)?
            {
                return Ok(Some(SyncedShare {
                    id: link.id,
                    key: link.key,
                    told: link.told,
                    access_level: link.access_level,
                    org_id: link.org_id,
                    project_id: link.project_id,
                    server_id: link.server_id,
                    app_origin: link.app_origin,
                }));
            }
        }
        Ok(None)
    })
    .await
    .map_err(|error| error.to_string())?;
    serde_json::to_value(found).map_err(|error| error.to_string())
}

fn sync_targets(
    core: &Core,
    agent_id: Option<&str>,
    owner_agent: Option<&str>,
    project: &str,
) -> Vec<String> {
    let mut targets = HashSet::new();
    for candidate in [agent_id, owner_agent].into_iter().flatten() {
        if let Some(host) = route::lead_host(core, candidate) {
            targets.insert(host);
        }
        if let Some(foreign) = core.hosts().team.get_any(candidate) {
            targets.insert(foreign.host);
        }
    }
    if !project.is_empty() {
        let projects = core.workspaces().projects();
        let matched_info = projects
            .iter()
            .find(|info| core.workspaces().project_of(&info.path) == project)
            .cloned();
        let (identity, root_commit) = if let Some(info) = matched_info.as_ref() {
            if let Some(home) = core.hosts().copies.home_of(core, info) {
                targets.insert(home.host);
            }
            (
                info.identity.clone(),
                crate::git::remote::root_commit(&info.path.to_string_lossy()),
            )
        } else {
            let markers = project_repo_markers(core, project);
            if let Some(by_repo) = projects.iter().find(|info| {
                markers.0.is_some() && info.identity == markers.0
                    || markers.1.is_some()
                        && crate::git::remote::root_commit(&info.path.to_string_lossy())
                            == markers.1
            }) {
                if let Some(home) = core.hosts().copies.home_of(core, by_repo) {
                    targets.insert(home.host);
                }
            }
            markers
        };
        if targets.is_empty() && (identity.is_some() || root_commit.is_some()) {
            for link in core.servers().all_links() {
                if core.hosts().copies.has_repo(
                    &link.id,
                    identity.as_deref(),
                    root_commit.as_deref(),
                ) {
                    targets.insert(link.id);
                }
            }
        }
    }
    targets
        .into_iter()
        .filter(|host| core.servers().find_link(host).is_some())
        .collect()
}

fn build_meta(
    core: &Core,
    id: &str,
    title: &str,
    agent: &str,
    project: &str,
    ask_num: Option<u64>,
) -> PageMeta {
    let name = (!agent.is_empty())
        .then(|| {
            core.names()
                .get(agent)
                .map(|named| named.name)
                .or_else(|| core.hosts().team.get_any(agent).map(|foreign| foreign.name))
        })
        .flatten()
        .unwrap_or_default();
    let (project_identity, root_commit) = if project.is_empty() {
        (None, None)
    } else {
        project_repo_markers(core, project)
    };
    let share = core
        .harness()
        .page_index
        .share_of(id)
        .ok()
        .flatten()
        .map(|link| SyncedShare {
            id: link.id,
            key: link.key,
            told: link.told,
            access_level: link.access_level,
            org_id: link.org_id,
            project_id: link.project_id,
            server_id: link.server_id,
            app_origin: link.app_origin,
        });
    PageMeta {
        id: id.to_owned(),
        title: title.to_owned(),
        agent: agent.to_owned(),
        name,
        project_identity,
        root_commit,
        ask: ask_num,
        share,
        archived_for: None,
    }
}

fn project_repo_markers(core: &Core, project: &str) -> (Option<String>, Option<String>) {
    if let Some(info) = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|info| core.workspaces().project_of(&info.path) == project)
    {
        let root = crate::git::remote::root_commit(&info.path.to_string_lossy());
        return (info.identity, root);
    }
    let identity = crate::git::remote::project_identity(project);
    let root = crate::git::remote::root_commit(project);
    (identity, root)
}

fn local_project_path(
    core: &Core,
    agent_id: Option<&str>,
    lead_agent_id: Option<&str>,
    identity: Option<&str>,
    root_commit: Option<&str>,
) -> Option<String> {
    for candidate in [agent_id, lead_agent_id].into_iter().flatten() {
        if candidate.is_empty() {
            continue;
        }
        if let Some(foreign) = core.hosts().team.get_any(candidate) {
            if !foreign.project.is_empty() {
                return Some(core.workspaces().project_of(Path::new(&foreign.project)));
            }
        }
        if let Some(named) = core.names().get(candidate) {
            if !named.project.is_empty() {
                return Some(core.workspaces().project_of(Path::new(&named.project)));
            }
        }
    }
    if identity.is_some() || root_commit.is_some() {
        for project in core.workspaces().projects() {
            let identity_match = identity.is_some() && project.identity.as_deref() == identity;
            let root_match = !identity_match
                && root_commit.is_some()
                && crate::git::remote::root_commit(&project.path.to_string_lossy()).as_deref()
                    == root_commit;
            if identity_match || root_match {
                return Some(core.workspaces().project_of(&project.path));
            }
        }
    }
    None
}

/// Resolves every local project path (registered workspace project plus any `host-projects/`
/// worker clones stored in `page_index`) matching the requested repo markers or lead agent.
fn matching_local_projects(
    core: &Core,
    lead_agent_id: Option<&str>,
    identity: Option<&str>,
    root_commit: Option<&str>,
) -> Vec<String> {
    let mut projects = Vec::new();
    let mut seen = HashSet::new();
    if let Some(primary) = local_project_path(core, None, lead_agent_id, identity, root_commit) {
        if !primary.is_empty() && seen.insert(primary.clone()) {
            projects.push(primary);
        }
    }
    if identity.is_some() || root_commit.is_some() {
        if let Ok(indexed) = core.harness().page_index.distinct_projects() {
            for path in indexed {
                if path.is_empty() || seen.contains(&path) {
                    continue;
                }
                let (path_id, path_root) = project_repo_markers(core, &path);
                let id_match = identity.is_some() && path_id.as_deref() == identity;
                let root_match =
                    !id_match && root_commit.is_some() && path_root.as_deref() == root_commit;
                if (id_match || root_match) && seen.insert(path.clone()) {
                    projects.push(path);
                }
            }
        }
    }
    projects
}

fn store_unpacked(core: &Core, meta: &PageMeta, notify_chief: bool) {
    let project = local_project_path(
        core,
        Some(&meta.agent),
        None,
        meta.project_identity.as_deref(),
        meta.root_commit.as_deref(),
    )
    .unwrap_or_default();
    let name = (!meta.agent.is_empty())
        .then(|| {
            core.names()
                .get(&meta.agent)
                .map(|named| named.name)
                .or_else(|| {
                    core.hosts()
                        .team
                        .get_any(&meta.agent)
                        .map(|foreign| foreign.name)
                })
        })
        .flatten()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| meta.name.clone());
    let index = &core.harness().page_index;
    if let Some(latest_id) = meta
        .archived_for
        .as_deref()
        .filter(|id| crate::pages::is_page_id(id))
    {
        let shown = page_index::Shown {
            id: meta.id.clone(),
            title: meta.title.clone(),
            project,
            agent: meta.agent.clone(),
            name,
            ask: meta.ask,
        };
        if let Err(error) = index.add_archived_synced(&shown, latest_id) {
            eprintln!(
                "sikemux core: synced archived page {} was not indexed: {error}",
                meta.id
            );
        }
        core.changed(What::ReadIn(
            Topic::Pages,
            None,
            Some(vec![latest_id.to_owned()]),
        ));
        return;
    }
    if index.has_page(&meta.id) {
        if !project.is_empty() {
            let _ = index.backfill_project(&meta.id, &project);
        }
        let _ = index.shown_again(&meta.id, meta.ask, true, Some(&meta.title));
    } else {
        let shown = page_index::Shown {
            id: meta.id.clone(),
            title: meta.title.clone(),
            project,
            agent: meta.agent.clone(),
            name: name.clone(),
            ask: meta.ask,
        };
        if let Err(error) = index.add(&shown) {
            eprintln!(
                "sikemux core: synced page {} was not indexed: {error}",
                meta.id
            );
        }
    }
    if let Some(share) = &meta.share {
        if index.share_of(&meta.id).ok().flatten().is_none() {
            let link = page_index::Link {
                id: share.id.clone(),
                key: share.key.clone(),
                theme: String::new(),
                told: share.told,
                access_level: share.access_level.clone(),
                org_id: share.org_id.clone(),
                project_id: share.project_id.clone(),
                server_id: share.server_id.clone(),
                app_origin: page_index::validated_app_origin(share.app_origin.as_deref()),
            };
            let _ = index.record_synced_share(&meta.id, &meta.agent, &meta.title, &link);
        }
    }
    if notify_chief && !meta.agent.is_empty() {
        let shown = crate::server::chief::LastPage {
            id: meta.id.clone(),
            title: meta.title.clone(),
            agent_id: meta.agent.clone(),
            name: if name.is_empty() {
                meta.agent.clone()
            } else {
                name
            },
        };
        crate::server::chief::page_shown(core, shown);
    }
    core.changed(What::ReadIn(
        Topic::Pages,
        None,
        Some(vec![meta.id.clone()]),
    ));
    core.harness().page_shares.wake_now(true);
}

fn pack_page_to_temp(dir: &Path, meta: &PageMeta) -> Result<NamedTempFile, String> {
    let html = crate::pages::read_html(dir, &meta.id)
        .map_err(|error| format!("could not read page {}: {error}", meta.id))?;
    if html.len() as u64 > MAX_HTML_BYTES {
        return Err(format!("page {} is too large to sync", meta.id));
    }
    let meta_bytes =
        serde_json::to_vec(meta).map_err(|error| format!("page metadata failed: {error}"))?;
    if meta_bytes.len() > MAX_META_BYTES {
        return Err("page metadata is too large".into());
    }
    let picture = fs::read(dir.join(format!("{}.jpg", meta.id)))
        .ok()
        .filter(|bytes| bytes.len() as u64 <= MAX_PICTURE_BYTES);
    let media_dir = crate::pages::media_folder(dir, &meta.id);
    let mut media_files = Vec::new();
    let mut media_total: u64 = 0;
    if media_dir.is_dir() {
        collect_media(&media_dir, &media_dir, &mut media_files, &mut media_total)?;
    }

    let temp = NamedTempFile::new().map_err(|error| format!("temp bundle failed: {error}"))?;
    {
        let mut writer = BufWriter::new(temp.as_file());
        writer
            .write_all(BUNDLE_MAGIC)
            .map_err(|error| error.to_string())?;
        write_u32(&mut writer, meta_bytes.len() as u32)?;
        writer
            .write_all(&meta_bytes)
            .map_err(|error| error.to_string())?;
        write_u64(&mut writer, html.len() as u64)?;
        writer
            .write_all(html.as_bytes())
            .map_err(|error| error.to_string())?;
        if let Some(bytes) = picture {
            write_u64(&mut writer, bytes.len() as u64)?;
            writer
                .write_all(&bytes)
                .map_err(|error| error.to_string())?;
        } else {
            write_u64(&mut writer, 0)?;
        }
        write_u32(&mut writer, media_files.len() as u32)?;
        for (rel, path, len) in media_files {
            write_u32(&mut writer, rel.len() as u32)?;
            writer
                .write_all(rel.as_bytes())
                .map_err(|error| error.to_string())?;
            write_u64(&mut writer, len)?;
            let file = File::open(&path).map_err(|error| error.to_string())?;
            let copied = io::copy(&mut file.take(len), &mut writer).map_err(|e| e.to_string())?;
            if copied != len {
                return Err("media file changed while packing page bundle".into());
            }
        }
        writer.flush().map_err(|error| error.to_string())?;
    }
    Ok(temp)
}

fn collect_media(
    root: &Path,
    current: &Path,
    out: &mut Vec<(String, PathBuf, u64)>,
    total: &mut u64,
) -> Result<(), String> {
    let entries = fs::read_dir(current).map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_media(root, &path, out, total)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        if out.len() as u32 >= MAX_MEDIA_FILES {
            return Err("page has too many media files to sync".into());
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|error| error.to_string())?
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if rel.is_empty() || rel.len() > MAX_MEDIA_PATH_BYTES {
            continue;
        }
        let len = entry.metadata().map_err(|error| error.to_string())?.len();
        *total = total.saturating_add(len);
        if *total > MAX_MEDIA_TOTAL_BYTES {
            return Err("page media exceeds sync size limit".into());
        }
        out.push((rel, path, len));
    }
    Ok(())
}

fn unpack_page_from_path(
    dir: &Path,
    bundle: &Path,
    expected_id: Option<&str>,
) -> Result<PageMeta, String> {
    let file = File::open(bundle).map_err(|error| error.to_string())?;
    let mut reader = BufReader::new(file);
    let mut magic = [0u8; 5];
    reader
        .read_exact(&mut magic)
        .map_err(|error| format!("unreadable page bundle header: {error}"))?;
    if &magic != BUNDLE_MAGIC {
        return Err("unrecognized page bundle format".into());
    }
    let meta_len = read_u32(&mut reader)? as usize;
    if meta_len == 0 || meta_len > MAX_META_BYTES {
        return Err("invalid page metadata size".into());
    }
    let mut meta_bytes = vec![0u8; meta_len];
    reader
        .read_exact(&mut meta_bytes)
        .map_err(|error| error.to_string())?;
    let meta: PageMeta = sikemux_base::json::from_slice(&meta_bytes)
        .map_err(|error| format!("bad page metadata: {error}"))?;
    if !crate::pages::is_page_id(&meta.id) {
        return Err("page bundle carries an invalid page id".into());
    }
    if let Some(expected) = expected_id {
        if meta.id != expected {
            return Err("page bundle id does not match request".into());
        }
    }

    let html_len = read_u64(&mut reader)?;
    if html_len > MAX_HTML_BYTES {
        return Err("page HTML exceeds sync limit".into());
    }
    let mut html_bytes = vec![0u8; html_len as usize];
    reader
        .read_exact(&mut html_bytes)
        .map_err(|error| error.to_string())?;
    let html = String::from_utf8(html_bytes)
        .map_err(|error| format!("page HTML is not UTF-8: {error}"))?;

    let picture_len = read_u64(&mut reader)?;
    if picture_len > MAX_PICTURE_BYTES {
        return Err("page picture exceeds sync limit".into());
    }
    let picture = if picture_len > 0 {
        let mut bytes = vec![0u8; picture_len as usize];
        reader
            .read_exact(&mut bytes)
            .map_err(|error| error.to_string())?;
        Some(bytes)
    } else {
        None
    };

    let media_count = read_u32(&mut reader)?;
    if media_count > MAX_MEDIA_FILES {
        return Err("too many media files in page bundle".into());
    }
    let stage_dir = (media_count > 0).then(|| {
        dir.join(format!(
            ".unpack-{}-{}",
            meta.id,
            uuid::Uuid::new_v4().simple()
        ))
    });
    let mut media_total: u64 = 0;
    if let Some(stage_root) = stage_dir.as_deref() {
        let read_media = (|| -> Result<(), String> {
            for _ in 0..media_count {
                let rel_len = read_u32(&mut reader)? as usize;
                if rel_len == 0 || rel_len > MAX_MEDIA_PATH_BYTES {
                    return Err("invalid media path length".into());
                }
                let mut rel_bytes = vec![0u8; rel_len];
                reader
                    .read_exact(&mut rel_bytes)
                    .map_err(|error| error.to_string())?;
                let rel_str = String::from_utf8(rel_bytes)
                    .map_err(|_| "media path is not UTF-8".to_owned())?;
                let safe_rel = crate::pages::safe_relative(&rel_str)
                    .ok_or_else(|| "unsafe media path in page bundle".to_owned())?;
                let file_len = read_u64(&mut reader)?;
                media_total = media_total.saturating_add(file_len);
                if media_total > MAX_MEDIA_TOTAL_BYTES {
                    return Err("media files exceed sync limit".into());
                }
                let dest = stage_root.join(safe_rel);
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
                }
                let mut out = File::create(&dest).map_err(|error| error.to_string())?;
                let copied = io::copy(&mut reader.by_ref().take(file_len), &mut out)
                    .map_err(|error| error.to_string())?;
                if copied != file_len {
                    return Err("truncated media file in page bundle".into());
                }
            }
            Ok(())
        })();
        if let Err(error) = read_media {
            let _ = fs::remove_dir_all(stage_root);
            return Err(error);
        }
    }

    if let Err(error) = crate::pages::write_compressed_html(dir, &meta.id, &html) {
        if let Some(stage_root) = stage_dir.as_deref() {
            let _ = fs::remove_dir_all(stage_root);
        }
        return Err(format!("could not keep synced page {}: {error}", meta.id));
    }
    let picture_file = dir.join(format!("{}.jpg", meta.id));
    if let Some(bytes) = picture {
        let _ = fs::write(picture_file, bytes);
    } else {
        let _ = fs::remove_file(picture_file);
    }
    let media_root = crate::pages::media_folder(dir, &meta.id);
    if media_root.exists() {
        let _ = fs::remove_dir_all(&media_root);
    }
    if let Some(stage_root) = stage_dir.as_deref() {
        if let Err(error) = fs::rename(stage_root, &media_root) {
            let _ = fs::remove_dir_all(stage_root);
            return Err(format!("could not place synced media: {error}"));
        }
    }

    Ok(meta)
}

fn write_u32(writer: &mut impl Write, value: u32) -> Result<(), String> {
    writer
        .write_all(&value.to_le_bytes())
        .map_err(|error| error.to_string())
}

fn write_u64(writer: &mut impl Write, value: u64) -> Result<(), String> {
    writer
        .write_all(&value.to_le_bytes())
        .map_err(|error| error.to_string())
}

fn read_u32(reader: &mut impl Read) -> Result<u32, String> {
    let mut buf = [0u8; 4];
    reader
        .read_exact(&mut buf)
        .map_err(|error| error.to_string())?;
    Ok(u32::from_le_bytes(buf))
}

fn read_u64(reader: &mut impl Read) -> Result<u64, String> {
    let mut buf = [0u8; 8];
    reader
        .read_exact(&mut buf)
        .map_err(|error| error.to_string())?;
    Ok(u64::from_le_bytes(buf))
}

#[cfg(test)]
#[path = "pages_tests.rs"]
mod tests;
