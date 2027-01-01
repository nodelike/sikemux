//! A project's Pages: every page its agents showed, listed on the tab rail in sections by how
//! long Sikemux keeps them. Each opens as a tab on an agent's desk.

mod cards;
pub(crate) mod find;
pub(crate) mod library;
pub(crate) mod list;
mod versions;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use gpui_kit::{App, Context, Window};
use sikemux_calls::call;
use sikemux_calls::harness::{
    ListedPage, PageLife, PageParams, PageShare, PageVersion, PagesParams, PinPageParams,
    ReceivedKind,
};
use sikemux_view::workspace::ProjectInfo;

use crate::agents::searched::Search;
use crate::core::Target;
use crate::hosts::Place;
use crate::rail::Rail;
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

pub(crate) use cards::save_card_picture;
pub(crate) use versions::Standing;

/// Version and timestamp stamp used to detect in-place overwrites on broad `Topic::Pages` updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct PageStamp {
    version: u64,
    versions: u64,
    shown_at: u64,
}

impl PageStamp {
    pub(super) fn of(page: &ListedPage) -> Self {
        Self {
            version: page.version,
            versions: page.versions,
            shown_at: page.shown_at,
        }
    }
}

/// Per-tab reload generation and monotonic stamp tracking so out-of-order overwrite reloads
/// cannot overwrite staged HTML with stale content or regress an open WebView backwards.
#[derive(Default)]
struct TabReloads {
    stamps: HashMap<(String, String), (String, PageStamp)>,
    generations: HashMap<(String, String), u64>,
    next_gen: u64,
}

impl TabReloads {
    fn retain_live(&mut self, live_tabs: &HashSet<(String, String)>) {
        self.stamps.retain(|key, _| live_tabs.contains(key));
        self.generations.retain(|key, _| live_tabs.contains(key));
    }

    fn begin(&mut self, agent: &str, tab_id: &str) -> u64 {
        self.next_gen = self.next_gen.wrapping_add(1);
        let gen = self.next_gen;
        self.generations
            .insert((agent.to_owned(), tab_id.to_owned()), gen);
        gen
    }

    fn is_needed(
        &self,
        agent: &str,
        tab_id: &str,
        gen: u64,
        page_id: &str,
        stamp: Option<PageStamp>,
    ) -> bool {
        let key = (agent.to_owned(), tab_id.to_owned());
        if self.generations.get(&key).copied() != Some(gen) {
            return false;
        }
        match stamp {
            Some(stamp) => !self
                .stamps
                .get(&key)
                .is_some_and(|(kept_id, kept_stamp)| kept_id == page_id && stamp <= *kept_stamp),
            None => true,
        }
    }

    fn commit(
        &mut self,
        agent: &str,
        tab_id: &str,
        gen: u64,
        page_id: &str,
        stamp: Option<PageStamp>,
    ) -> bool {
        if !self.is_needed(agent, tab_id, gen, page_id, stamp) {
            return false;
        }
        if let Some(stamp) = stamp {
            self.stamps.insert(
                (agent.to_owned(), tab_id.to_owned()),
                (page_id.to_owned(), stamp),
            );
        }
        true
    }
}

/// The pages of each project held, by host and folder, plus per-agent session lists (agent + workers).
pub(crate) struct Pages {
    listed: HashMap<(Place, String), Option<Vec<ListedPage>>>,
    listed_gen: HashMap<(Place, String), u64>,
    session_listed: HashMap<String, Option<Vec<ListedPage>>>,
    session_gen: HashMap<String, u64>,
    next_gen: u64,
    missing_refresh: HashSet<(Place, String, String)>,
    /// Last seen `(version, versions, shown_at)` per `(place, page_id)` for overwrite diffing.
    seen_stamps: HashMap<(Place, String), PageStamp>,
    tab_reloads: TabReloads,
    /// Origin `Place` for remotely staged artifact ids so cross-host refreshes only query the
    /// host that actually owns the staged file.
    staged_places: HashMap<String, Place>,
    /// Snapshots a desk shows that a newer version replaced, by id: the lists hold only an
    /// artifact's newest.
    older: HashMap<String, ListedPage>,
    /// An artifact's snapshots, newest first, by its newest one's id; none while they are read.
    versions: HashMap<String, Option<Vec<PageVersion>>>,
    search: Search,
    /// Each artifact in a desk's tab: its agent, its id and whether its tab is in front.
    on_desks: BTreeSet<(String, String, bool)>,
    /// Whether the pointer is over the list, which keeps every row where it is.
    pointed: bool,
    arranged: RefCell<list::Arranged>,
    /// Received teammate item ids already seen this session so only newly arriving items toast once.
    known_received: HashSet<String>,
    seeded_received: bool,
}

/// An artifact belonging to a chat session (own or spawned worker), enriched with desk tab state.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionArtifact {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) agent_id: String,
    pub(crate) agent_name: String,
    pub(crate) shown_at: u64,
    pub(crate) versions: u64,
    pub(crate) life: PageLife,
    pub(crate) shared: Option<PageShare>,
    pub(crate) is_worker: bool,
    pub(crate) is_open: bool,
    pub(crate) is_pinned: bool,
    pub(crate) is_active: bool,
}

