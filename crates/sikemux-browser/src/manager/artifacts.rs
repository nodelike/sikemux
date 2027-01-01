use std::collections::HashSet;
use std::path::{Path, PathBuf};

use sikemux_process::sync::Locked;
use url::Url;

use super::{validate_agent_id, validate_url, ArtifactOpen, ArtifactOutcome, BrowserManager};
use crate::host::{BrowserResult, Error};
use crate::{address, local_files, ProfileStore, Tab, TabProfile};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SameDocRefresh {
    Navigate,
    ReloadFromOrigin,
}

impl BrowserManager {
    /// A loopback address a tab can load `path` from.
    pub fn local_file_url(&self, path: &Path) -> Result<String, String> {
        self.local_page_url(path, None, None)
    }

    /// Like [`Self::local_file_url`], serving `media`'s files under its name beside `path`, and
    /// what else the page asks for from `written_in`, the folder its agent wrote it in.
    pub fn local_page_url(
        &self,
        path: &Path,
        media: Option<&Path>,
        written_in: Option<&Path>,
    ) -> Result<String, String> {
        if self.local_files.full() {
            self.release_unused_files();
        }
        self.local_files.page_url(path, media, written_in)
    }

    pub(crate) fn temporary_page(
        &self,
        name: &str,
        html: String,
        written_in: Option<&Path>,
    ) -> Result<local_files::TemporaryPage, String> {
        self.local_files
            .temporary_html(name, html.into_bytes(), written_in)
    }

    pub fn active_local_files(&self) -> HashSet<PathBuf> {
        self.local_files.active_paths()
    }

    /// The file on this computer `url` serves, when it serves one.
    pub fn file_of(&self, url: &str) -> Option<PathBuf> {
        self.local_files.path_of(url)
    }

    /// Reloads tab `tab_id` from origin when loaded, or navigates when `url` differs from the
    /// tab's recorded URL or the live view drifted. Updates `TabPage::url` even for unloaded tabs.
    pub fn reload_tab_at(&self, agent_id: &str, tab_id: &str, url: Option<&str>) {
        let valid_url = url.filter(|candidate| Url::parse(candidate).is_ok());
        let update = {
            let mut agents = self.agents.locked();
            let Some(agent) = agents.get_mut(agent_id) else {
                return;
            };
            let Some(page) = agent.strip.pages.get_mut(tab_id) else {
                return;
            };
            let url_changed = match valid_url {
                Some(next_url) if page.url != next_url => {
                    page.url = next_url.to_owned();
                    if let Some(file) = self.local_files.path_of(next_url) {
                        page.artifact_file = Some(file);
                    }
                    true
                }
                _ => false,
            };
            let target_url = page.url.clone();
            let view = agent.views.get(tab_id).cloned();
            (view, url_changed, target_url)
        };
        let (view, url_changed, target_url) = update;
        let refresh = if url_changed {
            SameDocRefresh::Navigate
        } else {
            SameDocRefresh::ReloadFromOrigin
        };
        #[cfg(test)]
        self.recorded_refreshes
            .locked()
            .push((tab_id.to_owned(), refresh, target_url.clone()));
        if let Some(view) = view {
            match refresh {
                SameDocRefresh::Navigate => view.navigate(&target_url),
                SameDocRefresh::ReloadFromOrigin => view.reload_from_origin_at(&target_url),
            }
        }
        if url_changed {
            self.release_unused_files();
            self.announce();
        }
    }

    /// Loads tab `tab_id`'s page again, when it is loaded; an unloaded one loads afresh anyway.
    pub fn reload_tab(&self, agent_id: &str, tab_id: &str) {
        self.reload_tab_at(agent_id, tab_id, None);
    }

    /// Whether `url` is a page an agent showed the person with page_show, which other tools leave be.
    pub fn shows_page(&self, url: &str) -> bool {
        (self.local_files.path_of(url))
            .is_some_and(|path| sikemux_pages::page_id_of(&path).is_some())
    }

    pub fn is_artifact_page(&self, page: &crate::TabPage) -> bool {
        page.preview
            || page.artifact_group.is_some()
            || page.artifact_file.is_some()
            || self.shows_page(&page.url)
    }

    pub fn allow_history_swipe_for_page(&self, page: &crate::TabPage) -> bool {
        !self.is_artifact_page(page)
    }

