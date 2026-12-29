use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;
use url::Url;

use super::{
    page, validate_url, BrowserManager, RetainedStagedUpload, StagedFilesGuard, TabPage,
    UploadOffer, HELD_DOWNLOAD_LIFETIME, LOAD_SETTLE, MAX_RETAINED_STAGED_UPLOADS_PER_TAB,
    STAGED_UPLOAD_TTL,
};
#[cfg(target_os = "macos")]
use crate::downloads::quarantine;
use crate::downloads::{download_file_name, unique_download_path};
use crate::host::{BrowserResult, Error};
use crate::{
    address, documents, downloads, history, BrowserDownload, DownloadState, PageDialog, TabStall,
};

impl BrowserManager {
    pub(crate) fn nav_seq(&self, tab_id: &str) -> u64 {
        self.tabs
            .locked()
            .get(tab_id)
            .map_or(0, |facts| facts.nav_seq)
    }

    pub(crate) fn load_seq(&self, tab_id: &str) -> u64 {
        self.tabs
            .locked()
            .get(tab_id)
            .map_or(0, |facts| facts.load_seq)
    }

    /// Where a file a page in `tab_id` saves waits, or None to refuse it.
    pub(crate) fn download_started(
        &self,
        agent_id: &str,
        tab_id: &str,
        url: &str,
        suggested: &Path,
    ) -> Option<PathBuf> {
        let parsed = Url::parse(url).ok()?;
        let folder = self.held_downloads_dir()?;
        let path = unique_download_path(&folder, &download_file_name(&parsed, suggested));
        self.downloads
            .locked()
            .insert((tab_id.to_owned(), url.to_owned()), path.clone());
        self.note_download(agent_id, tab_id, url, &path, DownloadState::Started, true);
        Some(path)
    }

    pub(crate) fn download_finished(&self, agent_id: &str, tab_id: &str, url: &str, saved: bool) {
        let path = self
            .downloads
            .locked()
            .remove(&(tab_id.to_owned(), url.to_owned()))
            .unwrap_or_default();
        #[cfg(target_os = "macos")]
        if saved {
            quarantine(&path);
        }
        let state = if saved {
            DownloadState::Finished
        } else {
            DownloadState::Failed
        };
        self.note_download(agent_id, tab_id, url, &path, state, true);
    }

    pub(crate) fn note_download(
        &self,
        agent_id: &str,
        tab_id: &str,
        url: &str,
        path: &Path,
        state: DownloadState,
        notify_host: bool,
    ) {
        let bytes = (state == DownloadState::Finished)
            .then(|| std::fs::metadata(path).ok().map(|meta| meta.len()))
            .flatten();
        let display_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        let download = BrowserDownload {
            agent_id: display_desk,
            tab_id: tab_id.to_owned(),
            url: url.to_owned(),
            path: path.to_string_lossy().into_owned(),
            state,
        };
        if let Some(agent) = self.agents.locked().get_mut(agent_id) {
            agent.downloads.note(&download, bytes);
        }
        self.downloads_moved.notify_all();
        if notify_host {
            self.host().downloaded(&download);
        }
    }

    /// The number the agent's next download will get, to find later which
    /// downloads an action started.
    pub fn download_mark(&self, agent_id: &str) -> u64 {
        self.agents
            .locked()
            .get(agent_id)
            .map_or(0, |agent| agent.downloads.mark())
    }

    pub fn downloads_since(&self, agent_id: &str, mark: u64) -> Vec<downloads::SavedFile> {
        self.agents
            .locked()
            .get(agent_id)
            .map(|agent| agent.downloads.since(mark))
            .unwrap_or_default()
    }

