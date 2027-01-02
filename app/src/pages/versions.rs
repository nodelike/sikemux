//! An artifact's versions: which snapshot a desk shows, the list its switcher offers, and loading
//! another one into the tab that shows it.

use gpui_kit::{Context, Task};
use sikemux_calls::call;
use sikemux_calls::harness::{ListedPage, PageParams, PageVersion, PageVersionsParams};

use super::Pages;
use crate::hosts::Place;
use crate::toast;
use crate::workbench::Workbench;

/// Where a snapshot stands among its artifact's versions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Standing {
    pub(crate) version: u64,
    pub(crate) versions: u64,
    pub(crate) latest_id: String,
    /// A newer version has replaced it.
    pub(crate) older: bool,
    pub(crate) shown_at: u64,
}

/// Whether a newer version has replaced `page`.
pub(super) fn superseded(page: &ListedPage) -> bool {
    !page.latest_id.is_empty() && page.latest_id != page.id
}

impl Pages {
    pub(crate) fn standing(&self, id: &str) -> Option<Standing> {
        let page = self.page(id)?;
        let older = superseded(page);
        let latest_id = if older { &page.latest_id } else { &page.id };
        Some(Standing {
            version: page.version,
            versions: page.versions,
            latest_id: latest_id.clone(),
            older,
            shown_at: page.shown_at,
        })
    }

    /// Snapshot `id`, when a newer version has replaced it.
    pub(crate) fn older_version(&self, id: &str) -> Option<&ListedPage> {
        self.older.get(id)
    }

    /// The id the lists hold snapshot `id`'s artifact under: its newest version's.
    pub(crate) fn listed_as<'a>(&'a self, id: &'a str) -> &'a str {
        match self.older.get(id) {
            Some(page) => &page.latest_id,
            None => id,
        }
    }

    /// Whether the versions of the artifact whose newest snapshot is `latest_id` were asked for.
    pub(crate) fn has_versions_of(&self, latest_id: &str) -> bool {
        self.versions.contains_key(latest_id)
    }

    /// Version `number` of the artifact snapshot `shown` belongs to, once its versions are read.
    pub(crate) fn version_numbered(&self, shown: &str, number: u64) -> Option<&PageVersion> {
        let latest_id = self.standing(shown)?.latest_id;
        let versions = self.versions.get(&latest_id)?.as_ref()?;
        versions.iter().find(|version| version.version == number)
    }
}

impl Workbench {
    /// Reads the versions of the artifact that snapshot `id` on `agent`'s desk belongs to, once
    /// for each newest one.
    pub(crate) fn want_page_versions(&mut self, agent: &str, id: &str, cx: &mut Context<Self>) {
        let Some(standing) = self.pages.standing(id) else {
            return;
        };
        if self.pages.versions.contains_key(&standing.latest_id) {
            return;
        }
        self.pages.versions.insert(standing.latest_id, None);
        self.read_page_versions(agent, id, cx).detach();
    }

    /// Reads them again, as when their menu opens.
    pub(crate) fn reload_page_versions(&mut self, agent: &str, id: &str, cx: &mut Context<Self>) {
        self.read_page_versions(agent, id, cx).detach();
    }

