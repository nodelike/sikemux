//! Browser tabs, artifacts, zoom, export, and takeover actions on a desk.

use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, ElementId, IntoElement, SharedString, Task, Window,
};
use sikemux_browser::{BrowserManager, BrowserSnapshot};
use sikemux_calls::call;
use sikemux_pages::page_id_of;
use sikemux_view::calls::{CallFront, PersonCall};
use sikemux_view::layout::PaneKind;

use super::engine::{run, runtime};
use super::render::shown_address;
use super::{DeskItem, DeskKind, Opened, PAGE_WANTED_FOR};
use crate::toast;
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

/// The tab on a desk that shows `url`, which Open on its page brings forward.
pub(super) fn tab_showing<'a>(
    strip: &'a BrowserSnapshot,
    url: &str,
    file: Option<&Path>,
) -> Option<&'a str> {
    (strip.tabs.iter())
        .find(|tab| tab.url == url || (file.is_some() && tab.local_file.as_deref() == file))
        .map(|tab| tab.id.as_str())
}

/// Shows `url` on `agent`'s desk in the tab already showing its file, loaded again, or in a new
/// tab. `front` brings that tab in front of the desk's others, as a new tab always comes.
pub(crate) async fn show_once(
    engine: &BrowserManager,
    agent: &str,
    url: &str,
    front: bool,
) -> Result<String, String> {
    let file = engine.file_of(url);
    let open = (engine.snapshot(agent).ok())
        .and_then(|strip| tab_showing(&strip, url, file.as_deref()).map(str::to_owned));
    let Some(tab) = open else {
        return (engine.open_tab(agent, Some(url)).await).map_err(|error| error.to_string());
    };
    engine.reload_tab_at(agent, &tab, Some(url));
    if front {
        engine
            .switch_tab(agent, &tab)
            .map_err(|error| error.to_string())?;
    }
    Ok(tab)
}

/// Which tab on a desk an artifact loads into.
struct ArtifactTab {
    pin: bool,
    reuse_preview: bool,
    preserve_tab: Option<String>,
    into_tab: Option<String>,
}

impl Workbench {
    /// A new page on the nearest agent's desk, opening `@Chief` first when the project has no open
    /// agent tab yet.
    pub fn new_front_page(&mut self, cx: &mut Context<Self>) {
        if let Some((tab, view, agent)) = self.front_agent() {
            return self.open_desk_page(&tab, &view, &agent, cx);
        }
        if let Some((agent, (strip, tab, view))) = self.latest_here() {
            self.activate_tab(&strip, &tab, cx);
            return self.open_desk_page(&tab, &view, &agent, cx);
        }
        let Some(project) = self.project().map(|project| project.id.clone()) else {
            let _ = self.bring_latest(None, cx);
            return;
        };
        let Some((target, project)) = self.work_target(self.place(), &project, cx) else {
            return;
        };
        let opening =
            target.request_typed::<call::OpenChief>(sikemux_calls::chief::OpenChiefParams {
                project: project.clone(),
            });
        cx.spawn(async move |bench, cx| match opening.await {
            Ok(opened) => {
                target.call_typed::<call::OpenTab>(sikemux_view::layout::OpenTab::new(
                    sikemux_view::layout::At::project(&project),
                    PaneKind::Agent,
                    opened.agent_id.clone(),
                ));
                let _ = bench.update(cx, |bench, cx| {
                    bench.desks.update(cx, |desks, _| {
                        desks.new_page_wanted = Some((opened.agent_id, Instant::now()));
                    });
                    bench.fulfill_new_page(cx);
                });
            }
            Err(error) => {
                let note = toast::error(t!("@Chief did not open: {error}", error = error));
                let _ = bench.update(cx, |bench, cx| bench.notify(note, cx));
            }
        })
        .detach();
    }

    fn open_desk_page(&mut self, tab: &str, view: &str, agent: &str, cx: &mut Context<Self>) {
        self.desks
            .update(cx, |desks, cx| desks.turn_to_pages(agent, cx));
        match (self.desk_of(tab, agent), self.strip()) {
            (Some(desk), _) if self.panes.shutting(&desk) => {
                self.panes.slide_view(&desk, true);
                self.parts.redraw_stage(cx);
            }
            (None, Some(strip)) => {
                self.split_desk(&self.target(), &strip, tab, view, agent, false);
            }
            _ => {}
        }
        self.new_page(agent, cx);
    }

    pub(crate) fn fulfill_new_page(&mut self, cx: &mut Context<Self>) {
        let Some((agent, at)) = self.desks.read(cx).new_page_wanted.clone() else {
            return;
        };
        if at.elapsed() > PAGE_WANTED_FOR {
            self.desks
                .update(cx, |desks, _| desks.new_page_wanted = None);
            return;
        }
        let Some((strip, tab, view)) = self.agent_place(&agent) else {
            return;
        };
        self.desks
            .update(cx, |desks, _| desks.new_page_wanted = None);
        self.activate_tab(&strip, &tab, cx);
        self.open_desk_page(&tab, &view, &agent, cx);
    }

    /// The front agent, while its desk is open on its pages.
    pub(crate) fn front_pages(&self, cx: &App) -> Option<String> {
        let (tab, _, agent) = self.front_agent()?;
        self.desk_of(&tab, &agent)?;
        (self.stored_desk_kind(&agent, cx) == DeskKind::Pages).then_some(agent)
    }

    pub(crate) fn set_desk_zoom(
        &mut self,
        owner: &str,
        tab_id: &str,
        zoom: f64,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        engine.set_zoom(owner, tab_id, zoom);
        self.parts.redraw_stage(cx);
    }

