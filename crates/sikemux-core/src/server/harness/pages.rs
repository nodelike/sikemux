//! Pages an agent shows: writing one down, where it shows, and reading it back.

use super::page_index;
use super::*;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeParts;
use crate::server::share::page::{PutError, Sharing, SIGNED_OUT_PROBLEM};
pub use sikemux_calls::harness::{
    KeepPageParams, ListedPage, PageAsset, PageAssetParams, PageHtml, PageParams, PageVersion,
    PageVersions, PageVersionsParams, PagesParams, PinPageParams,
};
use sikemux_calls::harness::{PageShare, SharePageParams};
use sikemux_corekit::backoff::Backoff;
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

    fn forget_gate(&self, link_id: &str) {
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

/// Keeps the page an agent wrote, or takes one already kept by its id, and opens it in a tab on
/// the agent's desk. A chat's reply shows a card with a picture of it that brings the tab forward.
pub(crate) async fn show_page(
    core: &Arc<Core>,
    mut request: HarnessRequest,
) -> Result<Value, String> {
    let (_, dir) = pages_dir(core)?;
    let index = core.harness().page_index.clone();
    let asker = request.agent_id.clone();
    let project = crate::server::caller::project_of(core, &request);
    let ask = (asker.as_deref()).and_then(|agent_id| core.chats().get(agent_id)?.answering());
    let (page, owner_agent, should_sync) = match request.params.get("id").and_then(Value::as_str) {
        Some(id) => {
            let id = id.trim().to_owned();
            if crate::pages::is_page_id(&id) && crate::pages::page_file(&dir, &id).is_none() {
                let _ = crate::server::hosts::pages::fetch_from_linked_hosts(core, &id).await;
            }
            let fallback_agent = asker.clone().unwrap_or_default();
            blocking(move || {
                let kept = crate::pages::page_file(&dir, &id).is_some();
                if !kept {
                    return Ok(Err(format!(
                        "{id} is no page Sikemux keeps; page_list finds the kept ones"
                    )));
                }
                let is_latest = index.is_latest(&id).unwrap_or(true);
                let changed = if is_latest {
                    match crate::pages::refresh(&dir, &id) {
                        Ok(changed) => changed,
                        Err(error) => return Ok(Err(error)),
                    }
                } else {
                    false
                };
                let owner = index
                    .shown_by(&id)
                    .map(|(agent, _)| agent)
                    .unwrap_or(fallback_agent);
                let title = index
                    .shown_again(&id, ask, changed)
                    .ok()
                    .flatten()
                    .or_else(|| crate::pages::title(&dir, &id))
                    .unwrap_or_else(|| "Page".to_owned());
                Ok(Ok((crate::pages::PageRef { id, title }, owner, changed)))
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
            let mut shown = page_index::Shown {
                project: project.clone(),
                agent: owner.clone(),
                name: (asker.as_deref())
                    .and_then(|agent_id| core.names().get(agent_id))
                    .map(|named| named.name)
                    .unwrap_or_default(),
                ask,
                ..Default::default()
            };
            let page = blocking(move || {
                let page = crate::pages::publish(&dir, &path, &title);
                if let Ok(page) = &page {
                    shown.id = page.id.clone();
                    shown.title = page.title.clone();
                    if let Err(error) = index.add(&shown) {
                        eprintln!("sikemux core: page {} was not indexed: {error}", page.id);
                    }
                }
                Ok(page)
            })
            .await
            .map_err(|error| error.to_string())??;
            (page, owner, true)
        }
    };
    core.changed(What::Read(Topic::Pages));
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
            keep_picture(&kept, &page.id, picture).await;
        }
    }
    if let Some(agent_id) = asker.as_deref() {
        shown_by(core, agent_id, &page);
    }
    if should_sync {
        crate::server::hosts::pages::sync_shown(
            core,
            asker.as_deref(),
            &project,
            &page.id,
            &page.title,
            ask,
        )
        .await;
    }
    let note = match (on_desk, in_chat) {
        (true, true) if shut => PAGE_ON_SHUT_DESK,
        (true, true) => PAGE_IN_TAB,
        (true, false) => PAGE_ON_DESK,
        (false, _) => PAGE_NO_WINDOW,
    };
    let kept = format!(
        "Sikemux keeps it as page {} for a week, or a day after the call it goes with settles: page_list finds it and page_show with that id opens it again.",
        page.id
    );
    let existing_share = {
        let index = core.harness().page_index.clone();
        let id = page.id.clone();
        blocking(move || Ok(index.share_of(&id).ok().flatten()))
            .await
            .ok()
            .flatten()
            .map(|link| PageShare {
                url: crate::server::share::page::url(&link.id, &link.key),
                expires_at: 0,
                anyone: true,
                problem: None,
            })
    };
    let mut answer = json!({ "page": page, "note": format!("{note} {kept}") });
    if let (Some(shared), Some(object)) = (existing_share, answer.as_object_mut()) {
        object.insert(
            "shared".into(),
            serde_json::to_value(shared).unwrap_or_default(),
        );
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
        return blocking(move || {
            let Some(page_path) = crate::pages::page_file(&dir, &id) else {
                return Ok(Err(format!(
                    "{id} is no page Sikemux keeps; page_list finds the kept ones"
                )));
            };
            let html = crate::pages::read_file_html(&page_path)
                .map_err(|error| format!("could not read page {id}: {error}"))?;
            let (excerpt, truncated) = crate::pages::text_excerpt(&html, MAX_EXCERPT_CHARS);
            let source_path = std::fs::read_to_string(crate::pages::source_file(&dir, &id))
                .ok()
                .map(|path| path.trim().to_owned())
                .filter(|path| !path.is_empty());
            let mut meta = match index.get(&id, &open_calls).ok().flatten() {
                Some(mut page) => {
                    page.agent = crate::server::names::at_name(&page.agent);
                    let superseded =
                        page.version > 0 && page.versions > 0 && page.version < page.versions;
                    let mut value = serde_json::to_value(&page).unwrap_or_else(|_| json!({}));
                    if let Some(object) = value.as_object_mut() {
                        object.insert("superseded".into(), json!(superseded));
                    }
                    value
                }
                None => {
                    let title = crate::pages::title(&dir, &id).unwrap_or_else(|| "Page".to_owned());
                    json!({
                        "id": id,
                        "title": title,
                        "version": 1,
                        "versions": 1,
                        "latestId": id,
                        "superseded": false,
                    })
                }
            };
            if let Some(object) = meta.as_object_mut() {
                object.insert("path".into(), json!(page_path.to_string_lossy()));
                if let Some(source) = source_path {
                    object.insert("sourcePath".into(), json!(source));
                }
                object.insert("excerpt".into(), json!(excerpt));
                object.insert("truncated".into(), json!(truncated));
            }
            Ok(Ok(json!({ "page": meta })))
        })
        .await
        .map_err(|error| error.to_string())?;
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
    let pages = crate::server::hosts::pages::merge_listed(
        local_pages,
        remote_pages,
        page_index::MOST_LISTED as usize,
    );
    let pages: Vec<ListedPage> = pages
        .into_iter()
        .map(|mut page| {
            page.agent = crate::server::names::at_name(&page.agent);
            page
        })
        .collect();
    if every {
        return Ok(json!({ "pages": pages }));
    }
    Ok(json!({
        "pages": pages,
        "note": "Only this project's. allProjects: true lists every project's too, and the pages shown before Sikemux kept a list of them.",
    }))
}

/// Shares a kept page through a sealed link, or stops sharing it, for an agent's `page_share` tool.
pub(super) async fn share_page_tool(
    core: &Core,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let id = required_text(&request.params, "id")?.trim().to_owned();
    if !crate::pages::is_page_id(&id) {
        return Err("id must be a 32-character page id from page_show or page_list".into());
    }
    if request.params.get("stop").and_then(Value::as_bool) == Some(true) {
        stop_page_share(core, PageParams::new(&id))
            .await
            .map_err(|error| error.to_string())?;
        return Ok(json!({ "id": id, "stopped": true }));
    }
    let share = share_page(
        core,
        SharePageParams {
            id: id.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
        },
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(json!({
        "id": id,
        "url": share.url,
    }))
}

/// All versions in `params.id`'s `(agent, title)` group, ordered newest-first.
pub(crate) async fn page_versions(
    core: &Core,
    params: PageVersionsParams,
) -> CoreResult<PageVersions> {
    let id = params.id.trim().to_owned();
    if !crate::pages::is_page_id(&id) {
        return Err("that is not a page's id".into());
    }
    let (_, dir) = pages_dir(core)?;
    let index = core.harness().page_index.clone();
    if crate::pages::page_file(&dir, &id).is_none() && !index.has_page(&id) {
        if let Some(arc) = core.arc() {
            let _ = crate::server::hosts::pages::fetch_from_linked_hosts(&arc, &id).await;
        }
    }
    let open_calls = core.harness().questions.open_ids();
    blocking(move || {
        if let Some(found) = index.versions(&id, &open_calls).map_err(CoreError::from)? {
            return Ok(found);
        }
        if crate::pages::page_file(&dir, &id).is_some() {
            let title = crate::pages::title(&dir, &id).unwrap_or_else(|| "Page".to_owned());
            return Ok(PageVersions {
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
            });
        }
        Err("that page is gone".into())
    })
    .await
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
/// agent and its spawned workers when `agent` is set.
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
        return blocking(move || {
            index
                .list_for_agents(&team, &words, &open_calls, page_index::LIBRARY_HOLDS)
                .map_err(CoreError::from)
        })
        .await;
    }
    let project = (!params.project.trim().is_empty())
        .then(|| core.workspaces().project_of(Path::new(&params.project)));
    blocking(move || {
        index
            .list(
                &words,
                project.as_deref(),
                &open_calls,
                page_index::LIBRARY_HOLDS,
            )
            .map_err(CoreError::from)
    })
    .await
}

fn session_agents(core: &Core, lead: &str) -> Vec<String> {
    let mut team = core.names().session_team(lead);
    let mut seen: std::collections::HashSet<String> = team.iter().cloned().collect();
    let workspace_leads = core.workspaces().agent_leads();
    let foreign_leads: Vec<(String, String)> = core
        .hosts()
        .team
        .all_including_closed()
        .into_iter()
        .filter_map(|foreign| Some((foreign.agent_id, foreign.parent?)))
        .collect();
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
    blocking(move || {
        index
            .pin(&params.id, params.pinned)
            .map_err(CoreError::from)
    })
    .await?;
    core.changed(What::Read(Topic::Pages));
    Ok(())
}

// phone-compat: 0.2.0
pub(crate) async fn keep_page(core: &Core, params: KeepPageParams) -> CoreResult<()> {
    pin_page(
        core,
        PinPageParams {
            id: params.id,
            pinned: params.keep,
        },
    )
    .await
}

/// Shares a page through a public link of its own, which keeps it until sharing stops.
pub(crate) async fn share_page(core: &Core, params: SharePageParams) -> CoreResult<PageShare> {
    let (_, dir) = pages_dir(core)?;
    if crate::pages::is_page_id(&params.id) && crate::pages::page_file(&dir, &params.id).is_none() {
        if let Some(arc) = core.arc() {
            let _ = crate::server::hosts::pages::fetch_from_linked_hosts(&arc, &params.id).await;
        }
    }
    let index = core.harness().page_index.clone();
    let initial = read_shared(index.clone(), dir.clone(), params.id.clone()).await?;
    let (link, existing) = match initial.link {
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
                },
                false,
            )
        }
    };
    let gate = core.harness().page_shares.cancel_and_gate(&link.id);
    let _busy = gate.busy.lock().await;
    let (latest_id, title, prepared, seen_behind) =
        prepare_latest(index.clone(), dir.clone(), params.id.clone()).await?;
    if let Err(error) = upload_prepared(core, &dir, &latest_id, &link, &title, &prepared).await {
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
            let _ = blocking(move || index.drop_share(&link_id).map_err(CoreError::from)).await;
            core.harness().page_shares.forget_gate(&link.id);
            core.changed(What::Read(Topic::Pages));
        }
        return Err(error.into());
    }
    let (id, stored) = (params.id, link.clone());
    let still_behind = blocking(move || {
        index
            .shared(&id, &stored, seen_behind)
            .map_err(CoreError::from)
    })
    .await?;
    drop(_busy);
    if still_behind {
        core.harness().page_shares.wake_now(false);
    }
    core.changed(What::Read(Topic::Pages));
    Ok(PageShare {
        url: crate::server::share::page::url(&link.id, &link.key),
        expires_at: 0,
        anyone: true,
        problem: None,
    })
}