    fn read_page_versions(
        &mut self,
        agent: &str,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Task<Option<Vec<PageVersion>>> {
        let asked = self
            .chat_target(agent)
            .request_typed::<call::PageVersions>(PageVersionsParams { id: id.to_owned() });
        cx.spawn(async move |bench, cx| {
            let read = asked.await.ok()?;
            bench
                .update(cx, |bench, cx| {
                    let held = &mut bench.pages.versions;
                    held.retain(|newest, _| read.versions.iter().all(|one| one.id != *newest));
                    held.insert(read.latest_id, Some(read.versions.clone()));
                    bench.parts.redraw_stage(cx);
                    read.versions
                })
                .ok()
        })
    }

    /// Loads snapshot `id` into tab `tab` on `agent`'s desk, which shows another version of its
    /// artifact, leaving the tab's place and the keyboard focus as they are.
    pub(crate) fn show_page_version(
        &mut self,
        agent: &str,
        tab: &str,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        self.load_page_version(agent, tab, id, false, cx);
    }

    /// Loads the newest version of the artifact snapshot `latest_id` was last known to be.
    pub(crate) fn show_latest_version(
        &mut self,
        agent: &str,
        tab: &str,
        latest_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.load_page_version(agent, tab, latest_id, true, cx);
    }

    /// Loads version `number` of the artifact that tab `tab` on `agent`'s desk shows snapshot
    /// `shown` of.
    pub(crate) fn show_version_numbered(
        &mut self,
        agent: &str,
        tab: &str,
        shown: &str,
        number: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(version) = self.pages.version_numbered(shown, number) {
            let id = version.id.clone();
            return self.show_page_version(agent, tab, &id, cx);
        }
        let reading = self.read_page_versions(agent, shown, cx);
        let (agent, tab) = (agent.to_owned(), tab.to_owned());
        cx.spawn(async move |bench, cx| {
            let found = (reading.await.into_iter().flatten()).find(|one| one.version == number);
            let _ = bench.update(cx, |bench, cx| match found {
                Some(version) => bench.show_page_version(&agent, &tab, &version.id, cx),
                None => bench.notify(toast::error(t!("That version is gone")), cx),
            });
        })
        .detach();
    }

    fn load_page_version(
        &mut self,
        agent: &str,
        tab: &str,
        id: &str,
        newest: bool,
        cx: &mut Context<Self>,
    ) {
        let at = self.chat_target(agent);
        let local = matches!(at.place(), Place::This);
        let mut params = PageParams::new(id).without_picture();
        params.agent = Some(agent.to_owned());
        if local {
            params = params.without_html();
        }
        let asked = at.request_typed::<call::ReadPage>(params);
        let (agent, tab, id) = (agent.to_owned(), tab.to_owned(), id.to_owned());
        cx.spawn(async move |bench, cx| {
            let loaded = match asked.await {
                Ok(page) => {
                    let loading = bench.update(cx, |bench, cx| {
                        let listed = page.page.clone();
                        if let Some(newer) = listed.as_ref().filter(|it| newest && superseded(it)) {
                            bench.show_latest_version(&agent, &tab, &newer.latest_id, cx);
                            return None;
                        }
                        let title = listed.as_ref().map(|it| it.title.clone());
                        let group = listed.as_ref().and_then(super::artifact_group_key);
                        if let Some(listed) = listed {
                            bench.pages.upsert_page(at.place(), &agent, listed);
                            bench.redraw_pages(cx);
                        }
                        if !local {
                            bench.pages.record_staged_place(&id, at.place());
                        }
                        let files = bench.desks.update(cx, |desks, _| {
                            desks.follow_version(&agent, &tab, &id);
                            desks.page_files.clone()
                        });
                        Some(bench.swap_artifact_version(
                            &agent,
                            &tab,
                            title.unwrap_or_default(),
                            group,
                            cx,
                            move |_| async move { files.kept_url(&id, &page, local) },
                        ))
                    });
                    match loading {
                        Ok(Some(loading)) => loading.await,
                        _ => return,
                    }
                }
                Err(error) => Err(error),
            };
            if let Err(error) = loaded {
                let _ = bench.update(cx, |bench, cx| {
                    let note = t!("The version did not open: {error}", error = error);
                    bench.notify(toast::error(note), cx);
                });
            }
        })
        .detach();
    }

    /// Reads where each older version on a desk stands again, once the core at `place` says its
    /// pages changed: a newer version may have come.
    pub(super) fn reread_older_versions(&mut self, place: &Place, cx: &mut Context<Self>) {
        let shown: Vec<(String, String)> = (self.pages.on_desks.iter())
            .filter(|(agent, page, _)| {
                self.pages.older.contains_key(page) && self.chat_target(agent).place() == place
            })
            .map(|(agent, page, _)| (agent.clone(), page.clone()))
            .collect();
        for (agent, page) in shown {
            self.read_page_standing(&agent, &page, cx);
        }
    }

    /// Reads where snapshot `id` on `agent`'s desk stands among its artifact's versions.
    pub(crate) fn read_page_standing(&mut self, agent: &str, id: &str, cx: &mut Context<Self>) {
        let at = self.chat_target(agent);
        let params = PageParams::new(id).without_html().without_picture();
        let asked = at.request_typed::<call::ReadPage>(params);
        let agent = agent.to_owned();
        cx.spawn(async move |bench, cx| {
            let Ok(page) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                if let Some(listed) = page.page {
                    bench.pages.upsert_page(at.place(), &agent, listed);
                    bench.redraw_pages(cx);
                }
            });
        })
        .detach();
    }
}
