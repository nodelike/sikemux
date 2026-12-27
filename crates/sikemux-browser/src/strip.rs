//! An agent's strip of tabs as plain bookkeeping: which pages it holds, which
//! is in front, and whose they are, tested without a window.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use url::Url;

use crate::manager::AGENT_TAB_LIMIT;
use crate::{BrowserSnapshot, BrowserTab};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabPage {
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub document_ready: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub favicon: Option<String>,
    pub profile_id: Option<String>,
    pub profile_store: crate::ProfileStore,
    pub profile_override: bool,
    pub profile_override_by: Option<String>,
    pub preview: bool,
    pub pinned: bool,
    pub artifact_group: Option<(String, String)>,
    pub artifact_file: Option<PathBuf>,
    pub handoff: Option<crate::TabHandoff>,
    pub playing_audio: bool,
}

/// Which tab is shown and in what order the strip lists them. Kept apart from
/// the webviews so the bookkeeping can be tested without a window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabStrip {
    pub order: Vec<String>,
    pub active: Option<String>,
    pub pages: HashMap<String, TabPage>,
    /// Tabs the agent is working in, each with the mark that put it there, so
    /// only the latest mark may take it away again.
    pub acting: HashMap<String, u64>,
    /// Tabs kept rendering between tool calls of the same turn, keyed by mark like `acting`.
    pub rendering: HashMap<String, u64>,
    /// Tabs that finished loading a moment ago, keyed by mark like `acting`.
    pub settling: HashMap<String, u64>,
    /// Tabs whose page was let go to free memory. Their view is built again
    /// at the same address once they are needed.
    pub unloaded: HashSet<String>,
    /// Tabs built again that stay off screen until their page has loaded, so
    /// the pane keeps its last picture rather than flashing a blank page.
    pub revealing: HashMap<String, u64>,
    /// Since when each tab has been out of sight and idle.
    pub hidden_since: HashMap<String, Instant>,
    /// The person's tabs besides those they clicked or typed in: ones they opened. Tidying up
    /// leaves these open.
    pub kept: HashSet<String>,
    /// Tabs the agent worked in during its turn.
    pub driven: HashSet<String>,
    /// Tabs opened in the background, so a shut desk stays shut for them.
    pub background: HashSet<String>,
    /// Tabs currently streamed to a remote client, refcounted per tab so parked views stay unhidden offscreen.
    pub streaming: HashMap<String, usize>,
}

impl TabStrip {
    pub fn insert(&mut self, id: String, page: TabPage) {
        self.insert_tab(id, page, true, false);
    }

    pub fn insert_tab(&mut self, id: String, page: TabPage, activate: bool, background: bool) {
        self.order.push(id.clone());
        self.pages.insert(id.clone(), page);
        if background {
            self.background.insert(id.clone());
        }
        if activate || self.active.is_none() {
            self.active = Some(id);
        }
    }

