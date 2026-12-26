//! ⌘P: every file in the project in front, ranked by name as the person types.

use crate::ui::Clicks;
use sikemux_calls::call;
use sikemux_calls::project_files::{
    ProjectFileRoot, ProjectFiles as ScannedFiles, ProjectFilesParams,
};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, uniform_list, AnyElement, App, AppContext, Context, Entity, FocusHandle,
    InteractiveElement, IntoElement, MouseButton, ParentElement, ScrollStrategy, Styled,
    Subscription, Task, UniformListScrollHandle, Window,
};

use crate::core::Target;
use crate::icons::Icon;
use crate::pages::find::{self, FoundPage, Searches};
use crate::theme::{self, Tokens, SPACE_2, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_MD, TEXT_SM};
use crate::ui;
use crate::ui::list_picker::{self, Choose, Close, Next, Previous};
use crate::workbench::Workbench;

const SHOWN: usize = 200;

pub fn install(cx: &mut App) {
    list_picker::bind("Finder > Input", list_picker::Tab::Steps, cx);
}

/// Every file of one project as the core last listed it, relative and byte-sorted.
#[derive(Default)]
pub struct ProjectFiles {
    pub project: Option<String>,
    scan: Option<u64>,
    pub files: Arc<Vec<String>>,
    pub roots: Arc<Vec<ProjectFileRoot>>,
    pub root_indices: Arc<Vec<u16>>,
    /// The project the answer on its way was asked for.
    asked: Option<String>,
}

impl ProjectFiles {
    /// Asks the core what changed since the scan held, or for the whole list of a new project.
    pub fn read(&mut self, project: Option<&str>, core: &Target) {
        let Some(project) = project else {
            *self = Self::default();
            return;
        };
        if self.project.as_deref() != Some(project) {
            *self = Self {
                project: Some(project.to_owned()),
                ..Self::default()
            };
        }
        self.asked = Some(project.to_owned());
        core.answer::<call::ProjectFiles>(
            crate::reads::Read::ProjectFiles,
            ProjectFilesParams {
                project: project.to_owned(),
                since: self.scan,
            },
        );
    }

    /// Whether the core has listed the project's files, even as none.
    pub fn listed(&self) -> bool {
        self.scan.is_some()
    }

    /// Takes the core's answer in, telling whether the list changed.
    pub fn answered(&mut self, answer: ScannedFiles) -> bool {
        if self.asked.take() != self.project {
            return false;
        }
        self.scan = Some(answer.scan_id);
        if !answer.roots.is_empty() || answer.files.is_some() {
            self.roots = Arc::new(answer.roots);
        }
        if let Some(files) = answer.files {
            let indices = answer
                .root_indices
                .filter(|indices| indices.len() == files.len())
                .unwrap_or_else(|| vec![0u16; files.len()]);
            self.files = Arc::new(files);
            self.root_indices = Arc::new(indices);
        } else if let (Some(added), Some(removed)) = (answer.added, answer.removed) {
            let added_indices = answer
                .added_root_indices
                .filter(|indices| indices.len() == added.len())
                .unwrap_or_else(|| vec![0u16; added.len()]);
            let (files, indices) = merged_indexed(
                &self.files,
                &self.root_indices,
                &added,
                &added_indices,
                &removed,
            );
            self.files = Arc::new(files);
            self.root_indices = Arc::new(indices);
        } else {
            return false;
        }
        true
    }

