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
use sikemux_calls::harness::ListedPage;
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
}

/// Pushes a page just shown here to the team's lead host and the project's home host, if any.
pub(crate) async fn sync_shown(
    core: &Arc<Core>,
    agent_id: Option<&str>,
    project: &str,
    id: &str,
    title: &str,
    ask_num: Option<u64>,
) {
    if core.remote().links().is_empty() || !crate::pages::is_page_id(id) {
        return;
    }
    let targets = sync_targets(core, agent_id, project);
    if targets.is_empty() {
        return;
    }
    let Some(data_dir) = core.config().data_dir.clone() else {
        return;
    };
    let dir = data_dir.join(crate::pages::FOLDER);
    let core_pack = core.clone();
    let agent = agent_id.unwrap_or_default().to_owned();
    let project = project.to_owned();
    let id_owned = id.to_owned();
    let title_owned = title.to_owned();
    let packed = blocking(move || {
        let meta = build_meta(
            &core_pack,
            &id_owned,
            &title_owned,
            &agent,
            &project,
            ask_num,
        );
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
        return Err("that is not a page's id".into());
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
        let meta = unpack_page_from_path(&dir, body.path(), Some(&expected))
            .map_err(crate::server::CoreError::from)?;
        store_unpacked(&core_store, &meta, true);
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
        return Err(Refusal::from("that is not a page's id"));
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
            return Err(crate::server::CoreError::from("that page is gone"));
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
        .remote()
        .links()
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
    let links = core.remote().links();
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

    let worker_hosts: HashSet<String> = if let Some(project_path) = project {
        core.hosts()
            .team
            .all_including_closed()
            .into_iter()
            .filter(|foreign| foreign.project == project_path)
            .map(|foreign| foreign.host)
            .collect()
    } else {
        HashSet::new()
    };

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
        let is_worker_host = worker_hosts.contains(&link.id);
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
            agent_id.map(str::to_owned)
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
    found
}

/// Answers a linked host's `ListPages` ask from this host's page index.
pub(super) async fn list_here(core: &Arc<Core>, params: ListPagesParams) -> Answer {
    if core.config().data_dir.is_none() {
        return Ok(json!([]));
    }
    let core_list = core.clone();
    let pages = blocking(move || {
        let project = if params.all_projects {
            None
        } else {
            let resolved = local_project_path(
                &core_list,
                None,
                params.lead_agent_id.as_deref(),
                params.identity.as_deref(),
                params.root_commit.as_deref(),
            );
            let Some(project) = resolved else {
                return Ok(Vec::new());
            };
            Some(project)
        };
        let open_calls = core_list.harness().questions.open_ids();
        let limit = params.limit.clamp(1, page_index::MOST_LISTED);
        core_list
            .harness()
            .page_index
            .list(&params.words, project.as_deref(), &open_calls, limit)
            .map_err(crate::server::CoreError::from)
    })
    .await
    .map_err(|error| error.to_string())?;
    serde_json::to_value(pages).map_err(|error| error.to_string())
}

/// Merges local and remote page lists, deduplicating by id and by `(agent, title)` version group.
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
                    *existing = page.clone();
                } else {
                    existing.versions = existing.versions.max(page.versions);
                    existing.version = existing.version.max(page.version);
                    if existing.latest_id.is_empty() {
                        existing.latest_id = page.latest_id.clone();
                    }
                    existing.pinned |= page.pinned;
                }
            })
            .or_insert((false, page));
    }
    let mut by_group: HashMap<(String, String), (bool, ListedPage)> = HashMap::new();
    for (is_local, page) in by_id.into_values() {
        let agent_key = if !page.agent_id.is_empty() {
            page.agent_id.clone()
        } else {
            page.agent.clone()
        };
        let key = (agent_key, page.title.clone());
        match by_group.get_mut(&key) {
            Some((existing_local, existing)) => {
                let versions = existing.versions.max(page.versions);
                let pinned = existing.pinned || page.pinned;
                let replace = page.shown_at > existing.shown_at
                    || (page.shown_at == existing.shown_at && is_local && !*existing_local);
                if replace {
                    *existing = page;
                    *existing_local = is_local;
                }
                existing.versions = versions;
                existing.version = versions;
                existing.latest_id = existing.id.clone();
                existing.pinned = pinned;
            }
            None => {
                by_group.insert(key, (is_local, page));
            }
        }
    }
    let mut merged: Vec<ListedPage> = by_group.into_values().map(|(_, page)| page).collect();
    merged.sort_by_key(|page| (!page.pinned, Reverse(page.shown_at)));
    merged.truncate(limit);
    merged
}