impl Pages {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        Self {
            listed: HashMap::new(),
            listed_gen: HashMap::new(),
            session_listed: HashMap::new(),
            session_gen: HashMap::new(),
            next_gen: 0,
            missing_refresh: HashSet::new(),
            seen_stamps: HashMap::new(),
            tab_reloads: TabReloads::default(),
            staged_places: HashMap::new(),
            older: HashMap::new(),
            versions: HashMap::new(),
            search: Search::new(t!("Find an artifact"), window, cx),
            on_desks: BTreeSet::new(),
            pointed: false,
            arranged: RefCell::default(),
            known_received: HashSet::new(),
            seeded_received: false,
        }
    }

    /// The list came into sight or left it, so the pointer isn't holding its rows.
    pub(crate) fn leave(&mut self) {
        self.pointed = false;
    }

    fn listed_in(&self, place: &Place, folder: &str) -> Option<&Vec<ListedPage>> {
        self.listed
            .get(&(place.clone(), folder.to_owned()))?
            .as_ref()
    }

    fn has_listed(&self, place: &Place, folder: &str) -> bool {
        self.listed
            .contains_key(&(place.clone(), folder.to_owned()))
    }

    fn next_generation(&mut self) -> u64 {
        self.next_gen = self.next_gen.wrapping_add(1);
        self.next_gen
    }

    /// Upserts a freshly read page into cached project and session lists, keeping newest-first
    /// order and deduplicating versions of the same `(agent_id, title)`. Answers whether the
    /// project list and session list already knew this exact page id. A snapshot a newer
    /// version replaced is kept beside the lists, which answer for that newest one instead.
    fn upsert_page(&mut self, place: &Place, agent: &str, page: ListedPage) -> (bool, bool) {
        if versions::superseded(&page) {
            let listed = self.page(&page.latest_id).is_some();
            self.older.insert(page.id.clone(), page);
            return (listed, listed);
        }
        self.older.remove(&page.id);
        self.record_stamp(place, &page);
        let had_project = if !page.project.is_empty() {
            let key = (place.clone(), page.project.clone());
            if let Some(Some(pages)) = self.listed.get_mut(&key) {
                upsert_listed_vec(pages, page.clone())
            } else {
                false
            }
        } else {
            true
        };
        let had_session = if let Some(Some(pages)) = self.session_listed.get_mut(agent) {
            upsert_listed_vec(pages, page)
        } else {
            false
        };
        (had_project, had_session)
    }

    pub(crate) fn session_listed_for(&self, agent: &str) -> Option<&Vec<ListedPage>> {
        self.session_listed.get(agent)?.as_ref()
    }

    pub(crate) fn has_requested_session(&self, agent: &str) -> bool {
        self.session_listed.contains_key(agent)
    }

    /// Page `id`, as its project's or session's list last said, or as it was read when a
    /// newer version has taken its place there.
    pub(crate) fn page(&self, id: &str) -> Option<&ListedPage> {
        self.listed
            .values()
            .chain(self.session_listed.values())
            .flatten()
            .flatten()
            .find(|page| page.id == id)
            .or_else(|| self.older.get(id))
    }

    /// The host holding page `id`, as last listed, if known.
    pub(crate) fn place_of(&self, id: &str) -> Option<Place> {
        self.listed.iter().find_map(|((place, _), pages)| {
            pages
                .as_ref()?
                .iter()
                .any(|page| page.id == id || page.latest_id == id)
                .then(|| place.clone())
        })
    }

    /// The link page `id` is shared through, as its project's list last said.
    pub(crate) fn share_of(&self, id: &str) -> Option<&PageShare> {
        self.page(id)?.shared.as_ref()
    }

    /// Page `id` is shared through `share` now, or no longer, as the core answered, until its
    /// list is read again.
    pub(crate) fn shared_now(&mut self, id: &str, share: Option<PageShare>) {
        let group = self
            .page(id)
            .map(|p| (p.agent_id.clone(), p.agent.clone(), p.title.clone()));
        let matches = |page: &ListedPage| -> bool {
            page.id == id
                || group.as_ref().is_some_and(|(agent_id, agent, title)| {
                    if !agent_id.is_empty() && !page.agent_id.is_empty() {
                        page.agent_id == *agent_id && page.title == *title
                    } else {
                        !agent.is_empty() && page.agent == *agent && page.title == *title
                    }
                })
        };
        for page in self
            .listed
            .values_mut()
            .chain(self.session_listed.values_mut())
            .flatten()
            .flatten()
        {
            if matches(page) {
                page.shared = share.clone();
            }
        }
        for page in self.older.values_mut() {
            if matches(page) {
                page.shared = share.clone();
            }
        }
    }

    pub(super) fn record_staged_place(&mut self, id: &str, place: &Place) {
        self.staged_places.insert(id.to_owned(), place.clone());
    }

    fn staged_place(&self, id: &str) -> Option<Place> {
        self.staged_places
            .get(id)
            .cloned()
            .or_else(|| self.place_of(id))
    }

    pub(super) fn record_stamp(&mut self, place: &Place, page: &ListedPage) -> bool {
        let stamp = PageStamp::of(page);
        let key = (place.clone(), page.id.clone());
        match self.seen_stamps.get(&key).copied() {
            Some(prev) if stamp <= prev => false,
            Some(_) => {
                self.seen_stamps.insert(key, stamp);
                true
            }
            None => {
                self.seen_stamps.insert(key, stamp);
                false
            }
        }
    }

    fn record_stamps(&mut self, place: &Place, pages: &[ListedPage]) -> Vec<String> {
        let mut changed = Vec::new();
        for page in pages {
            if self.record_stamp(place, page) {
                changed.push(page.id.clone());
            }
        }
        changed
    }

    pub(crate) fn invalidate_versions(&mut self, ids: &[String]) {
        self.versions.retain(|latest_id, entries| {
            !ids.iter().any(|id| id == latest_id)
                && !entries.as_ref().is_some_and(|versions| {
                    versions.iter().any(|v| ids.iter().any(|id| id == &v.id))
                })
        });
    }

    pub(crate) fn pinned_now(&mut self, id: &str, pinned: bool) {
        let target = self.page(id).cloned();
        for list in self
            .listed
            .values_mut()
            .chain(self.session_listed.values_mut())
            .flatten()
        {
            let mut changed = false;
            for page in list.iter_mut() {
                let matches = page.id == id
                    || target
                        .as_ref()
                        .is_some_and(|known| same_page_group(page, known));
                if matches && page.pinned != pinned {
                    page.pinned = pinned;
                    changed = true;
                }
            }
            if changed {
                sort_listed_vec(list);
            }
        }
    }
}

impl Workbench {
    /// Opens artifact `id`, which the core `at` keeps, into the preview slot on the desk of
    /// `agent`, such as the one whose chat links it, else of the one that showed it.
    pub(crate) fn open_page(
        &mut self,
        id: &str,
        agent: Option<&str>,
        at: Target,
        cx: &mut Context<Self>,
    ) {
        self.open_page_with(id, agent, at, false, cx);
    }

    /// Opens artifact `id` as a pinned tab on `agent`'s desk.
    pub(crate) fn open_page_pinned(
        &mut self,
        id: &str,
        agent: Option<&str>,
        at: Target,
        cx: &mut Context<Self>,
    ) {
        self.open_page_with(id, agent, at, true, cx);
    }