    pub(crate) fn step_desk_zoom(
        &mut self,
        owner: &str,
        tab_id: &str,
        delta: f64,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let current = engine.zoom(owner, tab_id);
        engine.set_zoom(owner, tab_id, current + delta);
        self.parts.redraw_stage(cx);
    }

    /// Zooms the focused desk page when Cmd+=/Cmd+-/Cmd+0 is pressed while a browser/artifact
    /// pane holds keyboard focus.
    pub(crate) fn zoom_focused_desk_page(
        &mut self,
        grow: Option<bool>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(agent) = self.focused_desk(window, cx) else {
            return false;
        };
        if self.stored_desk_kind(&agent, cx) != DeskKind::Pages {
            return false;
        }
        let target = {
            let desks = self.desks.read(cx);
            desks.displayed_page(&agent).map(|displayed| {
                (
                    displayed.owner(&agent).to_owned(),
                    displayed.tab().id.clone(),
                )
            })
        };
        let Some((owner, tab_id)) = target else {
            return false;
        };
        match grow {
            Some(true) => self.step_desk_zoom(&owner, &tab_id, 0.15, cx),
            Some(false) => self.step_desk_zoom(&owner, &tab_id, -0.15, cx),
            None => self.set_desk_zoom(&owner, &tab_id, 1.0, cx),
        }
        true
    }