fn sync_targets(core: &Core, agent_id: Option<&str>, project: &str) -> Vec<String> {
    let mut targets = HashSet::new();
    if let Some(host) = agent_id.and_then(|agent| route::lead_host(core, agent)) {
        targets.insert(host);
    }
    if !project.is_empty() {
        if let Some(info) = core
            .workspaces()
            .projects()
            .into_iter()
            .find(|info| core.workspaces().project_of(&info.path) == project)
        {
            if let Some(home) = core.hosts().copies.home_of(core, &info) {
                targets.insert(home.host);
            }
        }
    }
    targets
        .into_iter()
        .filter(|host| core.remote().link(host).is_some())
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
    PageMeta {
        id: id.to_owned(),
        title: title.to_owned(),
        agent: agent.to_owned(),
        name,
        project_identity,
        root_commit,
        ask: ask_num,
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
                return Some(foreign.project);
            }
        }
        if let Some(named) = core.names().get(candidate) {
            if !named.project.is_empty() {
                return Some(named.project);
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
    if index.has_page(&meta.id) {
        let _ = index.shown_again(&meta.id, meta.ask, true);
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
    core.changed(What::Read(Topic::Pages));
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
    let meta: PageMeta = serde_json::from_slice(&meta_bytes)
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

    crate::pages::write_compressed_html(dir, &meta.id, &html)
        .map_err(|error| format!("could not keep synced page {}: {error}", meta.id))?;
    if let Some(bytes) = picture {
        let _ = fs::write(dir.join(format!("{}.jpg", meta.id)), bytes);
    }

    let media_count = read_u32(&mut reader)?;
    if media_count > MAX_MEDIA_FILES {
        return Err("too many media files in page bundle".into());
    }
    let mut media_total: u64 = 0;
    let media_root = crate::pages::media_folder(dir, &meta.id);
    for _ in 0..media_count {
        let rel_len = read_u32(&mut reader)? as usize;
        if rel_len == 0 || rel_len > MAX_MEDIA_PATH_BYTES {
            return Err("invalid media path length".into());
        }
        let mut rel_bytes = vec![0u8; rel_len];
        reader
            .read_exact(&mut rel_bytes)
            .map_err(|error| error.to_string())?;
        let rel_str =
            String::from_utf8(rel_bytes).map_err(|_| "media path is not UTF-8".to_owned())?;
        let safe_rel = crate::pages::safe_relative(&rel_str)
            .ok_or_else(|| "unsafe media path in page bundle".to_owned())?;
        let file_len = read_u64(&mut reader)?;
        media_total = media_total.saturating_add(file_len);
        if media_total > MAX_MEDIA_TOTAL_BYTES {
            return Err("media files exceed sync limit".into());
        }
        let dest = media_root.join(safe_rel);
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
mod tests {
    use super::*;
    use crate::cli::protocol::HarnessRequest;
    use crate::server::harness::pages::{library, read_page};
    use crate::server::hosts::team::{Foreign, Role};
    use crate::server::hosts::{adopt, LINK_ALPN};
    use crate::server::names::Adopted;
    use crate::server::remote::StoredLink;
    use crate::server::ServerCore;
    use sikemux_calls::harness::{PageParams, PagesParams};
    use sikemux_calls::remote::AdmittedBy;
    use sikemux_wire::protocol::AgentStatus;

    fn foreign(
        agent_id: &str,
        host: &str,
        name: &str,
        project: &str,
        role: Role,
        parent: Option<&str>,
    ) -> Foreign {
        Foreign {
            agent_id: agent_id.into(),
            host: host.into(),
            name: name.into(),
            cli: "claude".into(),
            project: project.into(),
            parent: parent.map(str::to_owned),
            role,
            status: AgentStatus::Working,
            said: None,
            active_at: None,
            last_heard: None,
            repo: None,
            landed: None,
            landed_head: None,
            branch: None,
            pending: None,
        }
    }

    fn remote_core(dir: &Path, secret: &iroh::SecretKey) -> Arc<Core> {
        use sikemux_process::sync::Locked;
        let core = Core::new(Default::default(), Some(dir)).expect("core");
        {
            let mut inner = core.remote().inner.locked();
            inner.direct_only = true;
            inner.secret = Some(secret.clone());
            inner.stored.owner = Some("user_2test".into());
            inner.stored.enabled = true;
        }
        core
    }

    async fn link_cores(
        a_dir: &Path,
        a_name: &str,
        b_dir: &Path,
        b_name: &str,
    ) -> (
        Arc<Core>,
        Arc<Core>,
        iroh::Endpoint,
        iroh::Endpoint,
        String,
        String,
    ) {
        let ep_a = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .alpns(vec![LINK_ALPN.to_vec()])
            .bind()
            .await
            .expect("endpoint a");
        let ep_b = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .alpns(vec![LINK_ALPN.to_vec()])
            .bind()
            .await
            .expect("endpoint b");
        let a = remote_core(a_dir, ep_a.secret_key());
        let b = remote_core(b_dir, ep_b.secret_key());
        let id_a = ep_a.id().to_string();
        let id_b = ep_b.id().to_string();
        a.remote()
            .add_link(
                StoredLink {
                    id: id_b.clone(),
                    name: b_name.into(),
                    platform: "macos".into(),
                    kind: None,
                    addresses: Vec::new(),
                    linked_at: 0,
                    last_seen: None,
                },
                AdmittedBy::Ticket,
            )
            .expect("link b on a");
        b.remote()
            .add_link(
                StoredLink {
                    id: id_a.clone(),
                    name: a_name.into(),
                    platform: "macos".into(),
                    kind: None,
                    addresses: Vec::new(),
                    linked_at: 0,
                    last_seen: None,
                },
                AdmittedBy::Ticket,
            )
            .expect("link a on b");
        assert!(a.remote().link(&id_b).is_some());
        assert!(b.remote().link(&id_a).is_some());

        let addr_a = ep_a.addr();
        let accept = tokio::spawn({
            let ep_a = ep_a.clone();
            async move {
                ep_a.accept()
                    .await
                    .expect("incoming")
                    .await
                    .expect("conn a")
            }
        });
        let conn_b = ep_b.connect(addr_a, LINK_ALPN).await.expect("conn b");
        let conn_a = accept.await.expect("join accept");
        adopt(&a, &id_b, conn_a);
        adopt(&b, &id_a, conn_b);
        (a, b, ep_a, ep_b, id_a, id_b)
    }

    async fn call_harness(core: &Arc<Core>, request: HarnessRequest) -> Result<Value, String> {
        match request.method.as_str() {
            "page.show" => crate::server::harness::pages::show_page(core, request).await,
            "page.list" => crate::server::harness::pages::list_pages(core, &request).await,
            other => Err(format!("unexpected test harness method {other}")),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_host_page_sync_list_open_and_ask() {
        let throne_data = tempfile::tempdir().unwrap();
        let temple_data = tempfile::tempdir().unwrap();
        let throne_proj_dir = tempfile::tempdir().unwrap();
        let temple_proj_dir = tempfile::tempdir().unwrap();

        let (throne, temple, _ep_a, _ep_b, throne_host, temple_host) =
            link_cores(throne_data.path(), "throne", temple_data.path(), "temple").await;

        let throne_project_info = crate::server::workspace::add_project(
            &throne,
            <crate::server::workspace::AddProjectParams as crate::server::workspace::AddProjectParamsExt>::at(
                throne_proj_dir.path().to_owned(),
            ),
        )
        .await
        .expect("throne project");
        let throne_proj = throne.workspaces().project_of(&throne_project_info.path);
        let chief_draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "id": "agent-chief",
            "provider": "claude",
            "project": throne_project_info.id,
            "cwd": throne_project_info.path,
            "title": "Chief",
            "permissionMode": "auto",
        }))
        .expect("chief draft");
        throne
            .workspaces()
            .put_agent_draft(chief_draft)
            .expect("chief agent");
        let temple_proj = temple.workspaces().project_of(temple_proj_dir.path());

        throne.names().adopt(
            Adopted {
                agent_id: "agent-chief",
                name: "Chief",
                project: throne_proj.clone(),
                parent: None,
                provider: "antigravity",
                reports: false,
                task: None,
            },
            ["agent-chief".to_owned()].into(),
        );
        throne.hosts().team.add(foreign(
            "agent-okkotsu",
            &temple_host,
            "Okkotsu",
            &throne_proj,
            Role::Worker,
            Some("agent-chief"),
        ));

        temple.hosts().team.add(foreign(
            "agent-chief",
            &throne_host,
            "Chief",
            &temple_proj,
            Role::Lead,
            None,
        ));
        temple.names().adopt(
            Adopted {
                agent_id: "agent-chief",
                name: "Chief",
                project: temple_proj.clone(),
                parent: None,
                provider: "antigravity",
                reports: true,
                task: None,
            },
            ["agent-okkotsu".to_owned()].into(),
        );
        temple.names().adopt(
            Adopted {
                agent_id: "agent-okkotsu",
                name: "Okkotsu",
                project: temple_proj.clone(),
                parent: Some("agent-chief"),
                provider: "antigravity",
                reports: true,
                task: None,
            },
            ["agent-okkotsu".to_owned()].into(),
        );

        // 1. Remote worker @Okkotsu on temple publishes an HTML artifact with a local PNG asset.
        let png: [u8; 67] = [
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42,
        ];
        fs::write(temple_proj_dir.path().join("dot.png"), png).unwrap();
        let worker_html = temple_proj_dir.path().join("mockup.html");
        fs::write(
            &worker_html,
            "<!doctype html><html><body><h1>Temple Mockup</h1><img src=\"dot.png\"></body></html>",
        )
        .unwrap();

        let shown = call_harness(
            &temple,
            HarnessRequest {
                id: "t1".into(),
                project: temple_proj.clone(),
                agent_id: Some("agent-okkotsu".into()),
                method: "page.show".into(),
                params: json!({
                    "path": worker_html.to_string_lossy(),
                    "title": "Temple Mockup",
                }),
            },
        )
        .await
        .expect("worker page_show on temple");
        let worker_page_id = shown["page"]["id"].as_str().expect("page id").to_owned();

        // Lead on throne immediately sees the synced page in page_list, page_show(id:),
        // ask(page:), read_page, and session library.
        let listed = call_harness(
            &throne,
            HarnessRequest {
                id: "l1".into(),
                project: throne_proj.clone(),
                agent_id: Some("agent-chief".into()),
                method: "page.list".into(),
                params: json!({}),
            },
        )
        .await
        .expect("chief page_list on throne");
        let pages = listed["pages"].as_array().expect("pages array");
        assert!(
            pages.iter().any(|p| p["id"] == worker_page_id),
            "lead page_list missing remote worker page: {pages:?}"
        );

        let reopened = call_harness(
            &throne,
            HarnessRequest {
                id: "l2".into(),
                project: throne_proj.clone(),
                agent_id: Some("agent-chief".into()),
                method: "page.show".into(),
                params: json!({ "id": worker_page_id }),
            },
        )
        .await
        .expect("chief page_show(id:) on throne");
        assert_eq!(reopened["page"]["id"], worker_page_id);

        let asked = crate::server::questions::ask(
            &throne,
            &HarnessRequest {
                id: "l3".into(),
                project: throne_proj.clone(),
                agent_id: Some("agent-chief".into()),
                method: "agent.ask".into(),
                params: json!({
                    "question": "Pick a layout from the mockup?",
                    "page": worker_page_id,
                }),
            },
        )
        .await
        .expect("chief ask(page:) on throne");
        let note = asked["note"].as_str().unwrap_or_default();
        assert!(
            !note.contains("leaves off"),
            "ask dropped remote page: {note}"
        );
        let call_id = asked["questionId"].as_str().expect("question id");
        crate::server::questions::settle(&throne);
        let open_q = crate::server::person_calls::shown(&throne)
            .into_iter()
            .find(|q| q.id == call_id)
            .expect("open question");
        assert_eq!(
            open_q.page.as_ref().map(|p| p.id.as_str()),
            Some(worker_page_id.as_str())
        );

        let read = read_page(&throne, PageParams::new(&worker_page_id))
            .await
            .expect("read synced page on throne");
        assert!(read.html.contains("Temple Mockup"));
        assert!(
            read.html.contains("data:image/png;base64,"),
            "inlined asset missing after cross-host sync"
        );

        let session_lib = library(
            &throne,
            PagesParams {
                project: String::new(),
                agent: Some("agent-chief".into()),
                words: String::new(),
            },
        )
        .await
        .expect("chief session library");
        assert!(
            session_lib.iter().any(|p| p.id == worker_page_id),
            "session library missing foreign worker page"
        );

        // 2. Prior page created on throne is visible to @Okkotsu on temple via page_list
        //    and fetched transparently on demand via page_show(id:).
        let chief_html = throne_proj_dir.path().join("brief.html");
        fs::write(
            &chief_html,
            "<!doctype html><html><body><h1>Chief Brief</h1></body></html>",
        )
        .unwrap();
        let chief_shown = call_harness(
            &throne,
            HarnessRequest {
                id: "l4".into(),
                project: throne_proj.clone(),
                agent_id: Some("agent-chief".into()),
                method: "page.show".into(),
                params: json!({
                    "path": chief_html.to_string_lossy(),
                    "title": "Chief Brief",
                }),
            },
        )
        .await
        .expect("chief page_show on throne");
        let chief_page_id = chief_shown["page"]["id"].as_str().expect("id").to_owned();
        assert!(
            crate::pages::page_file(
                &temple_data.path().join(crate::pages::FOLDER),
                &chief_page_id
            )
            .is_none(),
            "temple should not already have chief's page before pull"
        );

        let worker_list = call_harness(
            &temple,
            HarnessRequest {
                id: "t2".into(),
                project: temple_proj.clone(),
                agent_id: Some("agent-okkotsu".into()),
                method: "page.list".into(),
                params: json!({}),
            },
        )
        .await
        .expect("worker page_list on temple");
        let worker_pages = worker_list["pages"].as_array().expect("pages array");
        assert!(
            worker_pages.iter().any(|p| p["id"] == chief_page_id),
            "remote worker page_list missing lead host project page: {worker_pages:?}"
        );

        let pulled_open = call_harness(
            &temple,
            HarnessRequest {
                id: "t3".into(),
                project: temple_proj.clone(),
                agent_id: Some("agent-okkotsu".into()),
                method: "page.show".into(),
                params: json!({ "id": chief_page_id }),
            },
        )
        .await
        .expect("worker page_show(id:) fetches chief page on demand");
        assert_eq!(pulled_open["page"]["id"], chief_page_id);
        let temple_read = read_page(&temple, PageParams::new(&chief_page_id))
            .await
            .expect("read pulled page on temple");
        assert!(temple_read.html.contains("Chief Brief"));

        // 3. On-demand ask(page:) pull when a page only exists on the remote host (e.g. missed push).
        let unpushed_html = temple_proj_dir.path().join("late.html");
        fs::write(
            &unpushed_html,
            "<!doctype html><html><body><h1>Late Page</h1></body></html>",
        )
        .unwrap();
        let late_ref = crate::pages::publish(
            &temple_data.path().join(crate::pages::FOLDER),
            &unpushed_html,
            "Late Page",
        )
        .expect("local publish on temple");
        temple
            .harness()
            .page_index
            .add(&page_index::Shown {
                id: late_ref.id.clone(),
                title: late_ref.title.clone(),
                project: temple_proj.clone(),
                agent: "agent-okkotsu".into(),
                name: "Okkotsu".into(),
                ask: None,
            })
            .expect("index late page");
        assert!(crate::pages::page_file(
            &throne_data.path().join(crate::pages::FOLDER),
            &late_ref.id
        )
        .is_none());
        let asked_late = crate::server::questions::ask(
            &throne,
            &HarnessRequest {
                id: "l5".into(),
                project: throne_proj.clone(),
                agent_id: Some("agent-chief".into()),
                method: "agent.ask".into(),
                params: json!({
                    "question": "Review late artifact?",
                    "page": late_ref.id,
                }),
            },
        )
        .await
        .expect("chief ask(page:) pulls missing page on demand");
        assert!(
            !asked_late["note"]
                .as_str()
                .unwrap_or_default()
                .contains("leaves off"),
            "ask failed to pull missing page: {asked_late:?}"
        );
        let late_call_id = asked_late["questionId"].as_str().expect("late question id");
        crate::server::questions::settle(&throne);
        let late_q = crate::server::person_calls::shown(&throne)
            .into_iter()
            .find(|q| q.id == late_call_id)
            .expect("late open question");
        assert_eq!(
            late_q.page.as_ref().map(|p| p.id.as_str()),
            Some(late_ref.id.as_str())
        );
    }
}