    pub fn is_artifact_tab(&self, agent_id: &str, tab_id: &str) -> bool {
        self.page(agent_id, tab_id)
            .is_some_and(|page| self.is_artifact_page(&page))
    }

    pub(super) fn release_unused_files(&self) {
        let urls: Vec<String> = self
            .agents
            .locked()
            .values()
            .flat_map(|agent| agent.strip.pages.values().map(|page| page.url.clone()))
            .collect();
        self.local_files.keep_only(&urls);
    }

    /// The page `input` opens: a web address, a search, or a local file served to the tab.
    pub(crate) fn page_url(&self, input: &str) -> BrowserResult<String> {
        match address::resolve(input) {
            address::Address::Local(path) => self.local_file_url(&path).map_err(Error::Other),
            address::Address::Url(url) | address::Address::Search(url) => Ok(url),
        }
    }

    pub(crate) fn page_url_within(
        &self,
        input: &str,
        allowed_roots: &[PathBuf],
    ) -> BrowserResult<String> {
        match address::resolve(input) {
            address::Address::Local(path) => {
                if self.local_files.full() {
                    self.release_unused_files();
                }
                self.local_files
                    .page_url_within(&path, Some(allowed_roots), None, None)
                    .map_err(Error::Other)
            }
            address::Address::Url(url) | address::Address::Search(url) => Ok(url),
        }
    }