    /// The folder `entry` is in and its path there, in a project of several.
    pub fn root_of<'a>(&'a self, entry: &'a str) -> Option<(&'a ProjectFileRoot, &'a str)> {
        if self.roots.len() < 2 {
            return None;
        }
        self.roots.iter().find_map(|root| {
            let rest = entry.strip_prefix(root.prefix.as_deref()?)?;
            let inside = match rest {
                "" => rest,
                rest => rest.strip_prefix('/')?,
            };
            Some((root, inside))
        })
    }

    /// Where `entry`, a file or a folder, is on disk, once the core has named the project's folders.
    pub fn path_in_root(&self, entry: &str) -> Option<PathBuf> {
        if let [only] = self.roots.as_slice() {
            return Some(only.resolve(entry));
        }
        let (root, inside) = self.root_of(entry)?;
        Some(match inside {
            "" => PathBuf::from(&root.path),
            inside => Path::new(&root.path).join(inside),
        })
    }

    /// Resolves `entry` at `root_index` to its absolute path on disk, falling back to
    /// `project_path.join(entry)` for single-root or legacy responses.
    pub fn resolve_path(
        &self,
        project_path: &Path,
        entry: &str,
        root_index: Option<u16>,
    ) -> PathBuf {
        if let Some(root) = root_index.and_then(|idx| self.roots.get(idx as usize)) {
            return root.resolve(entry);
        }
        project_path.join(entry)
    }
}

/// `files` without `removed` and with `added`, all three sorted, keeping parallel `root_indices`.
fn merged_indexed(
    files: &[String],
    root_indices: &[u16],
    added: &[String],
    added_indices: &[u16],
    removed: &[String],
) -> (Vec<String>, Vec<u16>) {
    let mut out_files = Vec::with_capacity(files.len() + added.len());
    let mut out_indices = Vec::with_capacity(files.len() + added.len());
    let mut removed = removed.iter().peekable();
    let mut added = added.iter().zip(added_indices.iter().copied()).peekable();
    for (pos, file) in files.iter().enumerate() {
        let idx = root_indices.get(pos).copied().unwrap_or(0);
        while removed.next_if(|path| *path < file).is_some() {}
        if removed.next_if(|path| *path == file).is_some() {
            continue;
        }
        while let Some((path, add_idx)) = added.next_if(|(path, _)| *path < file) {
            if out_files.last() != Some(path) {
                out_files.push(path.clone());
                out_indices.push(add_idx);
            }
        }
        if out_files.last() != Some(file) {
            out_files.push(file.clone());
            out_indices.push(idx);
        }
    }
    for (path, add_idx) in added {
        if out_files.last() != Some(path) {
            out_files.push(path.clone());
            out_indices.push(add_idx);
        }
    }
    (out_files, out_indices)
}

#[derive(Clone, Copy)]
enum Found {
    /// A place in the project's files.
    File(usize),
    /// A place in the Library's artifacts.
    Page(usize),
}

/// The open finder: what the person typed, and the files and artifacts it ranks first.
pub struct Finder {
    pub input: Entity<InputState>,
    query: String,
    /// What it lists, best first.
    shown: Vec<Found>,
    /// The list the places point into.
    ranked: Arc<Vec<String>>,
    /// Parallel root indices matching `ranked`.
    ranked_roots: Arc<Vec<u16>>,
    ranked_pages: Arc<Vec<FoundPage>>,
    selected: usize,
    scroll: UniformListScrollHandle,
    ranking: Option<Task<()>>,
    /// Set to stop the ranking under way, once a newer query or closing makes it moot.
    stop_ranking: Arc<AtomicBool>,
    /// What had focus before the finder took it, to hand it back.
    before: Option<FocusHandle>,
    /// The agent whose desk the chosen file opens on, when a desk's + opened the finder.
    desk: Option<String>,
    _typing: Subscription,
}

impl Finder {
    pub(crate) fn open(
        searches: Searches,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let hint = match searches {
            Searches::Files => t!("search files…"),
            Searches::FilesAndLibrary => t!("search files and the Library…"),
            Searches::Library => t!("search the Library…"),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let typing = cx.subscribe(&input, |bench, input, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let query = input.read(cx).value().to_string();
                if let Some(finder) = bench.overlays.finder.as_mut() {
                    finder.query = query;
                }
                bench.rank(cx);
            }
        });
        let before = window.focused(cx);
        input.update(cx, |state, cx| state.focus(window, cx));
        Self {
            input,
            query: String::new(),
            shown: Vec::new(),
            ranked: Arc::default(),
            ranked_roots: Arc::default(),
            ranked_pages: Arc::default(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            ranking: None,
            stop_ranking: Arc::default(),
            before,
            desk: None,
            _typing: typing,
        }
    }