    pub(crate) fn export_desk_png(
        &mut self,
        owner: &str,
        tab_id: &str,
        title: &str,
        full_page: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let folder = crate::ui::path::export_folder();
        let suggested = format!("{}.png", safe_export_stem(title));
        let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
        let (owner, tab_id) = (owner.to_owned(), tab_id.to_owned());
        let bench = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let captured = run(async move { engine.export_png(&owner, &tab_id, full_page).await })
                .await
                .unwrap_or_else(|| Err("PNG export did not run".into()));
            let written = captured.and_then(|bytes| {
                std::fs::write(&path, bytes)
                    .map(|()| path)
                    .map_err(|error| format!("Could not save PNG: {error}"))
            });
            cx.update(|cx| {
                let note = match written {
                    Ok(path) => {
                        let name = path
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        toast::success(t!("Saved {name}", name = name))
                    }
                    Err(error) => toast::error(error),
                };
                toast::show(&bench, note, cx);
            });
        })
        .detach();
    }

    pub(crate) fn copy_desk_png(
        &mut self,
        owner: &str,
        tab_id: &str,
        full_page: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let (owner, tab_id) = (owner.to_owned(), tab_id.to_owned());
        let bench = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let captured = run(async move { engine.export_png(&owner, &tab_id, full_page).await })
                .await
                .unwrap_or_else(|| Err("PNG capture did not run".into()));
            cx.update(|cx| match captured {
                Ok(bytes) => {
                    let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, bytes);
                    cx.write_to_clipboard(ClipboardItem::new_image(&image));
                    toast::show(&bench, toast::success(t!("Copied PNG to clipboard")), cx);
                }
                Err(error) => toast::show(&bench, toast::error(error), cx),
            });
        })
        .detach();
    }

    pub(crate) fn export_desk_pdf(
        &mut self,
        owner: &str,
        tab_id: &str,
        title: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let folder = crate::ui::path::export_folder();
        let suggested = format!("{}.pdf", safe_export_stem(title));
        let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
        let (owner, tab_id) = (owner.to_owned(), tab_id.to_owned());
        let bench = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let captured = run(async move { engine.export_pdf(&owner, &tab_id).await })
                .await
                .unwrap_or_else(|| Err("PDF export did not run".into()));
            let written = captured.and_then(|bytes| {
                std::fs::write(&path, bytes)
                    .map(|()| path)
                    .map_err(|error| format!("Could not save PDF: {error}"))
            });
            cx.update(|cx| {
                let note = match written {
                    Ok(path) => {
                        let name = path
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        toast::success(t!("Saved {name}", name = name))
                    }
                    Err(error) => toast::error(error),
                };
                toast::show(&bench, note, cx);
            });
        })
        .detach();
    }

    /// The file the front agent's desk shows, while it is open on its pages.
    pub(crate) fn desk_file(&self, cx: &App) -> Option<PathBuf> {
        match self.desks.read(cx).front.get(&self.front_pages(cx)?)? {
            DeskItem::File(path) => Some(path.clone()),
            _ => None,
        }
    }

    /// Closes what the desk holding the keys shows, its page or its simulator, and says whether
    /// it had one to close; elsewhere, ⌘W closes the tab as it would anywhere else.
    pub fn close_shown_page(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let item_desk = self.front_agent().and_then(|(tab, _, agent)| {
            let desk = self.desk_of(&tab, &agent)?;
            let keys_in_item = match self.desks.read(cx).front.get(&agent) {
                Some(DeskItem::File(path)) => self.editors.read(cx).has_keys(path, window, cx),
                Some(DeskItem::Terminal { place, session, .. }) => {
                    crate::terminal::focused(self) == Some(self.terminals.key(place, *session))
                }
                _ => false,
            };
            (keys_in_item || self.panes.focused.as_deref() == Some(desk.as_str())).then_some(agent)
        });
        if let Some(agent) = item_desk {
            if let Some(item) = self.desks.read(cx).front.get(&agent).cloned() {
                self.close_desk_item(&agent, item, cx);
                return true;
            }
        }
        let Some(agent) = self.focused_desk(window, cx) else {
            return false;
        };
        match self.stored_desk_kind(&agent, cx) {
            DeskKind::Calls if self.go_back_on_desk(&agent, cx) => true,
            DeskKind::Simulator | DeskKind::Calls | DeskKind::Tasks => {
                self.desks
                    .update(cx, |desks, cx| desks.show_kind(&agent, DeskKind::Pages, cx));
                true
            }
            _ => {
                let Some((owner, page)) = self
                    .desks
                    .read(cx)
                    .displayed_page(&agent)
                    .map(|page| (page.owner(&agent).to_owned(), page.tab().id.clone()))
                else {
                    return false;
                };
                self.with_engine(cx, |engine| engine.close_tab_by_person(&owner, &page));
                true
            }
        }
    }

    /// Floats the nearest desk's address over its page, all of it selected to type over,
    /// opening the desk on its pages, with a blank one when it has none.
    pub fn focus_front_address(&mut self, cx: &mut Context<Self>) {
        let Some((tab, view, agent)) = self.nearest_agent(cx) else {
            return;
        };
        self.desks
            .update(cx, |desks, cx| desks.turn_to_pages(&agent, cx));
        match (self.desk_of(&tab, &agent), self.strip()) {
            (Some(desk), _) if self.panes.shutting(&desk) => {
                self.panes.slide_view(&desk, true);
                self.parts.redraw_stage(cx);
            }
            (None, Some(strip)) => {
                self.split_desk(&self.target(), &strip, &tab, &view, &agent, false);
            }
            _ => {}
        }
        self.open_first_page(&agent, cx);
        self.desks.update(cx, |desks, cx| {
            desks.address_wanted = Some(agent);
            cx.notify();
        });
    }

    /// Steps through the pages of the desk holding the keys, and says whether one does.
    pub fn step_desk_page(&self, by: i32, window: &Window, cx: &App) -> bool {
        let Some(agent) = self
            .focused_desk(window, cx)
            .filter(|agent| self.stored_desk_kind(agent, cx) == DeskKind::Pages)
        else {
            return false;
        };
        let desks = self.desks.read(cx);
        let mut ids: Vec<String> = desks
            .strips
            .get(&agent)
            .into_iter()
            .flat_map(|strip| strip.tabs.iter().map(|tab| tab.id.clone()))
            .collect();
        if let Some(projected) = desks.projected.get(&agent) {
            ids.extend(projected.iter().map(|item| item.tab.id.clone()));
        }
        if ids.is_empty() {
            return false;
        }
        let active_id = desks
            .displayed_page(&agent)
            .map(|page| page.tab().id.clone());
        let at = active_id
            .as_deref()
            .and_then(|active| ids.iter().position(|id| id == active))
            .unwrap_or(0) as i32;
        let Some(next) = ids.get((at + by).rem_euclid(ids.len() as i32) as usize) else {
            return false;
        };
        self.with_engine(cx, |engine| engine.switch_tab(&agent, next));
        true
    }

    pub fn reload_front_page(&self, cx: &App) {
        if let Some(agent) = self.front_pages(cx) {
            let target = self
                .desks
                .read(cx)
                .displayed_page(&agent)
                .map(|page| (page.owner(&agent).to_owned(), page.tab().id.clone()));
            match target {
                Some((owner, tab_id)) => {
                    self.with_engine(cx, |engine| engine.reload_tab_by_id(&owner, &tab_id))
                }
                None => self.with_engine(cx, |engine| engine.reload(&agent)),
            }
        }
    }

    /// Steps the front desk's page back or forward through its history. An artifact has none, and
    /// a page at its first one goes back to where it was opened from.
    pub fn step_front_page(&mut self, by: i32, cx: &mut Context<Self>) {
        let Some(agent) = self.front_pages(cx) else {
            return;
        };
        let target = self.desks.read(cx).displayed_page(&agent).map(|page| {
            let tab = page.tab();
            let at_first = by < 0 && !tab.can_go_back;
            (
                page.owner(&agent).to_owned(),
                tab.id.clone(),
                tab.is_artifact(),
                at_first,
            )
        });
        match target {
            Some((.., true, _)) => self.step_visit(by as isize, cx),
            Some((.., true)) if self.go_back_on_desk(&agent, cx) => {}
            Some((owner, tab_id, ..)) => {
                self.with_engine(cx, |engine| engine.history_tab(&owner, &tab_id, by))
            }
            None => self.with_engine(cx, |engine| engine.history(&agent, by)),
        }
    }

    /// A desk opened on an agent with no pages starts on a blank one, ready for an address.
    pub(super) fn open_first_page(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        if self
            .desks
            .read(cx)
            .strips
            .get(agent)
            .is_some_and(|strip| !strip.tabs.is_empty())
        {
            return;
        }
        if self.desk_kind(agent, cx) == DeskKind::Pages {
            self.desks.update(cx, |desks, cx| {
                desks.address_wanted = Some(agent.to_owned());
                cx.notify();
            });
        }
        let agent = agent.to_owned();
        let profile = self.default_tab_profile_for_agent(&agent);
        runtime().spawn(async move {
            match engine
                .open_tab_in_profile(&agent, None, None, true, false, profile)
                .await
            {
                Ok(tab_id) => engine.keep(&agent, &tab_id),
                Err(error) => eprintln!("sikemux: the desk could not open a page: {error}"),
            }
        });
    }

    /// Opens `url` in a new page on `agent`'s desk, bringing the agent and its desk to the
    /// front. Answers false when this window has no browser, so the caller can open it elsewhere.
    pub fn open_on_desk(&mut self, agent: &str, url: &str, cx: &mut Context<Self>) -> bool {
        if self.desks.read(cx).engine.is_none() {
            return false;
        }
        self.bring_pages_forward(agent, None, cx);
        self.show_on_desk(agent, url, cx)
    }

    /// Brings the agent and its desk's pages to the front for `to`, with the page wanted in the
    /// keys.
    pub(crate) fn bring_pages_forward(
        &mut self,
        agent: &str,
        to: Option<Opened>,
        cx: &mut Context<Self>,
    ) {
        self.note_trail(agent, to, cx);
        self.turn_desk_to_pages(agent, cx);
    }

    fn turn_desk_to_pages(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.bring_for_desk(agent, cx);
        self.desks.update(cx, |desks, cx| {
            desks.turn_to_pages(agent, cx);
            desks.want_page_focused(agent);
        });
    }

    /// Brings forward the tab on `agent`'s desk that shows the HTML file at `path` as a page,
    /// or opens one, as the person's.
    pub(crate) fn open_html_in_tab(&mut self, agent: &str, path: PathBuf, cx: &mut Context<Self>) {
        let opened = self.bring_page_forward(agent, cx, move |engine| {
            let url = engine.local_file_url(&path);
            async move { url }
        });
        self.say_if_it_failed(opened, cx);
    }

    fn say_if_it_failed(&self, opened: Task<Result<(), String>>, cx: &mut Context<Self>) {
        cx.spawn(async move |bench, cx| {
            if let Err(error) = opened.await {
                let _ = bench.update(cx, |bench, cx| bench.notify(toast::error(error), cx));
            }
        })
        .detach();
    }

    pub(crate) fn bring_artifact_forward<Url>(
        &mut self,
        agent: &str,
        title: String,
        group: Option<(String, String)>,
        pin: bool,
        cx: &mut Context<Self>,
        url: impl FnOnce(&BrowserManager) -> Url,
    ) -> Task<Result<(), String>>
    where
        Url: std::future::Future<Output = Result<String, String>> + Send + 'static,
    {
        let preserve_tab = self.protected_preview_artifact_tab(agent, cx);
        self.turn_desk_to_pages(agent, cx);
        self.ensure_desk_open(agent, cx);
        cx.notify();
        let into = ArtifactTab {
            pin,
            reuse_preview: preserve_tab.is_none(),
            preserve_tab,
            into_tab: None,
        };
        self.open_artifact_tab(agent, title, group, into, cx, url)
    }

    /// Loads the artifact at `url` into tab `tab` on `agent`'s desk in place of the version of
    /// it there, leaving the desk and the keyboard focus as they are.
    pub(crate) fn swap_artifact_version<Url>(
        &mut self,
        agent: &str,
        tab: &str,
        title: String,
        group: Option<(String, String)>,
        cx: &mut Context<Self>,
        url: impl FnOnce(&BrowserManager) -> Url,
    ) -> Task<Result<(), String>>
    where
        Url: std::future::Future<Output = Result<String, String>> + Send + 'static,
    {
        let into = ArtifactTab {
            pin: false,
            reuse_preview: false,
            preserve_tab: None,
            into_tab: Some(tab.to_owned()),
        };
        self.open_artifact_tab(agent, title, group, into, cx, url)
    }

    fn open_artifact_tab<Url>(
        &self,
        agent: &str,
        title: String,
        group: Option<(String, String)>,
        into: ArtifactTab,
        cx: &App,
        url: impl FnOnce(&BrowserManager) -> Url,
    ) -> Task<Result<(), String>>
    where
        Url: std::future::Future<Output = Result<String, String>> + Send + 'static,
    {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return Task::ready(Err("this window has no browser".to_owned()));
        };
        let (agent, url) = (agent.to_owned(), url(&engine));
        let shown = runtime().spawn(async move {
            let url = url.await?;
            engine
                .open_artifact(
                    &agent,
                    sikemux_browser::ArtifactOpen {
                        url: &url,
                        title: &title,
                        group,
                        front: true,
                        pin: into.pin,
                        update_existing_only: false,
                        reuse_preview: into.reuse_preview,
                        preserve_tab_id: into.preserve_tab.as_deref(),
                        into_tab: into.into_tab.as_deref(),
                    },
                )
                .await
                .map_err(|error| error.to_string())?;
            Ok(())
        });
        cx.background_executor()
            .spawn(async move { shown.await.unwrap_or_else(|error| Err(error.to_string())) })
    }

    pub(crate) fn set_tab_pinned(
        &mut self,
        agent: &str,
        tab: &str,
        title: &str,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        let (engine, artifact_page_id) = {
            let desks = self.desks.read(cx);
            let page_id = desks
                .live_tab(agent, tab)
                .and_then(|t| t.local_file.as_deref())
                .and_then(sikemux_pages::page_id_of)
                .map(str::to_owned);
            (desks.engine.clone(), page_id)
        };
        let Some(engine) = engine else {
            return;
        };
        if let Err(error) = engine.set_pinned(agent, tab, pinned) {
            eprintln!("sikemux: the desk's browser refused: {error}");
            return;
        }
        if let Some(page_id) = artifact_page_id {
            self.pin_page_in_core(&page_id, pinned, false, cx);
        }
        let note = if pinned {
            if title.is_empty() {
                t!("Pinned").to_owned()
            } else {
                t!("Pinned · {title}", title = title)
            }
        } else {
            t!("Unpinned").to_owned()
        };
        self.notify(toast::info(note), cx);
    }

    pub(crate) fn close_other_desk_tabs(
        &self,
        agent: &str,
        keep_tab: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        match engine.close_other_tabs(agent, keep_tab) {
            Ok(0) => self.notify(toast::info(t!("No other tabs to close")), cx),
            Ok(1) => self.notify(toast::info(t!("Closed 1 other tab")), cx),
            Ok(count) => self.notify(
                toast::info(t!("Closed {count} other tabs", count = count)),
                cx,
            ),
            Err(error) => eprintln!("sikemux: the desk's browser refused: {error}"),
        }
    }

    pub(crate) fn close_unpinned_desk_artifacts(&self, agent: &str, cx: &mut Context<Self>) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        match engine.close_unpinned_artifacts(agent) {
            Ok(0) => self.notify(toast::info(t!("No unpinned artifacts")), cx),
            Ok(1) => self.notify(toast::info(t!("Closed 1 unpinned artifact")), cx),
            Ok(count) => self.notify(
                toast::info(t!("Closed {count} unpinned artifacts", count = count)),
                cx,
            ),
            Err(error) => eprintln!("sikemux: the desk's browser refused: {error}"),
        }
    }

    /// Returns `(has_unpinned_artifact_tabs, other_browser_tabs_count)` for `agent`'s desk.
    pub(crate) fn desk_artifact_tab_counts(
        &self,
        agent: &str,
        keep_tab: Option<&str>,
        cx: &App,
    ) -> (bool, usize) {
        let desks = self.desks.read(cx);
        let Some(strip) = desks.strips.get(agent) else {
            return (false, 0);
        };
        let has_unpinned = strip
            .tabs
            .iter()
            .any(|tab| !tab.pinned && tab.is_artifact());
        let others = match keep_tab {
            Some(keep) => strip.tabs.iter().filter(|tab| tab.id != keep).count(),
            None => strip.tabs.len().saturating_sub(1),
        };
        (has_unpinned, others)
    }

    pub(crate) fn bring_page_forward<Url>(
        &mut self,
        agent: &str,
        cx: &mut Context<Self>,
        url: impl FnOnce(&BrowserManager) -> Url,
    ) -> Task<Result<(), String>>
    where
        Url: std::future::Future<Output = Result<String, String>> + Send + 'static,
    {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return Task::ready(Err("this window has no browser".to_owned()));
        };
        self.bring_pages_forward(agent, None, cx);
        self.ensure_desk_open(agent, cx);
        cx.notify();
        let (desk, url) = (agent.to_owned(), url(&engine));
        let (told, tab) = tokio::sync::oneshot::channel();
        let shown = runtime().spawn(async move {
            let url = url.await?;
            let tab = show_once(&engine, &desk, &url, true).await?;
            engine.keep(&desk, &tab);
            let _ = told.send(tab);
            Ok(())
        });
        self.lead_to_tab(agent, runtime().spawn(async move { tab.await.ok() }), cx);
        cx.background_executor()
            .spawn(async move { shown.await.unwrap_or_else(|error| Err(error.to_string())) })
    }

    /// Opens `url` in a new page on `agent`'s desk, leaving the tab in front where it is.
    pub fn show_on_desk(&mut self, agent: &str, url: &str, cx: &mut Context<Self>) -> bool {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return false;
        };
        self.desks.update(cx, |desks, cx| {
            desks.cancel_opening_artifact(agent, cx);
            desks.turn_to_pages(agent, cx);
        });
        self.ensure_desk_open(agent, cx);
        let profile = self.default_tab_profile_for_agent(agent);
        let (desk, url) = (agent.to_owned(), url.to_owned());
        let opening = runtime().spawn(async move {
            (engine
                .open_tab_in_profile(&desk, Some(&url), None, true, false, profile)
                .await)
                .inspect_err(|error| {
                    eprintln!(
                        "sikemux: the desk could not open {}: {error}",
                        redacted_url(&url)
                    );
                })
                .ok()
        });
        self.lead_to_tab(agent, opening, cx);
        true
    }

    /// Opens a blank page on the agent's desk with its address floating, ready to type.
    pub(super) fn new_page(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let agent = agent.to_owned();
        let profile = self.default_tab_profile_for_agent(&agent);
        self.desks.update(cx, |desks, cx| {
            desks.cancel_opening_artifact(&agent, cx);
            desks.address_wanted = Some(agent.clone());
            cx.notify();
        });
        runtime().spawn(async move {
            match engine
                .open_tab_in_profile(&agent, None, None, true, false, profile)
                .await
            {
                Ok(tab_id) => engine.keep(&agent, &tab_id),
                Err(error) => eprintln!("sikemux: the desk could not open a page: {error}"),
            }
        });
    }

    /// Opens the latest tab closed on the desk in front again.
    pub fn reopen_front_page(&self, cx: &App) {
        let Some((_, _, agent)) = self.front_agent() else {
            return;
        };
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        runtime().spawn(async move {
            if let Err(error) = engine.reopen_closed(&agent).await {
                eprintln!("sikemux: the desk could not open a closed page again: {error}");
            }
        });
    }

    pub(super) fn front_page<'a>(
        &self,
        agent: &str,
        cx: &'a App,
    ) -> Option<&'a sikemux_browser::BrowserTab> {
        self.desks
            .read(cx)
            .displayed_page(agent)
            .map(|page| page.tab())
    }

    /// The title of artifact `page` on the agent's desk.
    pub(crate) fn page_title(&self, agent: &str, page: &str, cx: &App) -> Option<String> {
        let desks = self.desks.read(cx);
        let mut tabs = desks.strips.get(agent)?.tabs.iter();
        let holds = |tab: &sikemux_browser::BrowserTab| {
            (tab.local_file.as_deref()).and_then(page_id_of) == Some(page)
        };
        tabs.find(|tab| holds(tab)).map(|tab| tab.title.clone())
    }

    /// The artifact in front of the agent's desk.
    pub(crate) fn page_on_desk(&self, agent: &str, cx: &App) -> Option<String> {
        if self.desk_kind(agent, cx) != DeskKind::Pages {
            return None;
        }
        let file = self.front_page(agent, cx)?.local_file.as_deref()?;
        page_id_of(file).map(str::to_owned)
    }

    /// The composer floating over the artifact in tab `tab_id` of `agent`'s desk, when that
    /// artifact is the one shown.
    pub(crate) fn artifact_composer(&self, agent: &str, tab_id: &str, cx: &App) -> Option<String> {
        let tab = self.desks.read(cx).live_tab(agent, tab_id)?;
        let page = page_id_of(tab.local_file.as_deref()?)?;
        if self.page_on_desk(agent, cx).as_deref() != Some(page) {
            return None;
        }
        Some(crate::calls::reply::page_owner(page, agent))
    }

    /// Hands words picked on the artifact in `tab_id` to the composer under it as a quote, with
    /// the keys in its draft for a note on them.
    pub(crate) fn quote_on_page(
        &mut self,
        agent: &str,
        tab_id: &str,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self.artifact_composer(agent, tab_id, cx) else {
            return;
        };
        let Some(crate::calls::reply::About::Page { id, .. }) =
            crate::calls::reply::About::of(&owner)
        else {
            return;
        };
        let uri = format!(
            "{}{id}/{}",
            sikemux_view::chat::QUOTE_URI,
            uuid::Uuid::new_v4().simple()
        );
        let title = self.page_title(agent, id, cx).unwrap_or_default();
        let title = format!("Quoted from the artifact \"{title}\" (page id {id})");
        self.quote_inline(&owner, uri, &title, words.trim(), window, cx);
    }

    pub(crate) fn page_has_draft(&self, page_id: &str, agent: &str, cx: &App) -> bool {
        let owner = crate::calls::reply::page_owner(page_id, agent);
        if self
            .composing(&owner)
            .is_some_and(|composing| !composing.is_empty(cx))
        {
            return true;
        }
        let key = sikemux_view::chat::page_draft_key(page_id);
        self.feeds
            .this
            .drafts
            .as_ref()
            .and_then(|drafts| drafts.get(&key))
            .is_some_and(|draft| {
                !draft.text.is_empty() || draft.extra.as_ref().is_some_and(|e| !e.is_empty())
            })
    }

    pub(crate) fn artifact_composer_busy(&self, agent: &str, incoming_id: &str, cx: &App) -> bool {
        let focused_other = self.chats.replies.iter().any(|(owner, composing)| {
            composing.focused
                && matches!(
                    crate::calls::reply::About::of(owner),
                    Some(crate::calls::reply::About::Page { id, agent: a })
                        if a == agent && id != incoming_id
                )
        });
        if focused_other {
            return true;
        }
        self.page_on_desk(agent, cx).is_some_and(|shown_id| {
            shown_id != incoming_id && self.page_has_draft(&shown_id, agent, cx)
        })
    }

    fn protected_preview_artifact_tab(&self, agent: &str, cx: &App) -> Option<String> {
        let strip = self.desks.read(cx).strips.get(agent)?;
        strip.tabs.iter().find_map(|tab| {
            if !tab.preview || tab.pinned {
                return None;
            }
            let page_id = tab.local_file.as_deref().and_then(page_id_of)?;
            let owner = crate::calls::reply::page_owner(page_id, agent);
            let focused = self.composing(&owner).is_some_and(|c| c.focused);
            (focused || self.page_has_draft(page_id, agent, cx)).then(|| tab.id.clone())
        })
    }

    pub(super) fn front_url<'a>(&self, agent: &str, cx: &'a App) -> Option<&'a str> {
        self.front_page(agent, cx).map(|tab| tab.url.as_str())
    }

    /// Opens what was typed in the agent's address, or reloads the page when it is unchanged.
    pub(super) fn go_typed(&self, agent: &str, input: &str, cx: &App) {
        let Some((owner, tab_id, unchanged, projected)) =
            self.desks.read(cx).displayed_page(agent).map(|page| {
                let tab = page.tab();
                (
                    page.owner(agent).to_owned(),
                    tab.id.clone(),
                    input.is_empty() || shown_address(tab) == input,
                    page.projected().is_some(),
                )
            })
        else {
            return self.open_typed(agent, input, cx);
        };
        match (unchanged, projected) {
            (true, true) => self.with_engine(cx, |engine| engine.reload_tab_by_id(&owner, &tab_id)),
            (false, true) => self.with_engine(cx, |engine| {
                engine.navigate_tab(&owner, &tab_id, input).map(drop)
            }),
            (true, false) => self.with_engine(cx, |engine| engine.reload(agent)),
            (false, false) => self.with_engine(cx, |engine| engine.navigate_typed(agent, input)),
        }
    }

    /// The non-default browser profile name for `profile_id`, or `None` when default/unknown.
    pub(crate) fn non_default_profile_name(&self, profile_id: Option<&str>) -> Option<String> {
        let id = profile_id?;
        if id.is_empty() || id == sikemux_view::browser_profiles::DEFAULT_PROFILE_ID {
            return None;
        }
        let global = self.global_default_browser_profile();
        let profile = self.browser_profile_by_id(id)?;
        (profile.id != global.id).then_some(profile.name)
    }

    /// Projects the live child tab attached to `call_id` onto the root desk with zero reload,
    /// falling back to opening the URL in the original profile only if the host tab is gone.
    pub(crate) fn take_over_call_tab(&mut self, call_id: &str, cx: &mut Context<Self>) {
        let Some((place, call)) = self.call_at(call_id) else {
            return;
        };
        if place != crate::hosts::Place::This {
            return;
        }
        let Some(call_tab) = call.tab.clone() else {
            return;
        };
        let shown_desk = self.desk_showing(&place, call);
        let desk = self.root_desk_of(&shown_desk).unwrap_or(shown_desk);
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let projected = engine.project_tab(&call_tab.tab_id, &desk).is_ok();
        let to = projected.then(|| Opened::Page(call_tab.tab_id.clone()));
        self.note_trail(&desk, to, cx);
        if projected {
            self.bring_for_desk(&desk, cx);
            self.desks.update(cx, |desks, cx| {
                desks.cancel_opening_artifact(&desk, cx);
                desks.turn_to_pages(&desk, cx);
                desks.want_page_focused(&desk);
            });
            self.ensure_desk_open(&desk, cx);
            self.read_strips(cx);
            self.parts.redraw_stage(cx);
            return;
        }
        let tab_profile = call_tab
            .profile_id
            .as_deref()
            .and_then(|id| self.browser_profile_by_id(id))
            .map(|profile| {
                let inherited = self.inherited_profile_for_agent(&desk);
                crate::browser_profiles::tab_profile_for(
                    &profile,
                    profile.id != inherited.profile.id,
                    None,
                )
            })
            .unwrap_or_else(|| self.default_tab_profile_for_agent(&call_tab.agent_id));
        self.bring_for_desk(&desk, cx);
        self.desks.update(cx, |desks, cx| {
            desks.cancel_opening_artifact(&desk, cx);
            desks.turn_to_pages(&desk, cx);
            desks.want_page_focused(&desk);
        });
        self.ensure_desk_open(&desk, cx);
        let (desk_owned, url) = (desk.clone(), call_tab.url.clone());
        let opening = runtime().spawn(async move {
            (engine
                .open_tab_in_profile(&desk_owned, Some(&url), None, true, false, tab_profile)
                .await)
                .inspect_err(|error| {
                    eprintln!(
                        "sikemux: takeover fallback could not open {}: {error}",
                        redacted_url(&url)
                    );
                })
                .ok()
        });
        self.lead_to_tab(&desk, opening, cx);
        self.notify(
            toast::info(t!("Opened in a new tab — original tab had closed")),
            cx,
        );
    }

    /// Brings forward what the agent `call_id` is about had in front when it asked, its tab or its
    /// simulator, on that agent's own desk.
    pub(crate) fn open_call_front(&mut self, call_id: &str, cx: &mut Context<Self>) {
        let Some((place, call)) = self.call_at(call_id) else {
            return;
        };
        if place != crate::hosts::Place::This {
            return;
        }
        let Some(front) = call.front.clone() else {
            return;
        };
        match front {
            CallFront::Simulator { agent_id, .. } => {
                self.note_trail(&agent_id, Some(Opened::Kind(DeskKind::Simulator)), cx);
                self.bring_for_desk(&agent_id, cx);
                self.show_simulator(&agent_id, cx);
            }
            CallFront::Tab {
                agent_id,
                tab_id,
                url,
                ..
            } => {
                let open = self.desks.read(cx).live_tab(&agent_id, &tab_id).is_some();
                let desk = (self.opening_from_work()).unwrap_or_else(|| agent_id.clone());
                self.bring_pages_forward(&desk, open.then(|| Opened::Page(tab_id.clone())), cx);
                self.ensure_desk_open(&desk, cx);
                if open && desk != agent_id {
                    self.with_engine(cx, |engine| engine.project_tab(&tab_id, &desk));
                    self.read_strips(cx);
                } else if open {
                    self.with_engine(cx, |engine| engine.switch_tab(&agent_id, &tab_id));
                } else if self.show_on_desk(&desk, &url, cx) {
                    self.notify(
                        toast::info(t!("That tab had closed, so it opened again")),
                        cx,
                    );
                }
            }
        }
    }

    /// The open ask that handed the tab `tab_id` over.
    pub(super) fn takeover_ask(&self, tab_id: &str) -> Option<&PersonCall> {
        self.this_view()?.calls.iter().find(|call| {
            call.state == sikemux_view::calls::CallState::Open
                && call.tab.as_ref().is_some_and(|tab| tab.tab_id == tab_id)
        })
    }

    /// Resolves the open takeover ask for `tab_id` as done, releases projection and person locks,
    /// and notifies the person with toast feedback.
    pub(crate) fn finish_takeover(
        &mut self,
        call_id: Option<&str>,
        owner_agent_id: &str,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) {
        let who = self.agent_handle(owner_agent_id);
        let matched_call_id = call_id
            .map(str::to_owned)
            .or_else(|| self.takeover_ask(tab_id).map(|call| call.id.clone()));
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            if matched_call_id.is_some() {
                engine.unproject_tab(tab_id);
            } else {
                engine.release_takeover(tab_id);
            }
        }
        self.read_strips(cx);
        self.parts.redraw_stage(cx);
        if let Some(id) = matched_call_id {
            self.answer_call_done(&id, cx);
            let msg = match who {
                Some(who) => t!("Handed back to @{who} · carrying on", who = who),
                None => t!("Handed back · carrying on").to_owned(),
            };
            self.notify(toast::success(msg), cx);
        } else {
            let tab = self
                .desks
                .read(cx)
                .live_tab(owner_agent_id, tab_id)
                .cloned();
            let msg = match who {
                Some(who) => t!("Returned to @{who}", who = who),
                None => t!("Returned to the agent").to_owned(),
            };
            self.notify_tab_handed(owner_agent_id, tab_id, tab.as_ref(), None, msg, cx);
        }
    }

    /// Unprojects a borrowed tab back to its child desk without resolving the open ask.
    pub(crate) fn return_takeover_unfinished(
        &mut self,
        owner_agent_id: &str,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) {
        let who = self.agent_handle(owner_agent_id);
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            engine.unproject_tab(tab_id);
        }
        self.read_strips(cx);
        self.parts.redraw_stage(cx);
        let msg = match who {
            Some(who) => t!("Returned to @{who} unfinished", who = who),
            None => t!("Returned unfinished").to_owned(),
        };
        self.notify(toast::info(msg), cx);
    }

    /// Pulls a borrowed tab back to its owning child desk.
    pub(crate) fn return_borrowed_tab_here(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            engine.unproject_tab(tab_id);
        }
        self.read_strips(cx);
        self.parts.redraw_stage(cx);
    }

    /// Releases the person lock on a live tab and notifies its desk's agent to drive it.
    pub(crate) fn hand_tab_to_agent(
        &mut self,
        agent_id: &str,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            let _ = engine.release_takeover(tab_id);
        }
        self.read_strips(cx);
        self.parts.redraw_stage(cx);
        let tab = self.desks.read(cx).live_tab(agent_id, tab_id).cloned();
        let msg = match self.agent_handle(agent_id) {
            Some(who) => t!("Handed to @{who} · ready to drive", who = who),
            None => t!("Handed to agent · ready to drive").to_owned(),
        };
        self.notify_tab_handed(agent_id, tab_id, tab.as_ref(), None, msg, cx);
    }

    /// Transfers a live tab to another agent's desk without reloading or stealing focus.
    pub(crate) fn transfer_tab_to_agent(
        &mut self,
        from_agent_id: &str,
        tab_id: &str,
        to_agent_id: &str,
        cx: &mut Context<Self>,
    ) {
        let from_label = self
            .agent_handle(from_agent_id)
            .map(|who| format!("@{who}"));
        let handoff = sikemux_browser::TabHandoff {
            from_agent_id: from_agent_id.to_owned(),
            from_label,
            note: Some("Handed over by you".to_owned()),
            at_ms: sikemux_process::clock::epoch_ms(),
        };
        let transferred = if let Some(engine) = self.desks.read(cx).engine.clone() {
            let _ = engine.release_takeover(tab_id);
            match engine.transfer_tab(tab_id, to_agent_id, false, Some(handoff)) {
                Ok(tab) => Some(tab),
                Err(error) => {
                    self.notify(toast::error(error.to_string()), cx);
                    return;
                }
            }
        } else {
            None
        };
        self.read_strips(cx);
        self.parts.redraw_stage(cx);
        let tab =
            transferred.or_else(|| self.desks.read(cx).live_tab(to_agent_id, tab_id).cloned());
        let msg = match self.agent_handle(to_agent_id) {
            Some(who) => t!("Handed tab to @{who}", who = who),
            None => t!("Handed tab to agent").to_owned(),
        };
        self.notify_tab_handed(
            to_agent_id,
            tab_id,
            tab.as_ref(),
            Some(from_agent_id),
            msg,
            cx,
        );
    }

    fn notify_tab_handed(
        &self,
        agent_id: &str,
        tab_id: &str,
        tab: Option<&sikemux_browser::BrowserTab>,
        from_agent_id: Option<&str>,
        success_msg: String,
        cx: &mut Context<Self>,
    ) {
        let params = sikemux_calls::questions::HandBrowserTabParams {
            agent_id: agent_id.to_owned(),
            tab_id: tab_id.to_owned(),
            url: tab.map(|tab| tab.url.clone()).unwrap_or_default(),
            title: tab.map(|tab| tab.title.clone()).unwrap_or_default(),
            profile_id: tab.and_then(|tab| tab.profile_id.clone()),
            from_agent_id: from_agent_id.map(str::to_owned),
        };
        let told =
            crate::core::Target::here(&self.asks).request_typed::<call::HandBrowserTab>(params);
        cx.spawn(async move |bench, cx| {
            let result = told.await;
            let _ = bench.update(cx, |bench, cx| match result {
                Ok(()) => bench.notify(toast::success(success_msg), cx),
                Err(error) => bench.notify(toast::error(error), cx),
            });
        })
        .detach();
    }

    /// Opens what was typed in a new page, for a desk whose pages are all closed.
    pub(super) fn open_typed(&self, agent: &str, input: &str, cx: &App) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let (agent, input) = (agent.to_owned(), input.to_owned());
        let profile = self.default_tab_profile_for_agent(&agent);
        runtime().spawn(async move {
            let target = (!input.is_empty()).then_some(input.as_str());
            match engine
                .open_tab_in_profile(&agent, target, None, true, false, profile)
                .await
            {
                Ok(tab_id) => engine.keep(&agent, &tab_id),
                Err(error) => eprintln!(
                    "sikemux: the desk could not open {}: {error}",
                    redacted_url(&input)
                ),
            }
        });
    }

    /// The speaker a row or tab shows in place of its status mark while a page on `desk` makes
    /// sound; clicking it brings that page forward.
    pub(crate) fn sound_mark(
        &self,
        id: impl Into<SharedString>,
        desk: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.desks.read(cx).audible_tab(desk)?;
        let desk = desk.to_owned();
        let mark = ui::speaker_mark(ElementId::Name(id.into()), cx).clicks(cx.listener(
            move |bench, _, _, cx| {
                cx.stop_propagation();
                bench.go_to_sound(&desk, cx);
            },
        ));
        Some(mark.into_any_element())
    }

    /// Brings forward the page making sound on `desk`, opening its desk if it was shut.
    pub(crate) fn go_to_sound(&mut self, desk: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.desks.read(cx).audible_tab(desk).map(str::to_owned) else {
            return;
        };
        self.bring_pages_forward(desk, Some(Opened::Page(tab.clone())), cx);
        self.ensure_desk_open(desk, cx);
        self.with_engine(cx, |engine| engine.switch_tab(desk, &tab));
    }

    pub(crate) fn with_engine(
        &self,
        cx: &App,
        act: impl FnOnce(&BrowserManager) -> sikemux_browser::BrowserResult<()>,
    ) {
        if let Some(engine) = &self.desks.read(cx).engine {
            if let Err(error) = act(engine) {
                eprintln!("sikemux: the desk's browser refused: {error}");
            }
        }
    }
}

/// The quote of `words` from artifact `id`: a short chip for the person, every word for the agent.
pub(super) fn redacted_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return "the address".to_owned();
    };
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    {
        return "the address".to_owned();
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    format!("{scheme}://{host}")
}

fn safe_export_stem(title: &str) -> String {
    let cleaned: String = title
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ' ' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let compact = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .trim_matches('-')
        .to_lowercase();
    if compact.is_empty() {
        "artifact".to_owned()
    } else {
        compact.chars().take(60).collect()
    }
}