    /// [`Self::downloads_since`] once none of them is still going, or once `limit` is up.
    pub fn settled_downloads_since(
        &self,
        agent_id: &str,
        mark: u64,
        limit: Duration,
    ) -> Vec<downloads::SavedFile> {
        let deadline = Instant::now() + limit;
        let mut agents = self.agents.locked();
        loop {
            let files = agents
                .get(agent_id)
                .map(|agent| agent.downloads.since(mark))
                .unwrap_or_default();
            let left = deadline.saturating_duration_since(Instant::now());
            let going = files
                .iter()
                .any(|file| file.state == DownloadState::Started);
            if !going || left.is_zero() {
                return files;
            }
            agents = match self.downloads_moved.wait_timeout(agents, left) {
                Ok((agents, _)) => agents,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }

    pub fn recent_downloads(&self, agent_id: &str) -> Vec<downloads::SavedFile> {
        self.downloads_since(agent_id, 0)
    }

    /// Where pages' downloads wait until the person keeps them, so a page can never
    /// drop a file into Downloads by itself. Files left there go after a week.
    pub(crate) fn held_downloads_dir(&self) -> Option<PathBuf> {
        let folder = self.host().cache_dir()?.join("desk-downloads");
        std::fs::create_dir_all(&folder).ok()?;
        let now = std::time::SystemTime::now();
        for entry in std::fs::read_dir(&folder).ok()?.flatten() {
            let stale = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|modified| {
                    now.duration_since(modified)
                        .is_ok_and(|age| age > HELD_DOWNLOAD_LIFETIME)
                });
            if stale {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Some(folder)
    }

    pub fn dialog(&self, tab_id: &str) -> Option<PageDialog> {
        self.tabs.locked().get(tab_id)?.dialog.clone()
    }

    pub async fn answer_dialog(
        &self,
        agent_id: &str,
        tab_id: &str,
        accept: bool,
        text: Option<String>,
    ) -> BrowserResult<()> {
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        crate::native::answer_dialog(&view, tab_id, accept, text)
            .await
            .map_err(Error::Other)
    }

    pub async fn answer_auth(
        &self,
        agent_id: &str,
        tab_id: &str,
        credentials: Option<(String, String)>,
    ) -> BrowserResult<()> {
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        crate::native::answer_auth(&view, tab_id, credentials)
            .await
            .map_err(Error::Other)
    }

    pub(crate) async fn wait_for_dialog(&self, tab_id: &str) -> PageDialog {
        loop {
            let notified = self.dialog_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(dialog) = self.dialog(tab_id) {
                return dialog;
            }
            notified.await;
        }
    }

    /// Files for the tab's file choosers, answered in place of the person
    /// until [`Self::withdraw_upload`]. Every chooser one click opens gets
    /// them, since a page that opens its own on top of the input's would
    /// otherwise have the input's files dropped for an empty answer.
    pub fn offer_upload(&self, tab_id: &str, paths: Vec<PathBuf>) {
        self.tabs
            .locked()
            .entry(tab_id.to_owned())
            .or_default()
            .upload = Some(UploadOffer {
            paths,
            taken: false,
            cross_origin_frame: false,
        });
    }

    /// Whether no chooser has taken the offered files yet.
    pub fn upload_pending(&self, tab_id: &str) -> bool {
        self.tabs
            .locked()
            .get(tab_id)
            .and_then(|facts| facts.upload.as_ref())
            .is_some_and(|offer| !offer.taken)
    }

    /// Whether a chooser opened inside a cross-origin frame took the offered files.
    pub fn upload_cross_origin(&self, tab_id: &str) -> bool {
        self.tabs
            .locked()
            .get(tab_id)
            .and_then(|facts| facts.upload.as_ref())
            .is_some_and(|offer| offer.taken && offer.cross_origin_frame)
    }

    /// `None` when nothing is offered.
    pub fn take_upload(&self, tab_id: &str, cross_origin_frame: bool) -> Option<Vec<PathBuf>> {
        let mut tabs = self.tabs.locked();
        let offer = tabs.get_mut(tab_id)?.upload.as_mut()?;
        offer.taken = true;
        offer.cross_origin_frame |= cross_origin_frame;
        Some(offer.paths.clone())
    }

    pub fn withdraw_upload(&self, tab_id: &str) {
        if let Some(facts) = self.tabs.locked().get_mut(tab_id) {
            facts.upload = None;
        }
    }

    pub(crate) fn retain_staged_upload(
        &self,
        agent_id: &str,
        tab_id: &str,
        files: StagedFilesGuard,
        load_seq: u64,
    ) {
        self.retain_staged_upload_for(agent_id, tab_id, files, load_seq, STAGED_UPLOAD_TTL);
    }

    // WebKit opens chosen files lazily when page JS or a form reads them, so staged Vault
    // files stay on disk until the tab navigates away, closes, or the TTL expires.
    pub(crate) fn retain_staged_upload_for(
        &self,
        agent_id: &str,
        tab_id: &str,
        files: StagedFilesGuard,
        load_seq: u64,
        ttl: Duration,
    ) {
        if files.is_empty() {
            return;
        }
        let tab_alive = self
            .agents
            .locked()
            .get(agent_id)
            .is_some_and(|agent| agent.strip.pages.contains_key(tab_id));
        if !tab_alive {
            return;
        }
        let (batch_id, evicted) = {
            let mut tabs = self.tabs.locked();
            let facts = tabs.entry(tab_id.to_owned()).or_default();
            let id = facts.next_staged_upload.wrapping_add(1);
            facts.next_staged_upload = id;
            facts.staged_uploads.push(RetainedStagedUpload {
                id,
                load_seq,
                _files: files,
            });
            let mut evicted = Vec::new();
            while facts.staged_uploads.len() > MAX_RETAINED_STAGED_UPLOADS_PER_TAB {
                evicted.push(facts.staged_uploads.remove(0));
            }
            (id, evicted)
        };
        drop(evicted);
        let weak = self.me.clone();
        let tab_id = tab_id.to_owned();
        crate::try_spawn(async move {
            tokio::time::sleep(ttl).await;
            let Some(manager) = weak.upgrade() else {
                return;
            };
            manager.release_staged_upload(&tab_id, batch_id);
        });
    }

    pub(crate) fn release_staged_upload(&self, tab_id: &str, batch_id: u64) {
        let removed = {
            let mut tabs = self.tabs.locked();
            let Some(facts) = tabs.get_mut(tab_id) else {
                return;
            };
            facts
                .staged_uploads
                .iter()
                .position(|batch| batch.id == batch_id)
                .map(|index| facts.staged_uploads.remove(index))
        };
        drop(removed);
    }

    pub(crate) fn note_tab_load(&self, tab_id: &str, started: bool) {
        let expired = {
            let mut tabs = self.tabs.locked();
            let facts = tabs.entry(tab_id.to_owned()).or_default();
            if started {
                facts.load_seq = facts.load_seq.wrapping_add(1);
                Vec::new()
            } else {
                let current_seq = facts.load_seq;
                let mut kept = Vec::with_capacity(facts.staged_uploads.len());
                let mut expired = Vec::new();
                for batch in facts.staged_uploads.drain(..) {
                    if batch.load_seq == current_seq {
                        kept.push(batch);
                    } else {
                        expired.push(batch);
                    }
                }
                facts.staged_uploads = kept;
                expired
            }
        };
        drop(expired);
    }

    pub(crate) fn clear_staged_uploads(&self, tab_id: &str) {
        let cleared = {
            let mut tabs = self.tabs.locked();
            tabs.get_mut(tab_id)
                .map(|facts| std::mem::take(&mut facts.staged_uploads))
                .unwrap_or_default()
        };
        drop(cleared);
    }

    /// The tab's top-level loads, oldest first; with `since_current`, only
    /// the one that produced the page on screen and any tried after it.
    pub fn documents(&self, tab_id: &str, since_current: bool) -> Vec<documents::DocumentLoad> {
        self.tabs
            .locked()
            .get(tab_id)
            .map(|facts| facts.documents.loads(since_current))
            .unwrap_or_default()
    }

    /// Set once WebKit has seen the tab's page stop answering or crash, and
    /// cleared when it answers again or starts a new load. A hung page is only
    /// noticed a few seconds after input reaches it; `input::probe_responsiveness`
    /// sends some.
    pub fn stalled(&self, tab_id: &str) -> Option<TabStall> {
        self.tabs.locked().get(tab_id)?.stall
    }

    pub fn note_page(&self, agent_id: &str, tab_id: &str, update: impl FnOnce(&mut TabPage)) {
        let (changed, loading, shown) = {
            let mut agents = self.agents.locked();
            match agents
                .get_mut(agent_id)
                .and_then(|agent| agent.strip.pages.get_mut(tab_id))
            {
                Some(page) => {
                    let before = page.clone();
                    update(page);
                    let loading = (before.loading != page.loading).then_some(page.loading);
                    let visited = !page.loading && (loading.is_some() || before.url != page.url);
                    let shown = (*page != before && !page.loading).then(|| (page.clone(), visited));
                    (*page != before, loading, shown)
                }
                None => (false, None, None),
            }
        };
        if changed {
            self.announce();
        }
        if let Some((page, visited)) = shown {
            self.history.note(
                self.host().state_dir().as_deref(),
                &page.url,
                &page.title,
                page.favicon.as_deref(),
                visited,
            );
        }
        let layout_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        match loading {
            Some(true) => {
                self.load_changed.notify_waiters();
                self.relayout(&layout_desk);
            }
            Some(false) => {
                self.load_changed.notify_waiters();
                self.settle(agent_id, tab_id);
            }
            None => {}
        }
    }

    pub(crate) fn settle(&self, agent_id: &str, tab_id: &str) {
        let mark = self.next_mark.fetch_add(1, Ordering::AcqRel);
        match self.agents.locked().get_mut(agent_id) {
            Some(agent) => {
                agent.strip.settle(tab_id, mark);
                agent.strip.revealing.remove(tab_id);
            }
            None => return,
        }
        let layout_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        self.relayout(&layout_desk);
        let Some(manager) = self.me.upgrade() else {
            return;
        };
        let (agent_id, tab_id) = (agent_id.to_owned(), tab_id.to_owned());
        crate::spawn(async move {
            tokio::time::sleep(LOAD_SETTLE).await;
            let released = manager
                .agents
                .locked()
                .get_mut(&agent_id)
                .is_some_and(|agent| agent.strip.release_settled(&tab_id, mark));
            if released {
                let desk = manager
                    .display_desk(&tab_id)
                    .unwrap_or_else(|| agent_id.clone());
                manager.relayout(&desk);
            }
        });
    }

    /// Opens `input` in the agent's tab and returns the address it went to.
    pub fn navigate(&self, agent_id: &str, input: &str) -> BrowserResult<String> {
        let (tab_id, _) = self.active_view(agent_id)?;
        self.navigate_tab(agent_id, &tab_id, input)
    }

    pub fn navigate_tab(&self, agent_id: &str, tab_id: &str, input: &str) -> BrowserResult<String> {
        let url = self.page_url(input)?;
        validate_url(&url)?;
        let parsed = Url::parse(&url).map_err(|_| Error::BadArg("invalid browser url"))?;
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        let within_page = self
            .page(agent_id, tab_id)
            .is_some_and(|page| crate::address::same_document(&page.url, &url));
        let is_page = self.shows_page(&url);
        view.navigate(parsed.as_str());
        self.note_page(agent_id, tab_id, |page| {
            page.url = url.clone();
            if !within_page {
                page.loading = true;
                page.document_ready = false;
            }
            if !is_page {
                page.artifact_file = None;
                page.artifact_group = None;
                page.preview = false;
            }
        });
        Ok(url)
    }

    /// Opens what the person typed in the address bar, and remembers it as typed.
    pub fn navigate_typed(&self, agent_id: &str, input: &str) -> BrowserResult<()> {
        let opened = self.navigate(agent_id, input)?;
        if let Ok((tab_id, _)) = self.active_view(agent_id) {
            self.keep(agent_id, &tab_id);
        }
        self.note_typed(input, &opened);
        Ok(())
    }

    /// Opens what the person typed in a new tab, for a desk with no tab to go to.
    pub async fn open_typed(&self, agent_id: &str, input: &str) -> BrowserResult<()> {
        let tab_id = if input.is_empty() {
            self.open_tab(agent_id, None).await?
        } else {
            let opened = self.page_url(input)?;
            let tab_id = self.open_tab(agent_id, Some(input)).await?;
            self.note_typed(input, &opened);
            tab_id
        };
        self.keep(agent_id, &tab_id);
        Ok(())
    }

    pub(super) fn note_typed(&self, input: &str, opened: &str) {
        if !matches!(address::resolve(input), address::Address::Local(_)) {
            self.history
                .note_typed(self.host().state_dir().as_deref(), opened);
        }
    }

    pub fn suggest(&self, query: &str) -> history::AddressSuggestions {
        self.history
            .suggest(self.host().state_dir().as_deref(), query)
    }

    pub fn reload(&self, agent_id: &str) -> BrowserResult<()> {
        let (tab_id, _) = self.active_view(agent_id)?;
        self.reload_tab_by_id(agent_id, &tab_id)
    }

    pub fn reload_tab_by_id(&self, agent_id: &str, tab_id: &str) -> BrowserResult<()> {
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        view.reload();
        Ok(())
    }

    pub fn history(&self, agent_id: &str, delta: i32) -> BrowserResult<()> {
        let (tab_id, _) = self.active_view(agent_id)?;
        self.history_tab(agent_id, &tab_id, delta)
    }

    /// Finds `query` on the tab's page, marking every place and moving by `step`.
    /// Returns `Ok(None)` when `token` is older than a search or clear already applied.
    pub async fn find_in_tab(
        &self,
        agent_id: &str,
        tab_id: &str,
        query: &crate::find::Query<'_>,
        step: crate::find::Step,
        token: u64,
    ) -> BrowserResult<Option<crate::find::Found>> {
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        let body = crate::find::helper_script(query, step, token);
        let answer = crate::native::run_helper(&view, &body)
            .await
            .map_err(Error::Other)?;
        sikemux_base::json::from_str(&answer)
            .map_err(|_| Error::Other("the page did not answer".into()))
    }

    pub async fn end_find(&self, agent_id: &str, tab_id: &str, token: u64) -> BrowserResult<()> {
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        let body = crate::find::helper_end_script(token);
        crate::native::run_helper(&view, &body)
            .await
            .map_err(Error::Other)?;
        Ok(())
    }

    pub fn history_tab(&self, agent_id: &str, tab_id: &str, delta: i32) -> BrowserResult<()> {
        if self.is_artifact_tab(agent_id, tab_id) {
            return Ok(());
        }
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        view.run(move |webview| page::history(webview, delta));
        Ok(())
    }
}