    fn select(&mut self, selected: usize) {
        self.selected = selected;
        self.scroll
            .scroll_to_item(selected, ScrollStrategy::Nearest);
    }

    fn step(&mut self, by: isize) {
        let count = self.shown.len();
        if count > 0 {
            self.select(list_picker::stepped(self.selected, by, count));
        }
    }

    fn file(&self, place: usize) -> Option<(&str, Option<u16>)> {
        let Some(&Found::File(index)) = self.shown.get(place) else {
            return None;
        };
        let file = self.ranked.get(index)?.as_str();
        Some((file, self.ranked_roots.get(index).copied()))
    }

    fn page(&self, place: usize) -> Option<&FoundPage> {
        match self.shown.get(place)? {
            Found::Page(index) => self.ranked_pages.get(*index),
            Found::File(_) => None,
        }
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        self.stop_ranking.store(true, Ordering::Relaxed);
    }
}

impl Workbench {
    pub fn toggle_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.finder.is_some() {
            return self.close_finder(window, cx);
        }
        self.close_palette(window, cx);
        let searches = self.searches();
        self.overlays.finder = Some(Finder::open(searches, window, cx));
        self.read_searched(&self.target(), cx);
        self.rank(cx);
    }

    /// Reads what a search of the project in front covers from `core`.
    pub(crate) fn read_searched(&mut self, core: &Target, cx: &mut Context<Self>) {
        let searches = self.searches();
        if searches != Searches::Library {
            let project = self
                .project()
                .map(|project| project.path.to_string_lossy().into_owned());
            self.project_files.read(project.as_deref(), core);
        }
        if searches != Searches::Files {
            self.refresh_front_pages(cx);
        }
    }

    /// Opens the finder to put the file chosen on `agent`'s desk.
    pub(crate) fn find_for_desk(
        &mut self,
        agent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_finder(window, cx);
        self.toggle_finder(window, cx);
        if let Some(finder) = self.overlays.finder.as_mut() {
            finder.desk = Some(agent.to_owned());
        }
    }

    /// Ranks the project's files for what the finder holds, off the main thread, and keeps
    /// the last ranking until the new one is in.
    pub fn rank(&mut self, cx: &mut Context<Self>) {
        let files = self.project_files.files.clone();
        let root_indices = self.project_files.root_indices.clone();
        let searches = self.searches();
        let pages = match searches {
            Searches::Files => None,
            _ => self.found_pages(),
        }
        .unwrap_or_default();
        let Some(finder) = self.overlays.finder.as_mut() else {
            return;
        };
        let query = finder.query.clone();
        finder.stop_ranking.store(true, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        finder.stop_ranking = stop.clone();
        let ranking = cx.background_spawn({
            let (files, pages) = (files.clone(), pages.clone());
            async move {
                let found = find::rank_pages(&query, &pages, searches, SHOWN);
                let found = found.into_iter().map(Found::Page).collect();
                if searches == Searches::Library {
                    return Some(found);
                }
                let files = crate::fuzzy::rank_paths_until(&query, &files, SHOWN, &stop)?;
                let files = files.into_iter().map(Found::File).collect();
                Some(find::among(files, found, SHOWN))
            }
        });
        finder.ranking = Some(cx.spawn(async move |this, cx| {
            let Some(shown) = ranking.await else {
                return;
            };
            let _ = this.update(cx, |bench, cx| {
                if let Some(finder) = bench.overlays.finder.as_mut() {
                    finder.shown = shown;
                    finder.ranked = files;
                    finder.ranked_roots = root_indices;
                    finder.ranked_pages = pages;
                    finder.select(0);
                    bench.parts.redraw(&bench.parts.finder, cx);
                }
            });
        }));
    }

    pub fn close_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(finder) = self.overlays.finder.take() else {
            return;
        };
        finder
            .before
            .as_ref()
            .unwrap_or(&self.keys.focus)
            .focus(window, cx);
        self.redraw(
            crate::workbench::PartSet::FINDER | crate::workbench::PartSet::SHELL,
            cx,
        );
    }

    fn choose(&mut self, place: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(finder), Some(project)) = (self.overlays.finder.as_ref(), self.project()) else {
            return;
        };
        if let Some(page) = finder.page(place) {
            let (id, desk) = (page.id.clone(), finder.desk.clone());
            self.close_finder(window, cx);
            let agent = desk.or_else(|| Some(self.nearest_agent(cx)?.2));
            return match agent {
                Some(agent) => self.open_page(&id, Some(&agent), self.target(), cx),
                None => {
                    self.show_library(cx);
                    self.read_in_library(&id, window, cx);
                }
            };
        }
        if let Some((entry, root_index)) = finder.file(place) {
            let path = self
                .project_files
                .resolve_path(&project.path, entry, root_index);
            match finder.desk.clone() {
                Some(agent) => self.open_file_on_desk(&agent, path, None, None, cx),
                None => self.open_file(&path, cx),
            }
            self.close_finder(window, cx);
        }
    }
}