    /// Closing the shown tab hands the spot to its right neighbour, or the
    /// left one at the end of the strip.
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(index) = self.order.iter().position(|entry| entry == id) else {
            return false;
        };
        self.order.remove(index);
        self.pages.remove(id);
        self.acting.remove(id);
        self.rendering.remove(id);
        self.settling.remove(id);
        self.unloaded.remove(id);
        self.revealing.remove(id);
        self.hidden_since.remove(id);
        self.kept.remove(id);
        self.driven.remove(id);
        self.background.remove(id);
        self.streaming.remove(id);
        if self.active.as_deref() == Some(id) {
            self.active = self
                .order
                .get(index)
                .or_else(|| self.order.get(index.wrapping_sub(1)))
                .cloned();
        }
        true
    }

    pub fn activate(&mut self, id: &str) -> bool {
        if !self.pages.contains_key(id) {
            return false;
        }
        self.background.remove(id);
        self.active = Some(id.to_owned());
        true
    }

    pub fn mark_acting(&mut self, tab_id: Option<&str>, mark: u64) -> Option<String> {
        let tab = match tab_id {
            Some(id) if self.pages.contains_key(id) => id.to_owned(),
            Some(_) => return None,
            None => self.active.clone()?,
        };
        if self.pages.get(&tab).is_some_and(|page| {
            page.preview || page.artifact_group.is_some() || page.artifact_file.is_some()
        }) {
            return None;
        }
        self.acting.insert(tab.clone(), mark);
        self.rendering.insert(tab.clone(), mark);
        self.driven.insert(tab.clone());
        Some(tab)
    }

    /// Tabs whose pages are told they have focus: every tab the agent is driving this turn.
    pub fn page_focus(&self) -> HashSet<String> {
        self.driven
            .iter()
            .filter(|id| self.pages.contains_key(*id))
            .cloned()
            .collect()
    }

    pub fn release_acting(&mut self, tab: &str, mark: u64) -> bool {
        if self.acting.get(tab) != Some(&mark) {
            return false;
        }
        self.acting.remove(tab);
        true
    }

    pub fn release_rendering(&mut self, tab: &str, mark: u64) -> bool {
        if self.rendering.get(tab) != Some(&mark) {
            return false;
        }
        self.rendering.remove(tab);
        true
    }

    pub fn settle(&mut self, tab: &str, mark: u64) {
        self.settling.insert(tab.to_owned(), mark);
    }

    pub fn release_settled(&mut self, tab: &str, mark: u64) -> bool {
        if self.settling.get(tab) != Some(&mark) {
            return false;
        }
        self.settling.remove(tab);
        true
    }

    pub fn release_revealing(&mut self, tab: &str, mark: u64) -> bool {
        if self.revealing.get(tab) != Some(&mark) {
            return false;
        }
        self.revealing.remove(tab);
        true
    }

    pub fn is_pinned(&self, id: &str) -> bool {
        self.pages.get(id).is_some_and(|page| page.pinned)
    }

    pub fn is_preview(&self, id: &str) -> bool {
        self.pages
            .get(id)
            .is_some_and(|page| page.preview && !page.pinned)
    }

    pub fn preview_tab(&self) -> Option<String> {
        self.order.iter().find(|id| self.is_preview(id)).cloned()
    }

    pub fn tab_for_artifact_group(&self, group: &(String, String)) -> Option<String> {
        self.order
            .iter()
            .find(|id| {
                self.pages
                    .get(*id)
                    .and_then(|page| page.artifact_group.as_ref())
                    == Some(group)
            })
            .cloned()
    }

    pub fn yours(&self, id: &str) -> bool {
        self.kept.contains(id)
            || self.is_pinned(id)
            || (!self.is_preview(id) && crate::person::has_touched(id))
    }

    pub fn retain_stream(&mut self, id: &str) -> bool {
        if !self.pages.contains_key(id) {
            return false;
        }
        let count = self.streaming.entry(id.to_owned()).or_insert(0);
        *count += 1;
        true
    }

    pub fn release_stream(&mut self, id: &str) -> bool {
        let Some(count) = self.streaming.get_mut(id) else {
            return false;
        };
        if *count <= 1 {
            self.streaming.remove(id);
        } else {
            *count -= 1;
        }
        true
    }

    /// The tabs tidying up may close: the agent's own, other than the one in front or any
    /// actively running a tool call.
    pub(crate) fn agents_spare(&self) -> impl Iterator<Item = &String> {
        self.order.iter().filter(|id| {
            !self.yours(id)
                && self.active.as_ref() != Some(*id)
                && !self.acting.contains_key(*id)
                && !self.streaming.contains_key(*id)
        })
    }

    /// The agent's own tab on the same site as `url`, which it goes to rather than opening
    /// another. When `profile_id` is given, only tabs in the same profile match.
    pub fn same_site(&self, url: &Url, profile_id: Option<&str>) -> Option<String> {
        let open_on_it = |id: &&String| {
            self.pages.get(*id).is_some_and(|page| {
                crate::address::same_site(&page.url, url.as_str())
                    && profile_id.is_none_or(|wanted| page.profile_id.as_deref() == Some(wanted))
            })
        };
        let theirs = |id: &&String| !crate::person::has_touched(id);
        self.active
            .iter()
            .chain(self.order.iter().rev())
            .find(|id| open_on_it(id) && theirs(id))
            .cloned()
    }

    /// The agent's tab that has gone unused longest, once it holds `AGENT_TAB_LIMIT`,
    /// skipping any tab in `pinned`.
    pub fn over_limit(&self, pinned: &HashSet<String>) -> Option<String> {
        if self.order.iter().filter(|id| !self.yours(id)).count() < AGENT_TAB_LIMIT {
            return None;
        }
        let spare = || self.agents_spare().filter(|id| !pinned.contains(*id));
        spare()
            .filter_map(|id| Some((self.hidden_since.get(id)?, id)))
            .min()
            .map(|(_, id)| id)
            .or_else(|| spare().next())
            .cloned()
    }

    /// Whether the tab must keep drawing frames while it is out of sight.
    pub fn awake(&self, id: &str) -> bool {
        self.pages.get(id).is_some_and(|page| page.loading)
            || self.acting.contains_key(id)
            || self.rendering.contains_key(id)
            || self.settling.contains_key(id)
            || self.streaming.contains_key(id)
    }

    pub fn snapshot(&self) -> BrowserSnapshot {
        BrowserSnapshot {
            tabs: self
                .order
                .iter()
                .filter_map(|id| {
                    let page = self.pages.get(id)?;
                    Some(BrowserTab {
                        id: id.clone(),
                        title: page.title.clone(),
                        url: page.url.clone(),
                        active: self.active.as_deref() == Some(id),
                        loading: page.loading,
                        document_ready: page.document_ready,
                        can_go_back: page.can_go_back,
                        can_go_forward: page.can_go_forward,
                        favicon: page.favicon.clone(),
                        acting: self.acting.contains_key(id),
                        local_file: page.artifact_file.clone(),
                        background: self.background.contains(id),
                        dialog: None,
                        profile_id: page.profile_id.clone(),
                        profile_override: page.profile_override,
                        profile_override_by: page.profile_override_by.clone(),
                        preview: page.preview,
                        pinned: page.pinned,
                        artifact_group: page.artifact_group.clone(),
                        handoff: page.handoff.clone(),
                        person_locked: self.yours(id),
                        playing_audio: page.playing_audio && !self.unloaded.contains(id),
                    })
                })
                .collect(),
            active_tab_id: self.active.clone(),
        }
    }
}