    pub fn close_unpinned_artifacts(&self, agent_id: &str) -> BrowserResult<usize> {
        validate_agent_id(agent_id)?;
        let to_close: Vec<String> = self
            .agents
            .locked()
            .get(agent_id)
            .map(|agent| {
                agent
                    .strip
                    .order
                    .iter()
                    .filter(|id| {
                        agent
                            .strip
                            .pages
                            .get(*id)
                            .is_some_and(|page| !page.pinned && self.is_artifact_page(page))
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut closed = 0;
        for id in to_close {
            if self.close_tab(agent_id, &id).is_ok() {
                closed += 1;
            }
        }
        Ok(closed)
    }

    pub async fn open_artifact(
        &self,
        agent_id: &str,
        req: ArtifactOpen<'_>,
    ) -> BrowserResult<ArtifactOutcome> {
        validate_agent_id(agent_id)?;
        validate_url(req.url)?;
        let file = self.local_files.path_of(req.url);

        enum Action {
            UpdateInPlace {
                tab_id: String,
                view: Option<Tab>,
                same_doc: bool,
                url_changed: bool,
                user_agent: String,
                store: ProfileStore,
            },
            CreateNew,
            Skipped,
        }

        let action = {
            let mut agents = self.agents.locked();
            let agent = agents.get_mut(agent_id);
            match agent {
                None => {
                    if req.update_existing_only {
                        Action::Skipped
                    } else {
                        Action::CreateNew
                    }
                }
                Some(agent) => {
                    let exact_tab = agent.strip.order.iter().find(|id| {
                        agent.strip.pages.get(*id).is_some_and(|page| {
                            page.url == req.url
                                || (file.is_some()
                                    && (self.local_files.path_of(&page.url) == file
                                        || page.artifact_file == file))
                        })
                    });
                    let preserved = |id: &String| req.preserve_tab_id == Some(id.as_str());
                    let group_tab = req
                        .group
                        .as_ref()
                        .and_then(|group| agent.strip.tab_for_artifact_group(group))
                        .filter(|id| !preserved(id));

                    let named_tab = req
                        .into_tab
                        .filter(|id| agent.strip.pages.contains_key(*id))
                        .map(str::to_owned);

                    let target = if let Some(id) = exact_tab {
                        Some((id.clone(), true))
                    } else if let Some(id) = named_tab {
                        Some((id, false))
                    } else if let Some(id) = group_tab.filter(|_| !req.pin) {
                        Some((id, false))
                    } else if req.update_existing_only {
                        None
                    } else if !req.pin && req.reuse_preview {
                        agent
                            .strip
                            .preview_tab()
                            .filter(|id| !preserved(id))
                            .map(|id| (id, false))
                    } else {
                        None
                    };

                    match target {
                        None if req.update_existing_only => Action::Skipped,
                        None => Action::CreateNew,
                        Some((tab_id, same_doc)) => {
                            let mut store = ProfileStore::Default;
                            let mut url_changed = false;
                            if let Some(page) = agent.strip.pages.get_mut(&tab_id) {
                                store = page.profile_store;
                                url_changed = page.url != req.url;
                                page.url = req.url.to_owned();
                                if file.is_some() {
                                    page.artifact_file = file.clone();
                                }
                                if !req.title.is_empty() {
                                    page.title = req.title.to_owned();
                                }
                                if req.group.is_some() {
                                    page.artifact_group = req.group.clone();
                                }
                                if req.pin {
                                    page.pinned = true;
                                    page.preview = false;
                                    agent.strip.kept.insert(tab_id.clone());
                                }
                                if !same_doc {
                                    page.favicon = None;
                                    page.can_go_back = false;
                                    page.can_go_forward = false;
                                    if agent.views.contains_key(&tab_id) {
                                        page.loading = true;
                                        page.document_ready = false;
                                    }
                                    agent.scroll_y.remove(&tab_id);
                                }
                            }
                            if req.front && !req.update_existing_only {
                                agent.strip.activate(&tab_id);
                            }
                            let user_agent = agent
                                .viewports
                                .get(&tab_id)
                                .and_then(|fixed| fixed.user_agent())
                                .unwrap_or_else(crate::user_agent)
                                .to_owned();
                            let view = if same_doc {
                                agent.views.get(&tab_id).cloned()
                            } else {
                                agent.applied.remove(&tab_id);
                                agent.views.remove(&tab_id)
                            };
                            Action::UpdateInPlace {
                                tab_id,
                                view,
                                same_doc,
                                url_changed,
                                user_agent,
                                store,
                            }
                        }
                    }
                }
            }
        };

        match action {
            Action::Skipped => Ok(ArtifactOutcome::Skipped),
            Action::UpdateInPlace {
                tab_id,
                view,
                same_doc,
                url_changed,
                user_agent,
                store,
            } => {
                if same_doc {
                    let refresh = if url_changed {
                        SameDocRefresh::Navigate
                    } else {
                        SameDocRefresh::ReloadFromOrigin
                    };
                    #[cfg(test)]
                    self.recorded_refreshes.locked().push((
                        tab_id.clone(),
                        refresh,
                        req.url.to_owned(),
                    ));
                    if let Some(view) = view {
                        match refresh {
                            SameDocRefresh::Navigate => view.navigate(req.url),
                            SameDocRefresh::ReloadFromOrigin => view.reload_from_origin_at(req.url),
                        }
                    }
                } else if let Some(view) = view {
                    view.close();
                    let parsed =
                        Url::parse(req.url).map_err(|_| Error::BadArg("invalid browser url"))?;
                    let fresh =
                        self.create_view(agent_id, &tab_id, parsed, &user_agent, None, store)?;
                    let mut agents = self.agents.locked();
                    if let Some(agent) = agents
                        .get_mut(agent_id)
                        .filter(|agent| agent.strip.pages.contains_key(&tab_id))
                    {
                        agent.strip.unloaded.remove(&tab_id);
                        agent.views.insert(tab_id.clone(), fresh);
                    } else {
                        fresh.close();
                    }
                }
                self.release_unused_files();
                self.relayout(agent_id);
                self.announce();
                Ok(ArtifactOutcome::Shown {
                    tab_id,
                    replaced: true,
                })
            }
            Action::CreateNew => {
                let (tab_id, _) = self.add_tab_in_profile(
                    agent_id,
                    req.url,
                    None,
                    None,
                    req.front,
                    !req.front,
                    TabProfile::default(),
                )?;
                {
                    let mut agents = self.agents.locked();
                    if let Some(agent) = agents.get_mut(agent_id) {
                        if let Some(page) = agent.strip.pages.get_mut(&tab_id) {
                            if !req.title.is_empty() {
                                page.title = req.title.to_owned();
                            }
                            page.artifact_group = req.group;
                            page.artifact_file = file;
                            page.preview = !req.pin;
                            page.pinned = req.pin;
                        }
                        if req.pin {
                            agent.strip.kept.insert(tab_id.clone());
                        }
                    }
                }
                self.relayout(agent_id);
                self.announce();
                if req.front {
                    self.until_desk_answers(agent_id).await;
                }
                Ok(ArtifactOutcome::Shown {
                    tab_id,
                    replaced: false,
                })
            }
        }
    }
}