pub fn overlay(
    bench: &Workbench,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let finder = bench.overlays.finder.as_ref()?;
    let t = Tokens::get(cx).clone();
    let project = bench.project().is_some();
    let empty = if !project {
        Some(t!("open a project to search files"))
    } else if !finder.shown.is_empty() {
        None
    } else if bench.searches() == Searches::Library {
        Some(match bench.found_pages() {
            Some(pages) if pages.is_empty() => t!("nothing in the Library yet"),
            Some(_) => t!("no matches"),
            None if bench.reads_library() => t!("opening the Library…"),
            None => t!("the Library didn't open"),
        })
    } else if !bench.project_files.listed() {
        Some(t!("indexing…"))
    } else if bench.project_files.files.is_empty() {
        Some(t!("no files yet"))
    } else {
        Some(t!("no matches"))
    };
    let count = finder.shown.len();
    let close = cx.listener(|bench: &mut Workbench, _, window, cx| bench.close_finder(window, cx));
    Some(
        div()
            .id("finder")
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(window.viewport_size().height * list_picker::BACKDROP_TOP)
            .bg(theme::scrim())
            .occlude()
            .on_mouse_down(MouseButton::Left, close)
            .child(
                ui::float(cx)
                    .key_context("Finder Modal")
                    .w(px(560.))
                    .max_w(gpui_kit::relative(0.86))
                    .max_h(gpui_kit::relative(0.62))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_action(cx.listener(|bench, _: &Next, _, cx| {
                        if let Some(finder) = bench.overlays.finder.as_mut() {
                            finder.step(1);
                        }
                        bench.parts.redraw(&bench.parts.finder, cx);
                    }))
                    .on_action(cx.listener(|bench, _: &Previous, _, cx| {
                        if let Some(finder) = bench.overlays.finder.as_mut() {
                            finder.step(-1);
                        }
                        bench.parts.redraw(&bench.parts.finder, cx);
                    }))
                    .on_action(cx.listener(|bench, _: &Choose, window, cx| {
                        let selected = bench
                            .overlays
                            .finder
                            .as_ref()
                            .map_or(0, |finder| finder.selected);
                        bench.choose(selected, window, cx);
                    }))
                    .on_action(
                        cx.listener(|bench, _: &Close, window, cx| bench.close_finder(window, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_2H)
                            .h(px(crate::palette::HEAD_HEIGHT))
                            .px(px(2. * ui::FLOAT_INSET))
                            .border_b(crate::theme::border())
                            .border_color(t.border)
                            .child(ui::icon(Icon::Search, 15.).text_color(t.text_tertiary))
                            .child(
                                Input::new(&finder.input)
                                    .appearance(false)
                                    .flex_1()
                                    .p_0()
                                    .text_size(crate::theme::ui_text(TEXT_MD))
                                    .text_color(t.text_primary)
                                    .disabled(!project),
                            ),
                    )
                    .map(|panel| match empty {
                        Some(empty) => panel.child(
                            div()
                                .p(px(28.))
                                .text_center()
                                .text_color(t.text_tertiary)
                                .child(empty),
                        ),
                        None => panel.child(
                            uniform_list(
                                "finder-rows",
                                count,
                                cx.processor(
                                    |bench: &mut Workbench, range: Range<usize>, _window, cx| {
                                        range
                                            .map(|place| {
                                                div()
                                                    .px(px(ui::FLOAT_INSET))
                                                    .child(row(bench, place, cx))
                                            })
                                            .collect::<Vec<_>>()
                                    },
                                ),
                            )
                            .track_scroll(&finder.scroll)
                            .h(px((30. * count as f32)
                                .min(crate::palette::list_room(window, false, 0.))
                                + 2. * ui::FLOAT_INSET))
                            .min_h_0()
                            .flex_shrink(1.)
                            .py(px(ui::FLOAT_INSET)),
                        ),
                    }),
            )
            .into_any_element(),
    )
}

fn row(bench: &Workbench, place: usize, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let Some(finder) = bench.overlays.finder.as_ref() else {
        return div().into_any_element();
    };
    let page = finder.page(place);
    let entry = finder.file(place).map_or("", |(entry, _)| entry);
    let root = bench.project_files.root_of(entry);
    let path = root.map_or(entry, |(_, inside)| inside);
    let (dir, name) = match page {
        Some(page) => ("", page.title.as_str()),
        None => path
            .rsplit_once('/')
            .unwrap_or((if root.is_some() { "" } else { "." }, path)),
    };
    let mark = match page {
        Some(page) => Some(
            ui::icon(page.icon, 14.)
                .text_color(t.text_tertiary)
                .into_any_element(),
        ),
        None => crate::file_icons::icon(name, cx)
            .map(|icon| gpui_kit::img(icon).size(px(14.)).into_any_element()),
    };
    let home = match (page, root) {
        (Some(_), _) => Some((Icon::Library, t!("Library").to_owned())),
        (None, Some((root, _))) => Some((
            match root.kind.as_deref() {
                Some("repo") => Icon::Git,
                _ => Icon::Folder,
            },
            root.name.clone(),
        )),
        (None, None) => None,
    };
    let selected = place == finder.selected;
    let query = finder.query.as_str();
    let found_in_name = !crate::fuzzy::matched(query, name).is_empty();
    div()
        .id(("finder-row", place))
        .w_full()
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .h(px(30.))
        .px(SPACE_2)
        .rounded(theme::radius_2())
        .text_size(crate::theme::ui_text(TEXT_SM))
        .text_color(if selected {
            t.text_primary
        } else {
            t.text_secondary
        })
        .when(selected, |row| row.bg(t.surface_chosen))
        .on_mouse_move(cx.listener(move |bench, _, _, cx| {
            if let Some(finder) = bench
                .overlays
                .finder
                .as_mut()
                .filter(|finder| finder.selected != place)
            {
                finder.selected = place;
                bench.parts.redraw(&bench.parts.finder, cx);
            }
        }))
        .clicks(cx.listener(move |bench, _, window, cx| bench.choose(place, window, cx)))
        .child(
            div()
                .w(px(22.))
                .flex_none()
                .flex()
                .justify_center()
                .children(mark),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(ui::found(name.to_owned(), query, cx)),
        )
        .child(
            div()
                .flex_none()
                .pl(SPACE_3)
                .text_size(crate::theme::ui_text(TEXT_2XS))
                .text_color(t.text_tertiary)
                .child(ui::found(
                    dir.to_owned(),
                    if found_in_name { "" } else { query },
                    cx,
                )),
        )
        .children(home.map(|(glyph, home)| {
            div()
                .flex_none()
                .max_w(px(160.))
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(crate::theme::ui_text(TEXT_2XS))
                .text_color(t.text_tertiary)
                .child(ui::icon(glyph, 11.))
                .child(div().min_w_0().truncate().child(home))
        }))
        .into_any_element()
}