    pub(crate) fn open_page_with(
        &mut self,
        id: &str,
        agent: Option<&str>,
        at: Target,
        pin: bool,
        cx: &mut Context<Self>,
    ) {
        let local = matches!(at.place(), crate::hosts::Place::This);
        let mut params = PageParams::new(id).without_picture();
        params.agent = agent.map(str::to_owned);
        if local {
            params = params.without_html();
        }
        let asked = at.request_typed::<call::ReadPage>(params);
        let title = self.pages.page(id).map(|page| page.title.clone());
        let pending = agent
            .filter(|agent| self.agent_place(agent).is_some())
            .map(|agent| {
                let seq = self.desks.update(cx, |desks, cx| {
                    desks.begin_opening_artifact(agent, id, title.clone(), cx)
                });
                self.bring_pages_forward(agent, cx);
                self.ensure_desk_open(agent, cx);
                (agent.to_owned(), seq)
            });
        let id = id.to_owned();
        let read_target = at.clone();
        cx.spawn(async move |bench, cx| {
            let mut active = pending;
            let opened = match asked.await {
                Ok(page) => {
                    let opening = bench.update(cx, |bench, cx| {
                        if let Some((prev_agent, seq)) = active.as_ref() {
                            if !bench.desks.read(cx).is_opening_artifact(prev_agent, *seq) {
                                active = None;
                                return None;
                            }
                        }
                        let agent = page
                            .desk
                            .clone()
                            .or_else(|| Some(bench.nearest_agent(cx)?.2));
                        let Some(agent) = agent else {
                            if let Some((prev_agent, seq)) = active.take() {
                                bench.desks.update(cx, |desks, cx| {
                                    desks.finish_opening_artifact(&prev_agent, seq, cx);
                                });
                            }
                            return None;
                        };
                        let same_agent = active
                            .as_ref()
                            .is_some_and(|(prev_agent, _)| prev_agent == &agent);
                        if !same_agent {
                            if let Some((prev_agent, seq)) = active.take() {
                                bench.desks.update(cx, |desks, cx| {
                                    desks.finish_opening_artifact(&prev_agent, seq, cx);
                                });
                            }
                            let seq = bench.desks.update(cx, |desks, cx| {
                                desks.begin_opening_artifact(&agent, &id, title.clone(), cx)
                            });
                            active = Some((agent.clone(), seq));
                        }
                        let resolved_title = page
                            .page
                            .as_ref()
                            .map(|listed| listed.title.clone())
                            .or_else(|| title.clone())
                            .unwrap_or_default();
                        let group = page.page.as_ref().and_then(artifact_group_key);
                        let session_target = bench.chat_target(&agent);
                        if let Some(listed) = page.page.clone() {
                            let project = listed.project.clone();
                            let (had_project, had_session) =
                                bench.pages.upsert_page(read_target.place(), &agent, listed);
                            if !had_project && !project.is_empty() {
                                let key = (read_target.place().clone(), project.clone());
                                bench.pages.listed.entry(key).or_insert(None);
                                bench.reload_pages(&project, read_target.clone(), cx);
                            }
                            if !had_session && bench.pages.has_requested_session(&agent) {
                                bench.reload_session_pages(&agent, session_target.clone(), cx);
                            }
                            bench.redraw_pages(cx);
                        }
                        if !local {
                            bench.pages.record_staged_place(&id, read_target.place());
                        }
                        bench.want_session_pages(&agent, session_target, cx);
                        let files = bench.desks.read(cx).page_files.clone();
                        Some((
                            resolved_title.clone(),
                            bench.bring_artifact_forward(
                                &agent,
                                resolved_title,
                                group,
                                pin,
                                cx,
                                move |_| async move { files.kept_url(&id, &page, local) },
                            ),
                        ))
                    });
                    match opening {
                        Ok(Some((opened_title, opening))) => opening.await.map(|()| opened_title),
                        _ => return,
                    }
                }
                Err(error) => Err(error.to_string()),
            };
            let _ = bench.update(cx, |bench, cx| {
                bench.read_strips(cx);
                if let Some((agent, seq)) = active.take() {
                    bench.desks.update(cx, |desks, cx| {
                        desks.finish_opening_artifact(&agent, seq, cx);
                    });
                }
                match opened {
                    Ok(opened_title) if pin => {
                        let note = if opened_title.is_empty() {
                            t!("Opened pinned").to_owned()
                        } else {
                            t!("Opened pinned · {title}", title = opened_title)
                        };
                        bench.notify(toast::info(note), cx);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let note = t!("The artifact did not open: {error}", error = error);
                        bench.notify(toast::error(note), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// The artifact on the desk of the agent in front, while that desk is in sight.
    pub(crate) fn front_page_id(&self, cx: &Context<Self>) -> Option<String> {
        let (.., agent) = self.front_agent()?;
        let in_sight = self.desk_in_front(&agent);
        in_sight.then(|| self.page_on_desk(&agent, cx)).flatten()
    }

    /// Each artifact open on a desk of `project`, with the agent whose desk it is: the one in
    /// front's when several hold it.
    fn open_pages(&self, project: &str, cx: &App) -> HashMap<String, String> {
        let desks = self.desks.read(cx);
        let front = self.front_agent().map(|(.., agent)| agent);
        let agents = (self.shown().into_iter())
            .flat_map(|view| &view.workspace.agents)
            .filter(|agent| agent.project == project);
        let mut open: HashMap<String, String> = HashMap::new();
        for agent in agents {
            for (page, _) in desks.artifacts_on(&agent.id) {
                let page = self.pages.listed_as(page);
                if front.as_ref() == Some(&agent.id) || !open.contains_key(page) {
                    open.insert(page.to_owned(), agent.id.clone());
                }
            }
        }
        open
    }

    /// Draws the list again once an artifact's tab opened, closed or came in front.
    pub(crate) fn open_pages_moved(&mut self, cx: &mut Context<Self>) {
        let desks = self.desks.read(cx);
        let now: BTreeSet<(String, String, bool)> = (desks.strips.keys())
            .flat_map(|agent| {
                (desks.artifacts_on(agent))
                    .map(|(page, front)| (agent.clone(), page.to_owned(), front))
            })
            .collect();
        if self.pages.on_desks != now {
            self.pages.on_desks = now;
            self.redraw_rail(Rail::Agents, cx);
        }
    }

    /// Reads every project's and session's pages held on `place` again, as after that core says
    /// one moved or reconnected, and reloads any open desk tab whose artifact was overwritten.
    pub(crate) fn pages_moved(
        &mut self,
        place: &Place,
        updated_ids: Option<&[String]>,
        cx: &mut Context<Self>,
    ) {
        self.pages
            .missing_refresh
            .retain(|(stored_place, _, _)| stored_place != place);
        let folders: Vec<String> = self
            .pages
            .listed
            .keys()
            .filter(|(stored_place, _)| stored_place == place)
            .map(|(_, folder)| folder.clone())
            .collect();
        let target = Target::new(&self.asks, place.clone());
        for folder in folders {
            self.reload_pages(&folder, target.clone(), cx);
        }
        let agents: Vec<(String, Target)> = self
            .pages
            .session_listed
            .keys()
            .filter_map(|agent| {
                let target = self.chat_target(agent);
                (target.place() == place).then(|| (agent.clone(), target))
            })
            .collect();
        for (agent, target) in agents {
            self.reload_session_pages(&agent, target, cx);
        }
        self.reread_older_versions(place, cx);
        crate::chat::deliverable::moved(place, cx);
        crate::editor::pages_moved(self, place, cx);
        if let Some(ids) = updated_ids.filter(|ids| !ids.is_empty()) {
            self.refresh_changed_pages(place, ids, cx);
            self.parts.redraw_stage(cx);
        } else {
            self.check_unlisted_open_pages(place, cx);
        }
    }

    fn refresh_changed_pages(&mut self, place: &Place, ids: &[String], cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        self.pages.invalidate_versions(ids);
        crate::chat::page::invalidate(Some(ids), cx);
        self.calls
            .update(cx, |cards, cx| cards.invalidate_page_pictures(ids, cx));
        self.reload_open_pages(place, ids, cx);
        self.reload_library_reader(place, ids, cx);
    }

    fn tab_matches_place(
        &self,
        place: &Place,
        agent: &str,
        page_id: &str,
        is_staged: bool,
    ) -> bool {
        let origin = self.pages.staged_place(page_id);
        tab_place_matches(
            place,
            is_staged,
            origin.as_ref(),
            self.chat_target(agent).place(),
        )
    }

    /// Checks open artifact tabs and the Library reader whose ids are not covered by any cached
    /// list on `place` when a broad `Topic::Pages` refresh arrives without targeted `paths`.
    fn check_unlisted_open_pages(&self, place: &Place, cx: &mut Context<Self>) {
        let listed_ids: HashSet<&str> = self
            .pages
            .listed
            .iter()
            .filter(|((stored_place, _), _)| stored_place == place)
            .filter_map(|(_, pages)| pages.as_ref())
            .flatten()
            .map(|page| page.id.as_str())
            .chain(
                self.pages
                    .session_listed
                    .iter()
                    .filter(|(agent, _)| self.chat_target(agent).place() == place)
                    .filter_map(|(_, pages)| pages.as_ref())
                    .flatten()
                    .map(|page| page.id.as_str()),
            )
            .collect();
        let mut unlisted: Vec<String> = Vec::new();
        {
            let desks = self.desks.read(cx);
            let files = &desks.page_files;
            for (agent, strip) in &desks.strips {
                for tab in &strip.tabs {
                    let Some(file) = tab.local_file.as_deref() else {
                        continue;
                    };
                    let Some(page_id) = sikemux_pages::page_id_of(file) else {
                        continue;
                    };
                    let is_staged = files.is_staged(file);
                    if !self.tab_matches_place(place, agent, page_id, is_staged) {
                        continue;
                    }
                    if !listed_ids.contains(page_id) && !unlisted.iter().any(|id| id == page_id) {
                        unlisted.push(page_id.to_owned());
                    }
                }
            }
        }
        if *place == self.place() {
            if let Some(reading) = self.library.reading_id() {
                if !listed_ids.contains(reading) && !unlisted.iter().any(|id| id == reading) {
                    unlisted.push(reading.to_owned());
                }
            }
        }
        if unlisted.is_empty() {
            return;
        }
        let target = Target::new(&self.asks, place.clone());
        for page_id in unlisted {
            let asked = target.request_typed::<call::ReadPage>(
                PageParams::new(&page_id).without_html().without_picture(),
            );
            let place = place.clone();
            cx.spawn(async move |bench, cx| {
                let Ok(page) = asked.await else {
                    return;
                };
                let Some(listed) = page.page else {
                    return;
                };
                let _ = bench.update(cx, |bench, cx| {
                    let key = (place.clone(), page_id.clone());
                    let had_prev = bench.pages.seen_stamps.contains_key(&key);
                    let changed = bench.pages.record_stamp(&place, &listed);
                    if !had_prev || changed {
                        bench.refresh_changed_pages(&place, &[page_id], cx);
                        bench.parts.redraw_stage(cx);
                    }
                });
            })
            .detach();
        }
    }

    fn reload_open_pages(&mut self, place: &Place, updated_ids: &[String], cx: &mut Context<Self>) {
        let local = matches!(place, Place::This);
        let (engine, files, live_tabs, open_tabs) = {
            let desks = self.desks.read(cx);
            let files = desks.page_files.clone();
            let mut live_tabs = HashSet::new();
            let mut tabs = Vec::new();
            for (agent, strip) in &desks.strips {
                for tab in &strip.tabs {
                    live_tabs.insert((agent.clone(), tab.id.clone()));
                    let Some(file) = tab.local_file.as_deref() else {
                        continue;
                    };
                    let Some(page_id) = sikemux_pages::page_id_of(file) else {
                        continue;
                    };
                    let is_staged = files.is_staged(file);
                    if !self.tab_matches_place(place, agent, page_id, is_staged) {
                        continue;
                    }
                    if updated_ids.iter().any(|id| id == page_id) {
                        let is_local_unstaged = local && !is_staged;
                        tabs.push((
                            agent.clone(),
                            tab.id.clone(),
                            page_id.to_owned(),
                            is_local_unstaged,
                        ));
                    }
                }
            }
            (desks.engine.clone(), files, live_tabs, tabs)
        };
        self.pages.tab_reloads.retain_live(&live_tabs);
        let Some(engine) = engine else {
            return;
        };
        if open_tabs.is_empty() {
            return;
        }
        let target = Target::new(&self.asks, place.clone());
        let mut by_page: HashMap<(String, bool), Vec<_>> = HashMap::new();
        for (agent, tab_id, page_id, is_local_unstaged) in open_tabs {
            let gen = self.pages.tab_reloads.begin(&agent, &tab_id);
            by_page
                .entry((page_id, is_local_unstaged))
                .or_default()
                .push((agent, tab_id, gen));
        }
        for ((page_id, is_local_unstaged), tabs) in by_page {
            let mut params = PageParams::new(&page_id).without_picture();
            if is_local_unstaged {
                params = params.without_html();
            }
            let asked = target.request_typed::<call::ReadPage>(params);
            let files = files.clone();
            let engine = engine.clone();
            let place = place.clone();
            cx.spawn(async move |bench, cx| {
                let Ok(page) = asked.await else {
                    return;
                };
                let stamp = page.page.as_ref().map(PageStamp::of);
                let listed = page.page.clone();
                let engine_check = engine.clone();
                let needed = bench.update(cx, |bench, _| {
                    if let Some(listed) = &listed {
                        bench.pages.record_stamp(&place, listed);
                    }
                    tabs.into_iter()
                        .filter(|(agent, tab_id, gen)| {
                            tab_holds_page(&engine_check, agent, tab_id, &page_id)
                                && bench
                                    .pages
                                    .tab_reloads
                                    .is_needed(agent, tab_id, *gen, &page_id, stamp)
                        })
                        .collect::<Vec<_>>()
                });
                let Ok(needed) = needed else {
                    return;
                };
                if needed.is_empty() {
                    return;
                }
                let page_id_for_files = page_id.clone();
                let Ok(url) = cx
                    .background_executor()
                    .spawn(
                        async move { files.kept_url(&page_id_for_files, &page, is_local_unstaged) },
                    )
                    .await
                else {
                    return;
                };
                let _ = bench.update(cx, |bench, _| {
                    for (agent, tab_id, gen) in needed {
                        if !tab_holds_page(&engine, &agent, &tab_id, &page_id) {
                            continue;
                        }
                        if !bench
                            .pages
                            .tab_reloads
                            .commit(&agent, &tab_id, gen, &page_id, stamp)
                        {
                            continue;
                        }
                        engine.reload_tab_at(&agent, &tab_id, Some(&url));
                    }
                });
            })
            .detach();
        }
    }

    /// Reads the pages of the project in `folder` once, to keep them from then on.
    pub(crate) fn want_pages(&mut self, folder: &str, target: Target, cx: &mut Context<Self>) {
        let key = (target.place().clone(), folder.to_owned());
        if self.pages.listed.contains_key(&key) {
            return;
        }
        self.pages.listed.insert(key, None);
        self.reload_pages(folder, target, cx);
    }

    /// Refreshes the project's pages when an open artifact `id` is missing from a stale cache,
    /// and reads the artifact itself for `agent`'s desk: the lists leave out a version a newer
    /// one replaced.
    pub(crate) fn refresh_pages_if_missing(
        &mut self,
        folder: &str,
        id: &str,
        agent: &str,
        cx: &mut Context<Self>,
    ) {
        if self.pages.page(id).is_some() {
            return;
        }
        let target = self.chat_target(agent);
        let place = target.place().clone();
        if !self
            .pages
            .missing_refresh
            .insert((place.clone(), folder.to_owned(), id.to_owned()))
        {
            return;
        }
        self.pages
            .listed
            .entry((place, folder.to_owned()))
            .or_insert(None);
        self.reload_pages(folder, target, cx);
        self.read_page_standing(agent, id, cx);
    }

    /// Refreshes the front project's pages without clearing cached rows.
    pub(crate) fn refresh_front_pages(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.project().map(folder_of) else {
            return;
        };
        let target = self.target();
        self.pages
            .listed
            .entry((target.place().clone(), folder.clone()))
            .or_insert(None);
        self.reload_pages(&folder, target, cx);
    }

    /// Reads all artifacts shown by `agent` and its spawned workers once, kept fresh via Topic::Pages.
    pub(crate) fn want_session_pages(
        &mut self,
        agent: &str,
        target: Target,
        cx: &mut Context<Self>,
    ) {
        if self.pages.session_listed.contains_key(agent) {
            return;
        }
        self.pages.session_listed.insert(agent.to_owned(), None);
        self.reload_session_pages(agent, target, cx);
    }

    /// Artifacts from `agent` and its spawned workers, ordered newest-first, enriched with open
    /// desk tab state for the inline artifact switcher.
    pub(crate) fn session_artifacts(&self, agent: &str, cx: &App) -> Vec<SessionArtifact> {
        let desks = self.desks.read(cx);
        let strip = desks.strips.get(agent);
        let tab_state = |page: &ListedPage| -> (bool, bool, bool) {
            let Some(strip) = strip else {
                return (false, false, false);
            };
            let canonical_group = artifact_group_key(page);
            let matched = strip.tabs.iter().find(|tab| {
                let id_match = tab
                    .local_file
                    .as_deref()
                    .and_then(sikemux_pages::page_id_of)
                    == Some(page.id.as_str());
                let group_match = tab.artifact_group.as_ref().is_some_and(|group| {
                    canonical_group.as_ref() == Some(group)
                        || (group.0 == page.agent_id && group.1 == page.title)
                });
                id_match || group_match
            });
            matched.map_or((false, false, false), |tab| (true, tab.pinned, tab.active))
        };

        if let Some(listed) = self.pages.session_listed_for(agent) {
            let mut items: Vec<SessionArtifact> = listed
                .iter()
                .map(|page| {
                    let (is_open, tab_pinned, is_active) = tab_state(page);
                    SessionArtifact {
                        id: page.id.clone(),
                        title: page.title.clone(),
                        agent_id: page.agent_id.clone(),
                        agent_name: page.agent.clone(),
                        shown_at: page.shown_at,
                        versions: page.versions,
                        life: page.life,
                        shared: page.shared.clone(),
                        is_worker: !page.agent_id.is_empty() && page.agent_id != agent,
                        is_open,
                        is_pinned: page.pinned || tab_pinned,
                        is_active,
                    }
                })
                .collect();
            sikemux_base::sort::by(&mut items, |a, b| {
                b.is_pinned
                    .cmp(&a.is_pinned)
                    .then_with(|| b.shown_at.cmp(&a.shown_at))
            });
            return items;
        }

        let Some(strip) = strip else {
            return Vec::new();
        };
        let mut items: Vec<SessionArtifact> = strip
            .tabs
            .iter()
            .rev()
            .filter_map(|tab| {
                let id = sikemux_pages::page_id_of(tab.local_file.as_deref()?)?.to_owned();
                let listed = self.pages.page(&id);
                let title = listed
                    .map(|p| p.title.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| tab.title.clone());
                let agent_id = listed
                    .map(|p| p.agent_id.clone())
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(|| agent.to_owned());
                let agent_name = listed.map(|p| p.agent.clone()).unwrap_or_default();
                Some(SessionArtifact {
                    id,
                    title,
                    is_worker: !agent_id.is_empty() && agent_id != agent,
                    agent_id,
                    agent_name,
                    shown_at: listed.map_or(0, |p| p.shown_at),
                    versions: listed.map_or(1, |p| p.versions),
                    life: listed.map_or(PageLife::Kept, |p| p.life),
                    shared: listed.and_then(|p| p.shared.clone()),
                    is_open: true,
                    is_pinned: tab.pinned || listed.is_some_and(|p| p.pinned),
                    is_active: tab.active,
                })
            })
            .collect();
        sikemux_base::sort::by(&mut items, |a, b| {
            b.is_pinned
                .cmp(&a.is_pinned)
                .then_with(|| b.shown_at.cmp(&a.shown_at))
        });
        items
    }

    /// Opens an artifact, chat snapshot, or screenshot received from a teammate.
    pub(crate) fn open_received_item(
        &mut self,
        page: ListedPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(sender) = page.from_teammate.clone() {
            if sender.kind == ReceivedKind::Screenshot {
                if let Some(image_path) = sender.image_path.clone() {
                    // Mark read in core quietly so the unread dot clears.
                    let params = PageParams::new(&page.id).without_html().without_picture();
                    self.target().call_quietly::<call::ReadPage>(params);
                    self.show_received_picture(
                        crate::picture::Picture::File(std::path::PathBuf::from(image_path)),
                        page.title.into(),
                        sender,
                        window,
                        cx,
                    );
                    return;
                }
            }
        }
        let at = self.target();
        let agent = self.front_agent().map(|(.., agent)| agent);
        self.open_page_with(&page.id, agent.as_deref(), at, false, cx);
    }

    fn notify_new_received_pages(&mut self, pages: &[ListedPage], cx: &mut Context<Self>) {
        if !self.pages.seeded_received {
            self.pages.seeded_received = true;
            for page in pages.iter().filter(|p| p.from_teammate.is_some()) {
                self.pages.known_received.insert(page.id.clone());
            }
            return;
        }
        let mut newest: Option<ListedPage> = None;
        for page in pages {
            let Some(sender) = &page.from_teammate else {
                continue;
            };
            if self.pages.known_received.insert(page.id.clone())
                && sender.unread
                && newest.is_none()
            {
                newest = Some(page.clone());
            }
        }
        if let Some(arrived) = newest {
            if let Some(sender) = &arrived.from_teammate {
                let noun = match sender.kind {
                    ReceivedKind::Artifact => t!("an artifact"),
                    ReceivedKind::Chat => t!("a chat"),
                    ReceivedKind::Screenshot => t!("a screenshot"),
                };
                let text = t!(
                    "{who} sent you {what}",
                    who = sender.person.name,
                    what = noun
                );
                let bench_open = cx.weak_entity();
                let open_page = arrived.clone();
                self.notify(
                    toast::acting(text, t!("Open"), move |window, cx| {
                        let _ = bench_open.update(cx, |bench, cx| {
                            bench.open_received_item(open_page.clone(), window, cx);
                        });
                    }),
                    cx,
                );
            }
        }
    }

    fn reload_pages(&mut self, folder: &str, target: Target, cx: &mut Context<Self>) {
        let key = (target.place().clone(), folder.to_owned());
        let rev = self.pages.next_generation();
        self.pages.listed_gen.insert(key.clone(), rev);
        let asked = target.request_typed::<call::ListPages>(PagesParams {
            project: folder.to_owned(),
            words: String::new(),
            agent: None,
        });
        cx.spawn(async move |bench, cx| {
            let reply = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                if bench.pages.listed_gen.get(&key).copied() != Some(rev) {
                    return;
                }
                let first = bench.pages.listed_in(&key.0, &key.1).is_none();
                match reply {
                    Ok(pages) => {
                        let changed = bench.pages.record_stamps(&key.0, &pages);
                        bench.notify_new_received_pages(&pages, cx);
                        bench
                            .pages
                            .missing_refresh
                            .retain(|(place, f, _)| *place != key.0 || *f != key.1);
                        bench.pages.listed.insert(key.clone(), Some(pages));
                        if !changed.is_empty() {
                            bench.refresh_changed_pages(&key.0, &changed, cx);
                        }
                        bench.redraw_pages(cx);
                    }
                    Err(_) => {
                        if bench.pages.listed.get(&key).is_some_and(Option::is_none) {
                            bench.pages.listed.remove(&key);
                        }
                    }
                }
                if first {
                    bench.library_listed(&key.0, &key.1, cx);
                }
            });
        })
        .detach();
    }

    fn reload_session_pages(&mut self, agent: &str, target: Target, cx: &mut Context<Self>) {
        let agent = agent.to_owned();
        let place = target.place().clone();
        let rev = self.pages.next_generation();
        self.pages.session_gen.insert(agent.clone(), rev);
        let asked = target.request_typed::<call::ListPages>(PagesParams {
            project: String::new(),
            words: String::new(),
            agent: Some(agent.clone()),
        });
        cx.spawn(async move |bench, cx| {
            let reply = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                if bench.pages.session_gen.get(&agent).copied() != Some(rev) {
                    return;
                }
                match reply {
                    Ok(pages) => {
                        let changed = bench.pages.record_stamps(&place, &pages);
                        bench.pages.session_listed.insert(agent, Some(pages));
                        if !changed.is_empty() {
                            bench.refresh_changed_pages(&place, &changed, cx);
                        }
                        bench.parts.redraw_stage(cx);
                    }
                    Err(_) => {
                        if bench
                            .pages
                            .session_listed
                            .get(&agent)
                            .is_some_and(Option::is_none)
                        {
                            bench.pages.session_listed.remove(&agent);
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// Stars page `id` so it stays at the top of artifact lists, or unstars it, syncing any open desk tab.
    pub(crate) fn pin_page(&mut self, id: &str, pinned: bool, cx: &mut Context<Self>) {
        let tabs: Vec<(String, String)> = {
            let desks = self.desks.read(cx);
            desks
                .strips
                .iter()
                .flat_map(|(agent, strip)| {
                    strip.tabs.iter().filter_map(move |tab| {
                        let page_id = sikemux_pages::page_id_of(tab.local_file.as_deref()?)?;
                        (page_id == id).then(|| (agent.clone(), tab.id.clone()))
                    })
                })
                .collect()
        };
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            for (agent, tab_id) in tabs {
                let _ = engine.set_pinned(&agent, &tab_id, pinned);
            }
        }
        self.pin_page_in_core(id, pinned, true, cx);
    }

    pub(crate) fn pin_page_in_core(
        &mut self,
        id: &str,
        pinned: bool,
        announce: bool,
        cx: &mut Context<Self>,
    ) {
        self.pages.pinned_now(id, pinned);
        self.redraw_pages(cx);
        let pinning = self.target().request_typed::<call::PinPage>(PinPageParams {
            id: id.to_owned(),
            pinned,
        });
        let what = match pinned {
            true => t!("The artifact was not starred"),
            false => t!("The artifact was not unstarred"),
        };
        let done = match pinned {
            true => t!("Starred"),
            false => t!("Unstarred"),
        };
        self.report(
            pinning,
            what,
            move |bench, _, cx| {
                if announce {
                    bench.notify(toast::info(done), cx);
                }
            },
            cx,
        );
    }

    /// Draws the list again, and the desks that show one of its pages.
    pub(crate) fn redraw_pages(&self, cx: &mut Context<Self>) {
        self.redraw_rail(Rail::Agents, cx);
        self.parts.redraw_stage(cx);
    }
}

fn folder_of(project: &ProjectInfo) -> String {
    project.path.to_string_lossy().into_owned()
}

fn strip_tab_holds_page(
    strip: &sikemux_browser::BrowserSnapshot,
    tab_id: &str,
    page_id: &str,
) -> bool {
    strip
        .tabs
        .iter()
        .find(|tab| tab.id == tab_id)
        .and_then(|tab| tab.local_file.as_deref())
        .and_then(sikemux_pages::page_id_of)
        == Some(page_id)
}

fn tab_holds_page(
    engine: &sikemux_browser::BrowserManager,
    agent: &str,
    tab_id: &str,
    page_id: &str,
) -> bool {
    engine
        .snapshot(agent)
        .ok()
        .is_some_and(|strip| strip_tab_holds_page(&strip, tab_id, page_id))
}

fn tab_place_matches(
    place: &Place,
    is_staged: bool,
    staged_origin: Option<&Place>,
    chat_place: &Place,
) -> bool {
    if !is_staged {
        return matches!(place, Place::This);
    }
    staged_origin.unwrap_or(chat_place) == place
}

/// Canonical version-group key shared by artifact lists, desk tabs, and review pins:
/// project-scoped artifacts group by `(project, title)` across all workers; received items stay
/// distinct by id; legacy unscoped items fall back to their agent.
pub(crate) fn artifact_group_key(page: &ListedPage) -> Option<(String, String)> {
    if page.title.is_empty() {
        return None;
    }
    let scope = if page.from_teammate.is_some() {
        format!("received:{}", page.id)
    } else if !page.project.is_empty() {
        format!("project:{}", page.project)
    } else if !page.agent_id.is_empty() {
        format!("agent:{}", page.agent_id)
    } else if !page.agent.is_empty() {
        format!("agent:{}", page.agent)
    } else {
        return None;
    };
    Some((scope, page.title.clone()))
}

fn same_page_group(a: &ListedPage, b: &ListedPage) -> bool {
    if a.id == b.id {
        return true;
    }
    artifact_group_key(a).is_some_and(|key| Some(key) == artifact_group_key(b))
}

fn sort_listed_vec(pages: &mut [ListedPage]) {
    sikemux_base::sort::by(pages, |a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.shown_at.cmp(&a.shown_at))
    });
}

fn upsert_listed_vec(pages: &mut Vec<ListedPage>, page: ListedPage) -> bool {
    let had_exact = pages.iter().any(|existing| existing.id == page.id);
    pages.retain(|existing| !same_page_group(existing, &page));
    pages.push(page);
    sort_listed_vec(pages);
    had_exact
}

/// How old a page is, in a list's tight column.
pub(crate) fn life_words(_life: PageLife, shown_at: u64) -> String {
    ui::time::age(shown_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(
        id: &str,
        agent_id: &str,
        title: &str,
        shown_at: u64,
        pinned: bool,
        life: PageLife,
    ) -> ListedPage {
        ListedPage {
            id: id.to_owned(),
            title: title.to_owned(),
            project: "/proj/sikemux".to_owned(),
            agent: "@Hayasaka".to_owned(),
            agent_id: agent_id.to_owned(),
            shown_at,
            version: 1,
            versions: 1,
            latest_id: id.to_owned(),
            pinned,
            life,
            shared: None,
            from_teammate: None,
            kind: String::new(),
            is_stale: false,
            derived_from: Vec::new(),
        }
    }

    #[test]
    fn upsert_listed_inserts_pinned_first_then_newest_and_replaces_same_group() {
        let mut pages = vec![
            page(
                "old-digest",
                "agent-mami",
                "Digest 30 Nov",
                100,
                false,
                PageLife::Goes { at: 999 },
            ),
            page(
                "v1-dreaming",
                "agent-hayasaka",
                "Dreaming in the Playbook",
                50,
                true,
                PageLife::Goes { at: 999 },
            ),
        ];

        let fresh = page(
            "ad6ecfe630924d5a876c16a107d6e051",
            "agent-hayasaka",
            "Dreaming in the Playbook",
            200,
            true,
            PageLife::Goes { at: 999 },
        );
        let had = upsert_listed_vec(&mut pages, fresh.clone());
        assert!(!had);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].id, fresh.id);
        assert_eq!(pages[1].id, "old-digest");

        let had_again = upsert_listed_vec(&mut pages, fresh.clone());
        assert!(had_again);
        assert_eq!(pages.len(), 2);
    }

    #[test]
    fn upsert_listed_merges_versions_from_different_workers_in_same_project() {
        let entoma_v1 = page(
            "66f5b65c0bc64d388d8774c3f9660569",
            "agent-entoma",
            "The Agentic Delivery Loop",
            100,
            true,
            PageLife::Goes { at: 999 },
        );
        let mut aomine_v2 = page(
            "c9d2457fa6b94acc930388e5d5095e2b",
            "agent-aomine",
            "The Agentic Delivery Loop",
            200,
            true,
            PageLife::Goes { at: 999 },
        );
        aomine_v2.version = 2;
        aomine_v2.versions = 2;

        let mut other_project = page(
            "aaaaaaaabbbbbbbbccccccccdddddddd",
            "agent-aomine",
            "The Agentic Delivery Loop",
            150,
            false,
            PageLife::Goes { at: 999 },
        );
        other_project.project = "/proj/other".to_owned();

        assert_eq!(
            artifact_group_key(&entoma_v1),
            artifact_group_key(&aomine_v2)
        );
        assert_ne!(
            artifact_group_key(&entoma_v1),
            artifact_group_key(&other_project)
        );

        let mut pages = vec![entoma_v1, other_project];
        upsert_listed_vec(&mut pages, aomine_v2.clone());
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].id, aomine_v2.id);
        assert_eq!(pages[1].project, "/proj/other");
    }

    #[test]
    fn life_words_always_shows_relative_age_never_expiry_countdown() {
        let two_hours_ago = ui::time::now_ms().saturating_sub(2 * 60 * 60 * 1000);
        let expected = ui::time::age(two_hours_ago);
        for life in [
            PageLife::Kept,
            PageLife::WithCall,
            PageLife::Goes {
                at: ui::time::now_ms().saturating_add(3 * 24 * 60 * 60 * 1000),
            },
        ] {
            let label = life_words(life, two_hours_ago);
            assert_eq!(label, expected);
            assert!(!label.contains("left"));
            assert!(!label.contains("ask"));
        }
    }

    #[test]
    fn tab_place_matches_scopes_unstaged_to_local_and_staged_to_origin_place() {
        let host_a = Place::Account("host-a".into());
        let host_b = Place::Account("host-b".into());

        // Local unstaged files match only Place::This.
        assert!(tab_place_matches(&Place::This, false, None, &Place::This));
        assert!(!tab_place_matches(&host_a, false, None, &host_a));

        // Staged file from host_b opened on a local desk matches only host_b.
        assert!(tab_place_matches(
            &host_b,
            true,
            Some(&host_b),
            &Place::This
        ));
        assert!(!tab_place_matches(
            &host_a,
            true,
            Some(&host_b),
            &Place::This
        ));
        assert!(!tab_place_matches(
            &Place::This,
            true,
            Some(&host_b),
            &Place::This
        ));

        // Unknown staged origin falls back to the desk agent's chat place.
        assert!(tab_place_matches(&host_b, true, None, &host_b));
        assert!(!tab_place_matches(&host_a, true, None, &host_b));
    }

    #[test]
    fn tab_reloads_rejects_superseded_generations_and_out_of_order_stamps() {
        let mut reloads = TabReloads::default();
        let v1 = PageStamp {
            version: 1,
            versions: 1,
            shown_at: 100,
        };
        let v2 = PageStamp {
            version: 2,
            versions: 2,
            shown_at: 200,
        };
        let v3 = PageStamp {
            version: 3,
            versions: 3,
            shown_at: 300,
        };
        let v4 = PageStamp {
            version: 4,
            versions: 4,
            shown_at: 400,
        };

        // Rapid overwrites v2 then v3 on the same tab: v3 finishes first and commits.
        let gen_v2 = reloads.begin("chief", "tab-1");
        let gen_v3 = reloads.begin("chief", "tab-1");
        assert!(reloads.is_needed("chief", "tab-1", gen_v3, "page-a", Some(v3)));
        assert!(reloads.commit("chief", "tab-1", gen_v3, "page-a", Some(v3)));

        // Out-of-order v2 completion is rejected both before staging and on commit.
        assert!(!reloads.is_needed("chief", "tab-1", gen_v2, "page-a", Some(v2)));
        assert!(!reloads.commit("chief", "tab-1", gen_v2, "page-a", Some(v2)));

        // Follow-up keep_picture notice for v3 does not double-reload the WebView.
        let gen_pic = reloads.begin("chief", "tab-1");
        assert!(!reloads.is_needed("chief", "tab-1", gen_pic, "page-a", Some(v3)));
        assert!(!reloads.commit("chief", "tab-1", gen_pic, "page-a", Some(v3)));

        // Even with a newer generation, an older stamp cannot regress the tab backwards.
        let gen_stale_stamp = reloads.begin("chief", "tab-1");
        assert!(!reloads.is_needed("chief", "tab-1", gen_stale_stamp, "page-a", Some(v2)));
        assert!(!reloads.commit("chief", "tab-1", gen_stale_stamp, "page-a", Some(v2)));

        // A genuinely newer v4 overwrite commits cleanly.
        let gen_v4 = reloads.begin("chief", "tab-1");
        assert!(reloads.is_needed("chief", "tab-1", gen_v4, "page-a", Some(v4)));
        assert!(reloads.commit("chief", "tab-1", gen_v4, "page-a", Some(v4)));

        // Once the same tab displays a different artifact id, its stamp starts fresh.
        let gen_other = reloads.begin("chief", "tab-1");
        assert!(reloads.is_needed("chief", "tab-1", gen_other, "page-b", Some(v1)));
        assert!(reloads.commit("chief", "tab-1", gen_other, "page-b", Some(v1)));
    }

    #[test]
    fn strip_tab_holds_page_detects_preview_tab_reuse_and_closure() {
        let page_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let page_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let mut tab = sikemux_browser::BrowserTab {
            id: "tab-preview".into(),
            title: "Plan".into(),
            url: format!("http://127.0.0.1:41234/token/{page_a}.html"),
            active: true,
            loading: false,
            document_ready: true,
            can_go_back: false,
            can_go_forward: false,
            favicon: None,
            acting: false,
            local_file: Some(std::path::PathBuf::from(format!(
                "/tmp/pages/{page_a}.html.zst"
            ))),
            background: false,
            dialog: None,
            profile_id: None,
            profile_override: false,
            profile_override_by: None,
            preview: true,
            pinned: false,
            artifact_group: None,
            handoff: None,
            person_locked: false,
            playing_audio: false,
        };
        let strip = sikemux_browser::BrowserSnapshot {
            tabs: vec![tab.clone()],
            active_tab_id: Some("tab-preview".into()),
        };
        assert!(strip_tab_holds_page(&strip, "tab-preview", page_a));
        assert!(!strip_tab_holds_page(&strip, "tab-preview", page_b));
        assert!(!strip_tab_holds_page(&strip, "tab-closed", page_a));

        // Preview tab reused to show page_b must reject late reloads for page_a.
        tab.local_file = Some(std::path::PathBuf::from(format!(
            "/tmp/pages/{page_b}.html.zst"
        )));
        let reused = sikemux_browser::BrowserSnapshot {
            tabs: vec![tab.clone()],
            active_tab_id: Some("tab-preview".into()),
        };
        assert!(!strip_tab_holds_page(&reused, "tab-preview", page_a));
        assert!(strip_tab_holds_page(&reused, "tab-preview", page_b));

        // Tab navigated to a web URL has no local_file and must reject artifact reloads.
        tab.local_file = None;
        let web = sikemux_browser::BrowserSnapshot {
            tabs: vec![tab],
            active_tab_id: Some("tab-preview".into()),
        };
        assert!(!strip_tab_holds_page(&web, "tab-preview", page_a));
    }
}
