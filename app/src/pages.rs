//! A project's Pages: every page its agents showed, listed on the tab rail in sections by how
//! long Sikemux keeps them. Each opens as a tab on an agent's desk.

pub(crate) mod list;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};

use gpui_kit::{App, Context, Window};
use sikemux_calls::call;
use sikemux_calls::harness::{
    KeepPageParams, ListedPage, PageLife, PageParams, PageShare, PagesParams,
};
use sikemux_view::workspace::ProjectInfo;

use crate::agents::searched::Search;
use crate::core::Target;
use crate::rail::Rail;
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

/// The pages of each project held, by folder, plus per-agent session lists (agent + workers).
pub(crate) struct Pages {
    listed: HashMap<String, Option<Vec<ListedPage>>>,
    session_listed: HashMap<String, Option<Vec<ListedPage>>>,
    search: Search,
    /// Each artifact in a desk's tab: its agent, its id and whether its tab is in front.
    on_desks: BTreeSet<(String, String, bool)>,
    /// Whether the pointer is over the list, which keeps every row where it is.
    pointed: bool,
    arranged: RefCell<list::Arranged>,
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
            session_listed: HashMap::new(),
            search: Search::new(t!("Find an artifact"), window, cx),
            on_desks: BTreeSet::new(),
            pointed: false,
            arranged: RefCell::default(),
        }
    }

    /// The list came into sight or left it, so the pointer isn't holding its rows.
    pub(crate) fn leave(&mut self) {
        self.pointed = false;
    }

    fn listed_in(&self, folder: &str) -> Option<&Vec<ListedPage>> {
        self.listed.get(folder)?.as_ref()
    }

    pub(crate) fn session_listed_for(&self, agent: &str) -> Option<&Vec<ListedPage>> {
        self.session_listed.get(agent)?.as_ref()
    }

    pub(crate) fn has_requested_session(&self, agent: &str) -> bool {
        self.session_listed.contains_key(agent)
    }

    /// Page `id`, as its project's or session's list last said.
    pub(crate) fn page(&self, id: &str) -> Option<&ListedPage> {
        self.listed
            .values()
            .chain(self.session_listed.values())
            .flatten()
            .flatten()
            .find(|page| page.id == id)
    }

    /// The link page `id` is shared through, as its project's list last said.
    pub(crate) fn share_of(&self, id: &str) -> Option<&PageShare> {
        self.page(id)?.shared.as_ref()
    }

    /// Page `id` is shared through `share` now, or no longer, as the core answered, until its
    /// list is read again.
    pub(crate) fn shared_now(&mut self, id: &str, share: Option<PageShare>) {
        for page in self
            .listed
            .values_mut()
            .chain(self.session_listed.values_mut())
            .flatten()
            .flatten()
        {
            if page.id == id {
                if share.is_some() {
                    page.life = PageLife::Kept;
                }
                page.shared = share.clone();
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
                        bench.saw_page(&id, cx);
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
                        let group = page
                            .page
                            .as_ref()
                            .filter(|listed| !listed.title.is_empty())
                            .map(|listed| (listed.agent_id.clone(), listed.title.clone()));
                        let session_target = bench.chat_target(&agent);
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

    /// Reads every project's and session's pages held again, as after the core says one moved.
    pub(crate) fn pages_moved(&self, cx: &mut Context<Self>) {
        for folder in self.pages.listed.keys() {
            self.reload_pages(folder, self.target(), cx);
        }
        for agent in self.pages.session_listed.keys() {
            self.reload_session_pages(agent, self.chat_target(agent), cx);
        }
    }

    /// Reads the pages of the project in `folder` once, to keep them from then on.
    pub(crate) fn want_pages(&mut self, folder: &str, target: Target, cx: &mut Context<Self>) {
        if self.pages.listed.contains_key(folder) {
            return;
        }
        self.pages.listed.insert(folder.to_owned(), None);
        self.reload_pages(folder, target, cx);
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
            let matched = strip.tabs.iter().find(|tab| {
                let id_match = tab
                    .local_file
                    .as_deref()
                    .and_then(sikemux_base::pages::page_id_of)
                    == Some(page.id.as_str());
                let group_match = tab
                    .artifact_group
                    .as_ref()
                    .is_some_and(|(owner, title)| *owner == page.agent_id && *title == page.title);
                id_match || group_match
            });
            matched.map_or((false, false, false), |tab| (true, tab.pinned, tab.active))
        };

        if let Some(listed) = self.pages.session_listed_for(agent) {
            return listed
                .iter()
                .map(|page| {
                    let (is_open, is_pinned, is_active) = tab_state(page);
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
                        is_pinned,
                        is_active,
                    }
                })
                .collect();
        }

        let Some(strip) = strip else {
            return Vec::new();
        };
        strip
            .tabs
            .iter()
            .rev()
            .filter_map(|tab| {
                let id = sikemux_base::pages::page_id_of(tab.local_file.as_deref()?)?.to_owned();
                let listed = self.pages.page(&id);
                let title = listed
                    .map(|p| p.title.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| tab.title.clone());
                let agent_id = tab
                    .artifact_group
                    .as_ref()
                    .map(|(owner, _)| owner.clone())
                    .or_else(|| listed.map(|p| p.agent_id.clone()))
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
                    life: listed.map_or(PageLife::WithCall, |p| p.life),
                    shared: listed.and_then(|p| p.shared.clone()),
                    is_open: true,
                    is_pinned: tab.pinned,
                    is_active: tab.active,
                })
            })
            .collect()
    }

    fn reload_pages(&self, folder: &str, target: Target, cx: &mut Context<Self>) {
        let asked = target.request_typed::<call::ListPages>(PagesParams {
            project: folder.to_owned(),
            words: String::new(),
            agent: None,
        });
        let folder = folder.to_owned();
        cx.spawn(async move |bench, cx| {
            let Ok(pages) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                bench.pages.listed.insert(folder, Some(pages));
                bench.redraw_pages(cx);
            });
        })
        .detach();
    }

    fn reload_session_pages(&self, agent: &str, target: Target, cx: &mut Context<Self>) {
        let asked = target.request_typed::<call::ListPages>(PagesParams {
            project: String::new(),
            words: String::new(),
            agent: Some(agent.to_owned()),
        });
        let agent = agent.to_owned();
        cx.spawn(async move |bench, cx| {
            let Ok(pages) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                bench.pages.session_listed.insert(agent, Some(pages));
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
    }

    /// Keeps page `id` until the person lets it go, or lets it go again.
    pub(crate) fn keep_page(&self, id: &str, keep: bool, cx: &mut Context<Self>) {
        let keeping = self
            .target()
            .request_typed::<call::KeepPage>(KeepPageParams {
                id: id.to_owned(),
                keep,
            });
        let what = match keep {
            true => t!("The artifact was not kept"),
            false => t!("The artifact was not let go"),
        };
        let done = match keep {
            true => t!("Kept in Artifacts"),
            false => t!("Not kept · goes after 7 days"),
        };
        self.report(
            keeping,
            what,
            move |bench, _, cx| bench.notify(toast::info(done), cx),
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

/// How long Sikemux keeps a page, in a list's tight column: the time left, or when it was shown.
pub(crate) fn life_words(life: PageLife, shown_at: u64) -> String {
    match life {
        PageLife::Kept => ui::time::age(shown_at),
        PageLife::WithCall => t!("with its ask").into(),
        PageLife::Goes { at } => t!("{left} left", left = ui::time::left_short(at)),
    }
}

/// What an open page's Bookmark button says: how long the page has left, or that it is kept.
pub(crate) fn keep_label(life: PageLife) -> String {
    match life {
        PageLife::Kept => t!("Kept in Artifacts · press to let it go").into(),
        PageLife::WithCall => t!("Keep in Artifacts · goes a day after you answer").into(),
        PageLife::Goes { at } => {
            t!(
                "Keep in Artifacts · goes in {left}",
                left = ui::time::left_short(at)
            )
        }
    }
}