/// Ends a page's link. The page stays kept.
pub(crate) async fn stop_page_share(core: &Core, params: PageParams) -> CoreResult<()> {
    let _ = pages_dir(core)?;
    let index = core.harness().page_index.clone();
    let (from, id) = (index.clone(), params.id.clone());
    let link = blocking(move || from.share_of(&id).map_err(CoreError::from)).await?;
    if let Some(link) = link {
        let gate = core.harness().page_shares.cancel_and_gate(&link.id);
        let _busy = gate.busy.lock().await;
        crate::server::share::page::delete(core, &link.id).await?;
        let id = params.id.clone();
        blocking(move || index.unshared(&id).map(drop).map_err(CoreError::from)).await?;
        core.harness().page_shares.forget_gate(&link.id);
    } else {
        blocking(move || {
            index
                .unshared(&params.id)
                .map(drop)
                .map_err(CoreError::from)
        })
        .await?;
    }
    core.changed(What::Read(Topic::Pages));
    Ok(())
}

struct ToShare {
    link: Option<page_index::Link>,
}

async fn read_shared(
    index: Arc<page_index::PageIndex>,
    dir: PathBuf,
    id: String,
) -> CoreResult<ToShare> {
    if !crate::pages::is_page_id(&id) {
        return Err("that is not a page's id".into());
    }
    blocking(move || {
        if crate::pages::page_file(&dir, &id).is_none() {
            return Err("that page is gone".into());
        }
        let link = index.share_of(&id)?;
        Ok(ToShare { link })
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
    core: &Core,
    dir: &Path,
    page_id: &str,
    link: &page_index::Link,
    title: &str,
    prepared: &crate::pages::PreparedShare,
) -> Result<(), PutError> {
    let html = crate::pages::network_closed(&crate::pages::prepare(&prepared.html), &[]);
    let at = (link.id.as_str(), link.key.as_str());
    let sharing = Sharing { told: link.told };
    if prepared.assets.is_empty() {
        return crate::server::share::page::put(core, at, title, &html, sharing).await;
    }
    match crate::server::share::page::put_chunked(
        core,
        at,
        title,
        &html,
        &prepared.assets,
        Sharing { told: sharing.told },
    )
    .await
    {
        Err(PutError::DirectUnavailable) => {
            let dir = dir.to_path_buf();
            let page_id = page_id.to_owned();
            let inlined = blocking(move || {
                let raw = crate::pages::read_html(&dir, &page_id)
                    .map_err(|_| CoreError::from("that page is gone"))?;
                crate::pages::for_share(&dir, &page_id, &raw, crate::pages::MAX_SHARED_HTML_BYTES)
                    .map_err(CoreError::from)
            })
            .await
            .map_err(|error| PutError::Refused(error.message))?;
            let inlined = crate::pages::network_closed(&crate::pages::prepare(&inlined), &[]);
            crate::server::share::page::put(core, at, title, &inlined, sharing).await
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
    if core.remote().signed_in_api().is_some() {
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
        let outcome = match prepared {
            Ok(prepared) => {
                tokio::select! {
                    biased;
                    _ = cancelled.changed() => {
                        more = true;
                        continue;
                    }
                    outcome = upload_prepared(
                        core,
                        &pages_folder,
                        &page_id,
                        &share.link,
                        &share.title,
                        &prepared,
                    ) => outcome,
                }
            }
            Err(message) => Err(PutError::Refused(message)),
        };
        match outcome {
            Ok(()) => {
                let (index_sync, id, behind) = (index.clone(), link_id.clone(), share.behind);
                if matches!(
                    blocking(move || index_sync.mark_synced(&id, behind).map_err(CoreError::from))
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

/// Records the latest page `agent_id` showed so an ask about its work can link it.
fn shown_by(core: &Core, agent_id: &str, page: &crate::pages::PageRef) {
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

async fn keep_picture(dir: &Path, id: &str, picture: &str) {
    use base64::Engine as _;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(picture) else {
        return;
    };
    let path = picture_path(dir, id);
    let _ = blocking(move || Ok(std::fs::write(path, bytes))).await;
}

/// A page an agent showed with `page_show`, with the picture its card in the reply shows.
pub(crate) async fn read_page(core: &Core, params: PageParams) -> CoreResult<PageHtml> {
    if !crate::pages::is_page_id(&params.id) {
        return Err("that is not a page's id".into());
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
    let id = params.id.clone();
    let (shown, page, marked_read) = blocking(move || {
        let shown = index.shown_by(&id);
        let marked_read = index.mark_received_read(&id).unwrap_or(false);
        let page = index.get(&id, &open_calls).ok().flatten();
        Ok((shown, page, marked_read))
    })
    .await?;
    if marked_read {
        core.changed(What::Read(Topic::Pages));
    }
    crate::server::person_calls::settle_teammate_share(
        core,
        &params.id,
        sikemux_view::calls::CallResult::Heard,
    );
    let desk = desk_for(core, params.agent, shown);
    blocking(move || {
        use base64::Engine as _;
        let path = crate::pages::page_file(&dir, &params.id)
            .ok_or_else(|| CoreError::from("that page is gone"))?;
        let (html, lazy_assets) = if params.skip_html {
            (String::new(), false)
        } else if params.lazy_assets {
            let lazy = crate::pages::read_lazy_html(&dir, &params.id).map_err(CoreError::from)?;
            (lazy, true)
        } else {
            let raw = crate::pages::read_file_html(&path)
                .map_err(|_| CoreError::from("that page is gone"))?;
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
        return Err("that is not a page's id".into());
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
mod tests {
    use super::*;
    use crate::server::remote;
    use crate::server::remote_state::RemoteParts;
    use crate::server::ServerCore;
    use iroh::SecretKey;
    use std::collections::HashMap;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    #[derive(Default)]
    struct ServerState {
        stored: HashMap<String, String>,
        ended: HashMap<String, bool>,
        puts: usize,
        failing: Option<u16>,
        hold_next_put: Option<Arc<tokio::sync::Notify>>,
        put_arrived: Option<Arc<tokio::sync::Notify>>,
    }

    async fn stand_in_server(state: Arc<Mutex<ServerState>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let state = state.clone();
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    let mut first = String::new();
                    if stream.read_line(&mut first).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let mut length = 0usize;
                    loop {
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                            break;
                        }
                        let lower = line.trim().to_ascii_lowercase();
                        if lower.is_empty() {
                            break;
                        }
                        if let Some(value) = lower.strip_prefix("content-length:") {
                            length = value.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0; length];
                    if length > 0 {
                        let _ = stream.read_exact(&mut body).await;
                    }
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let link_id = path.strip_prefix("/v1/pages/").unwrap_or("").to_owned();
                    if method == "PUT" {
                        let hold = {
                            let mut s = state.locked();
                            if let Some(arrived) = s.put_arrived.take() {
                                arrived.notify_one();
                            }
                            s.hold_next_put.take()
                        };
                        if let Some(hold) = hold {
                            hold.notified().await;
                        }
                    }
                    let (status, answer) = {
                        let mut s = state.locked();
                        match method {
                            "PUT" => {
                                s.puts += 1;
                                if let Some(code) = s.failing {
                                    (
                                        code,
                                        json!({ "error": { "code": "refused", "message": format!("status {code}") } }).to_string(),
                                    )
                                } else if s.ended.get(&link_id).copied().unwrap_or(false) {
                                    (
                                        404,
                                        json!({ "error": { "code": "not_found", "message": "That share has ended." } }).to_string(),
                                    )
                                } else {
                                    s.stored
                                        .insert(link_id.clone(), String::from_utf8(body).unwrap());
                                    (
                                        200,
                                        json!({ "id": link_id, "expiresAt": 0, "views": 0 })
                                            .to_string(),
                                    )
                                }
                            }
                            "DELETE" => {
                                s.ended.insert(link_id.clone(), true);
                                s.stored.remove(&link_id);
                                (
                                    200,
                                    json!({ "id": link_id, "expiresAt": 0, "views": 0, "ended": true }).to_string(),
                                )
                            }
                            _ => (404, "{}".to_owned()),
                        }
                    };
                    let reply = format!(
                        "HTTP/1.1 {status} Answer\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                        answer.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        base
    }

    async fn wait_until(mut check: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(30), async {
            while !check() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("condition was not met in time");
    }

    fn show_request(project: &str, agent: &str, path: &Path, title: &str) -> HarnessRequest {
        HarnessRequest {
            id: "show".into(),
            project: project.into(),
            agent_id: Some(agent.into()),
            method: "page.show".into(),
            params: json!({
                "path": path.to_string_lossy(),
                "title": title,
            }),
        }
    }

    fn signed_in_core(dir: &Path, base: &str) -> Arc<Core> {
        let core = Core::new(Default::default(), Some(dir)).unwrap();
        core.remote()
            .stand_in(SecretKey::generate(), Some("user_2abc"), Vec::new());
        core.remote().set_accounts_api(base);
        core
    }

    #[tokio::test]
    async fn a_shared_page_retries_failed_uploads_without_reviving_or_reordering() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(Mutex::new(ServerState::default()));
        let base = stand_in_server(state.clone()).await;
        const LONG_BACKOFF: Backoff = Backoff {
            first: Duration::from_secs(60),
            cap: Duration::from_secs(60),
        };

        let core = signed_in_core(dir.path(), &base);
        let uploader = tokio::spawn(serve_uploads_with(
            core.clone(),
            dir.path().to_owned(),
            LONG_BACKOFF,
        ));

        let src = dir.path().join("report.html");
        std::fs::write(&src, "<p>v1</p>").unwrap();
        let shown = show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
            .await
            .unwrap();
        let v1_id = shown["page"]["id"].as_str().unwrap().to_owned();

        let shared = share_page(
            &core,
            SharePageParams {
                id: v1_id,
                lifetime_ms: 0,
                anyone: true,
                told: false,
                theme: String::new(),
            },
        )
        .await
        .unwrap();
        let link_id = shared
            .url
            .rsplit('/')
            .next()
            .unwrap()
            .split('#')
            .next()
            .unwrap()
            .to_owned();
        let v1_len = state.locked().stored[&link_id].len();

        // 1. Failing upload retries immediately when network/wake returns.
        state.locked().failing = Some(503);
        let v2_html = format!("<p>v2 {}</p>", "a".repeat(400));
        std::fs::write(&src, &v2_html).unwrap();
        show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
            .await
            .unwrap();
        wait_until(|| state.locked().puts >= 2).await;
        assert_eq!(state.locked().stored[&link_id].len(), v1_len);

        state.locked().failing = None;
        remote::network_back(&core).await;
        wait_until(|| state.locked().stored[&link_id].len() > v1_len + 400).await;
        let v2_len = state.locked().stored[&link_id].len();

        // 2. Two versions close together end with the newest stored, never the older one over it.
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        {
            let mut s = state.locked();
            s.put_arrived = Some(arrived.clone());
            s.hold_next_put = Some(release.clone());
        }
        std::fs::write(&src, format!("<p>v3 {}</p>", "b".repeat(800))).unwrap();
        show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
            .await
            .unwrap();
        arrived.notified().await;
        std::fs::write(&src, format!("<p>v4 {}</p>", "c".repeat(1600))).unwrap();
        show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
            .await
            .unwrap();
        release.notify_one();
        wait_until(|| state.locked().stored[&link_id].len() > v2_len + 1200).await;
        let v4_len = state.locked().stored[&link_id].len();

        // 3. Permanent refusal (413) stops retrying and shows in library(); signed-out (401)
        // stops retrying until sign-in comes back.
        state.locked().failing = Some(413);
        std::fs::write(&src, format!("<p>v5 {}</p>", "d".repeat(2000))).unwrap();
        show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
            .await
            .unwrap();
        wait_until(|| {
            core.harness()
                .page_index
                .list(&[], Some("/proj"), &HashSet::new(), 10)
                .ok()
                .and_then(|pages| pages.into_iter().next()?.shared?.problem)
                .is_some()
        })
        .await;
        let listed = library(
            &core,
            PagesParams {
                project: "/proj".into(),
                words: String::new(),
                agent: None,
            },
        )
        .await
        .unwrap();
        let problem = listed[0].shared.as_ref().unwrap().problem.as_deref();
        assert!(problem.is_some_and(|p| p.contains("25 MiB")), "{problem:?}");
        let puts = state.locked().puts;
        remote::network_back(&core).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(state.locked().puts, puts, "permanent 413 must not retry");
        assert_eq!(state.locked().stored[&link_id].len(), v4_len);

        state.locked().failing = Some(401);
        std::fs::write(&src, format!("<p>v6 {}</p>", "e".repeat(2400))).unwrap();
        show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
            .await
            .unwrap();
        wait_until(|| {
            core.harness()
                .page_index
                .list(&[], Some("/proj"), &HashSet::new(), 10)
                .ok()
                .and_then(|pages| pages.into_iter().next()?.shared?.problem)
                .as_deref()
                == Some(SIGNED_OUT_PROBLEM)
        })
        .await;
        let puts = state.locked().puts;
        remote::network_back(&core).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            state.locked().puts,
            puts,
            "signed-out refusal waits for sign-in"
        );
        state.locked().failing = None;
        signed_in(&core);
        wait_until(|| state.locked().stored[&link_id].len() > v4_len + 800).await;
        let v6_len = state.locked().stored[&link_id].len();

        // 4. Surviving a core restart: a behind version left on disk uploads when a new core starts.
        uploader.abort();
        std::fs::write(&src, format!("<p>v7 {}</p>", "f".repeat(3000))).unwrap();
        let shown_v7 = show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
            .await
            .unwrap();
        let v7_id = shown_v7["page"]["id"].as_str().unwrap().to_owned();
        drop(core);

        let restarted = signed_in_core(dir.path(), &base);
        let uploader = tokio::spawn(serve_uploads_with(
            restarted.clone(),
            dir.path().to_owned(),
            LONG_BACKOFF,
        ));
        wait_until(|| state.locked().stored[&link_id].len() > v6_len + 600).await;

        // 5. Stopping a share while an upload waits drops it and never revives it.
        let puts = state.locked().puts;
        state.locked().failing = Some(503);
        std::fs::write(&src, format!("<p>v8 {}</p>", "g".repeat(3400))).unwrap();
        show_page(&restarted, show_request("/proj", "agent-1", &src, "Report"))
            .await
            .unwrap();
        wait_until(|| state.locked().puts > puts).await;
        stop_page_share(&restarted, PageParams::new(&v7_id))
            .await
            .unwrap();
        // An upload the stop cut off may still reach the server.
        tokio::time::sleep(Duration::from_millis(60)).await;
        let puts = state.locked().puts;
        state.locked().failing = None;
        remote::network_back(&restarted).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            state.locked().puts,
            puts,
            "stopped share must never upload again"
        );
        assert!(!state.locked().stored.contains_key(&link_id));
        uploader.abort();
    }

    #[tokio::test]
    async fn library_returns_kept_worker_pages_through_canonicalized_project_path() {
        let dir = tempfile::tempdir().unwrap();
        let real_project = dir.path().join("real-proj");
        std::fs::create_dir_all(&real_project).unwrap();
        #[cfg(unix)]
        let query_project = {
            let link = dir.path().join("link-proj");
            std::os::unix::fs::symlink(&real_project, &link).unwrap();
            link
        };
        #[cfg(not(unix))]
        let query_project = real_project.clone();

        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let src = dir.path().join("dreaming.html");
        std::fs::write(&src, "<p>Dreaming in the Playbook</p>").unwrap();

        let req = show_request(
            &real_project.to_string_lossy(),
            "agent-hayasaka",
            &src,
            "Dreaming in the Playbook: three directions",
        );
        let shown = show_page(&core, req).await.unwrap();
        let page_id = shown["page"]["id"].as_str().unwrap().to_owned();

        let listed = library(
            &core,
            PagesParams {
                project: query_project.to_string_lossy().into_owned(),
                words: String::new(),
                agent: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, page_id);
        assert!(matches!(
            listed[0].life,
            sikemux_calls::harness::PageLife::Goes { .. }
        ));
    }

    #[tokio::test]
    async fn lazy_page_streams_media_chunks_beyond_standalone_cap_and_rejects_traversal() {
        use base64::Engine as _;

        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();

        let video_len = 11 * 1024 * 1024;
        let mut video = vec![0u8; video_len];
        for (i, byte) in video.iter_mut().enumerate() {
            *byte = (i % 251) as u8;
        }
        std::fs::write(project.join("reel.mp4"), &video).unwrap();
        let src = project.join("showcase.html");
        std::fs::write(&src, "<video src=\"reel.mp4\" controls></video>").unwrap();

        let shown = show_page(
            &core,
            show_request(&project.to_string_lossy(), "agent-1", &src, "Showcase"),
        )
        .await
        .unwrap();
        let page_id = shown["page"]["id"].as_str().unwrap().to_owned();

        // Standalone (0.2.0 store clients) still rejects >10 MiB media.
        let standalone_err = read_page(
            &core,
            PageParams::new(&page_id).standalone().without_picture(),
        )
        .await
        .err()
        .expect("standalone must enforce 10 MiB cap");
        assert!(standalone_err.to_string().contains("10 MiB"));

        // Lazy mode returns immediately with relative media reference intact.
        let lazy = read_page(
            &core,
            PageParams::new(&page_id).lazy_assets().without_picture(),
        )
        .await
        .unwrap();
        assert!(lazy.lazy_assets);
        assert!(lazy.html.contains(&format!("{page_id}/0-reel.mp4")));
        assert!(!lazy.html.contains(";base64,"));

        // Stream chunks across offset boundaries and verify clamping + EOF.
        let chunk0 = read_page_asset(
            &core,
            PageAssetParams {
                id: page_id.clone(),
                asset: "0-reel.mp4".into(),
                offset: 0,
                length: Some(4 * 1024 * 1024),
            },
        )
        .await
        .unwrap();
        let decoded0 = base64::engine::general_purpose::STANDARD
            .decode(&chunk0.bytes_b64)
            .unwrap();
        assert_eq!(decoded0.len(), 1024 * 1024);
        assert_eq!(decoded0, video[..1024 * 1024]);
        assert_eq!(chunk0.total_size, video_len as u64);
        assert_eq!(chunk0.content_type, "video/mp4");

        let tail_offset = (video_len - 128) as u64;
        let tail = read_page_asset(
            &core,
            PageAssetParams {
                id: page_id.clone(),
                asset: "0-reel.mp4".into(),
                offset: tail_offset,
                length: Some(1024),
            },
        )
        .await
        .unwrap();
        let decoded_tail = base64::engine::general_purpose::STANDARD
            .decode(&tail.bytes_b64)
            .unwrap();
        assert_eq!(decoded_tail, video[tail_offset as usize..]);
        assert_eq!(tail.etag, chunk0.etag);

        let eof = read_page_asset(
            &core,
            PageAssetParams {
                id: page_id.clone(),
                asset: "0-reel.mp4".into(),
                offset: video_len as u64,
                length: Some(64),
            },
        )
        .await
        .unwrap();
        assert!(eof.bytes_b64.is_empty());

        // Path traversal is rejected.
        assert!(read_page_asset(
            &core,
            PageAssetParams {
                id: page_id.clone(),
                asset: "../etc/passwd".into(),
                offset: 0,
                length: Some(64),
            },
        )
        .await
        .is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn page_show_quiet_allows_chief_and_person_chats_on_worker_turns_but_keeps_workers_and_headless_quiet(
    ) {
        use crate::server::access::Peer;
        use crate::server::connection::ClientConn;
        use crate::server::names::{Starting, Worker};
        use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
        use crate::server::workspace_state::WorkspaceParts;
        use sikemux_chat::server::chat::{Origin as ChatOrigin, Whose};
        use sikemux_wire::protocol::{
            ChatLaunch, ChatStart, FrameKind, PermissionMode, ServerMessage, WindowAnswer,
            WindowCall,
        };
        use std::collections::HashSet;

        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let project_dir = dir.path().join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        let project =
            crate::server::workspace::add_project(&core, AddProjectParams::at(project_dir.clone()))
                .await
                .unwrap();
        let project_path = project.path.to_string_lossy().into_owned();
        let src = project_dir.join("review.md");
        std::fs::write(&src, "# Review\n\nFindings.\n").unwrap();

        let (window, mut frames) = ClientConn::inside(&core, Peer::App);
        let window_id = window.id;
        core.window().register(window);

        let spawn_chat = |agent_id: &str| {
            let launch = ChatLaunch {
                agent_id: agent_id.into(),
                provider: "claude".into(),
                cwd: project_dir.clone(),
                program: "/bin/false".into(),
                args: Vec::new(),
                env: Default::default(),
                mcp_servers: Vec::new(),
                resume_id: None,
                permission_mode: PermissionMode::Auto,
                model: None,
                model_provider: None,
                effort: None,
                account: None,
                fallbacks: Vec::new(),
            };
            let running = core
                .chats()
                .insert(&core, launch, ChatOrigin::default(), None)
                .unwrap();
            running.chat.mark_ready(ChatStart {
                session_id: format!("ses-{agent_id}"),
                capabilities: json!({}),
                setup: json!({}),
            });
            running
        };

        let chief = spawn_chat("agent-chief");
        core.workspaces()
            .set_chief(&project.id, "agent-chief", 1)
            .unwrap();
        core.names().name_chief("agent-chief", &project_path);
        chief
            .chat
            .record_prompt(None, "Review the strategy", &[], &[], Whose::PERSON);
        chief.chat.start_prompted();
        chief
            .chat
            .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
        chief
            .chat
            .emit(sikemux_fold::ChatEventKind::TurnCompleted, json!({}));
        chief.chat.record_prompt(
            None,
            "How turns of agents you started ended: @Yagami finished.",
            &[],
            &[],
            Whose::NOT_PERSON,
        );
        chief.chat.start_prompted();
        chief
            .chat
            .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
        assert!(chief.chat.feed.person_said().is_empty());

        let top_level = spawn_chat("agent-top");
        core.names().give(
            Starting {
                agent_id: "agent-top",
                project: project_path.clone(),
                provider: Some("claude"),
                resume_id: None,
            },
            HashSet::new(),
        );
        top_level
            .chat
            .record_prompt(None, "Analyze competitors", &[], &[], Whose::PERSON);
        top_level.chat.start_prompted();
        top_level
            .chat
            .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
        top_level
            .chat
            .emit(sikemux_fold::ChatEventKind::TurnCompleted, json!({}));
        top_level.chat.record_prompt(
            None,
            "How turns of agents you started ended: @Worker finished.",
            &[],
            &[],
            Whose::NOT_PERSON,
        );
        top_level.chat.start_prompted();
        top_level
            .chat
            .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
        assert!(top_level.chat.feed.person_said().is_empty());

        let worker = spawn_chat("agent-worker");
        core.names()
            .hire(
                Worker {
                    agent_id: "agent-worker",
                    lead: "agent-chief",
                    project: Some(project_path.clone()),
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                HashSet::new(),
            )
            .unwrap();
        worker.chat.record_prompt(
            None,
            "<agent-message from=\"@Chief\">Draft review</agent-message>",
            &[],
            &[],
            Whose::NOT_PERSON,
        );
        worker.chat.start_prompted();
        worker
            .chat
            .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));

        let headless = spawn_chat("agent-trigger");
        core.names().give(
            Starting {
                agent_id: "agent-trigger",
                project: project_path.clone(),
                provider: Some("claude"),
                resume_id: None,
            },
            HashSet::new(),
        );
        headless
            .chat
            .record_prompt(None, "Scheduled nightly check", &[], &[], Whose::NOT_PERSON);
        headless.chat.start_prompted();
        headless
            .chat
            .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));

        let responder = {
            let core = core.clone();
            tokio::spawn(async move {
                let mut seen = Vec::new();
                while let Some(frame) = frames.recv().await {
                    if frame.get(4) != Some(&(FrameKind::Control as u8)) {
                        continue;
                    }
                    let Ok(ServerMessage::WindowCall { call_id, call }) =
                        serde_json::from_slice(&frame[5..])
                    else {
                        continue;
                    };
                    if let WindowCall::Harness { request } = call {
                        let agent = request["agentId"].as_str().unwrap_or_default().to_owned();
                        let quiet = request["params"]["quiet"].as_bool().unwrap();
                        let person_turn = request["params"]["personTurn"].as_bool().unwrap();
                        seen.push((agent, quiet, person_turn));
                        core.window().answer(
                            window_id,
                            call_id,
                            WindowAnswer::Value {
                                value: json!({ "shut": quiet }),
                            },
                        );
                        if seen.len() == 4 {
                            break;
                        }
                    }
                }
                seen
            })
        };

        let chief_res = show_page(
            &core,
            show_request(&project_path, "agent-chief", &src, "Chief Review"),
        )
        .await
        .unwrap();
        let top_res = show_page(
            &core,
            show_request(&project_path, "agent-top", &src, "Top Review"),
        )
        .await
        .unwrap();
        let worker_res = show_page(
            &core,
            show_request(&project_path, "agent-worker", &src, "Worker Draft"),
        )
        .await
        .unwrap();
        let trigger_res = show_page(
            &core,
            show_request(&project_path, "agent-trigger", &src, "Nightly Check"),
        )
        .await
        .unwrap();

        let forwarded = responder.await.unwrap();
        assert_eq!(
            forwarded,
            vec![
                ("agent-chief".to_owned(), false, false),
                ("agent-top".to_owned(), false, false),
                ("agent-worker".to_owned(), true, false),
                ("agent-trigger".to_owned(), true, false),
            ]
        );
        assert!(chief_res["note"].as_str().unwrap().contains(PAGE_IN_TAB));
        assert!(top_res["note"].as_str().unwrap().contains(PAGE_IN_TAB));
        assert!(worker_res["note"]
            .as_str()
            .unwrap()
            .contains(PAGE_ON_SHUT_DESK));
        assert!(trigger_res["note"]
            .as_str()
            .unwrap()
            .contains(PAGE_ON_SHUT_DESK));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn superseded_snapshot_is_immutable_and_supports_versions_readback_and_chat_context() {
        use sikemux_chat::server::chat::mentions;
        use sikemux_view::chat::ARTIFACT_URI;
        use sikemux_wire::protocol::ChatContext;

        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let src = dir.path().join("spec.html");

        std::fs::write(
            &src,
            "<style>body{color:red}</style><h1>Spec</h1><p>first draft alpha &amp; baseline</p>",
        )
        .unwrap();
        let v1_id = show_page(&core, show_request("/proj", "agent-1", &src, "Spec"))
            .await
            .unwrap()["page"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        std::fs::write(&src, "<h1>Spec</h1><p>second draft beta</p>").unwrap();
        let v2_id = show_page(&core, show_request("/proj", "agent-1", &src, "Spec"))
            .await
            .unwrap()["page"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        std::fs::write(&src, "<h1>Spec</h1><p>third draft gamma</p>").unwrap();
        let v3_id = show_page(&core, show_request("/proj", "agent-1", &src, "Spec"))
            .await
            .unwrap()["page"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Mutate the source file on disk and reopen superseded v1 by id: v1 must stay immutable.
        std::fs::write(&src, "<h1>Spec</h1><p>mutated after v3</p>").unwrap();
        let reopen_v1 = HarnessRequest {
            id: "reopen".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({ "id": v1_id }),
        };
        let reopened = show_page(&core, reopen_v1).await.unwrap();
        assert_eq!(reopened["page"]["id"].as_str(), Some(v1_id.as_str()));

        let read_v1 = read_page(&core, PageParams::new(&v1_id)).await.unwrap();
        assert!(read_v1.html.contains("first draft alpha"));
        assert!(!read_v1.html.contains("mutated after v3"));
        let v1_meta = read_v1.page.expect("indexed v1 metadata");
        assert_eq!(v1_meta.version, 1);
        assert_eq!(v1_meta.versions, 3);
        assert_eq!(v1_meta.latest_id, v3_id);

        // pageVersions Call returns full group newest-first.
        let versions = page_versions(&core, PageVersionsParams { id: v1_id.clone() })
            .await
            .unwrap();
        assert_eq!(versions.latest_id, v3_id);
        let ids: Vec<(&str, u64, bool)> = versions
            .versions
            .iter()
            .map(|entry| (entry.id.as_str(), entry.version, entry.is_latest))
            .collect();
        assert_eq!(
            ids,
            vec![
                (v3_id.as_str(), 3, true),
                (v2_id.as_str(), 2, false),
                (v1_id.as_str(), 1, false),
            ]
        );

        // page_list(id) lets an agent read back a specific older snapshot's metadata + excerpt.
        let inspect_req = HarnessRequest {
            id: "inspect".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.list".into(),
            params: json!({ "id": v1_id }),
        };
        let inspected = list_pages(&core, &inspect_req).await.unwrap();
        let page_obj = &inspected["page"];
        assert_eq!(page_obj["id"].as_str(), Some(v1_id.as_str()));
        assert_eq!(page_obj["version"].as_u64(), Some(1));
        assert_eq!(page_obj["versions"].as_u64(), Some(3));
        assert_eq!(page_obj["latestId"].as_str(), Some(v3_id.as_str()));
        assert_eq!(page_obj["superseded"].as_bool(), Some(true));
        assert_eq!(page_obj["truncated"].as_bool(), Some(false));
        let excerpt = page_obj["excerpt"].as_str().unwrap();
        assert!(
            excerpt.contains("first draft alpha & baseline"),
            "{excerpt}"
        );
        assert!(!excerpt.contains("color:red"), "{excerpt}");
        assert_eq!(
            page_obj["sourcePath"].as_str(),
            Some(src.to_string_lossy().as_ref())
        );

        // promptChat artifact context carries version + superseded warning (idempotently).
        let mut old_ctx = vec![ChatContext {
            uri: format!("{ARTIFACT_URI}{v1_id}"),
            title: "Spec".into(),
            text: format!("Written over the artifact \"Spec\" (page id {v1_id})."),
        }];
        mentions::fill(&core, "agent-1", &mut old_ctx);
        let enriched = old_ctx[0].text.clone();
        assert!(enriched.contains("v1 of 3"), "{enriched}");
        assert!(enriched.contains("superseded"), "{enriched}");
        assert!(enriched.contains(&v3_id), "{enriched}");
        assert!(enriched.contains("page_list"), "{enriched}");
        mentions::fill(&core, "agent-1", &mut old_ctx);
        assert_eq!(old_ctx[0].text, enriched, "enrichment must be idempotent");

        let mut latest_ctx = vec![ChatContext {
            uri: format!("{ARTIFACT_URI}{v3_id}"),
            title: "Spec".into(),
            text: format!("Written over the artifact \"Spec\" (page id {v3_id})."),
        }];
        mentions::fill(&core, "agent-1", &mut latest_ctx);
        assert!(latest_ctx[0].text.contains("v3 of 3 (latest)"));
        assert!(!latest_ctx[0].text.contains("superseded"));
    }
}
