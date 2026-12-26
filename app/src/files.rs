use sikemux_calls::call;
use sikemux_view::files::FileListParams;
use sikemux_view::layout::OpenTab;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ThemeStyled, WindowExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, canvas, div, point, px, uniform_list, AnyElement, App, AppContext, Bounds, ClickEvent,
    ClipboardItem, Context, Entity, FontWeight, InteractiveElement, IntoElement, KeyBinding,
    KeyDownEvent, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement, Pixels,
    PlatformInput, ScrollStrategy, SharedString, Styled, Subscription, UniformListScrollHandle,
    WeakEntity, Window,
};
#[cfg(feature = "drive")]
use serde_json::json;
use sikemux_view::git::GitStatus;
use sikemux_view::layout::PaneKind;
use sikemux_view::workspace::{LocalRoot, LocalRootKind};

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::motion;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_3XS, TEXT_XS,
};
use crate::toast;
use crate::ui::{self, IconButton};
use crate::workbench::{Strip, Workbench};
use sikemux_calls::layout::TabParams;
use sikemux_process::files::rebase_path;
use sikemux_view::files::FileCopyIntoParams;
use sikemux_view::files::FileCreateParams;
use sikemux_view::files::FileListing;
use sikemux_view::files::FilePathParams;
use sikemux_view::files::FileRenameParams;
use sikemux_view::git::GitChange;
use std::future::Future;
use std::pin::Pin;

/// One thing in a folder, as the core listed it: folders first, then by name.
#[derive(Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub ignored: bool,
}

mod roots;
pub(crate) use roots::{elsewhere, Under};

/// A row the tree draws: an entry at its depth under the project.
pub struct Row {
    pub path: PathBuf,
    pub depth: usize,
    pub entry: Entry,
    pub open: bool,
    /// One of the project's own folders, where it has several.
    pub root: bool,
}

type Marks = HashMap<PathBuf, (Option<char>, Mark)>;

/// How many recently visited projects keep their file tree warm across switches.
const FILE_TREE_CACHE_LIMIT: usize = 16;

struct SavedTree {
    project: PathBuf,
    roots: Vec<LocalRoot>,
    place: Place,
    listed: HashMap<PathBuf, Vec<Entry>>,
    expanded: HashSet<PathBuf>,
    selected_dir: Option<PathBuf>,
    marks: HashMap<PathBuf, Marks>,
    elsewhere_open: bool,
    rows: Option<Rc<Vec<Row>>>,
    keyed: Option<PathBuf>,
    scroll: UniformListScrollHandle,
    revealed: Option<PathBuf>,
}

/// The project's folders as far as the person opened them. The listings are what the core
/// last answered for each; nothing here decides what a folder holds.
#[derive(Default)]
pub struct FileTree {
    project: Option<PathBuf>,
    /// The project's folders on its host, its main one first. One alone is drawn as its entries,
    /// several as a row each.
    roots: Vec<LocalRoot>,
    place: Place,
    listed: HashMap<PathBuf, Vec<Entry>>,
    /// The pages of each listing on its way, shown only once the whole folder is in.
    incoming: HashMap<PathBuf, Vec<Entry>>,
    /// The folders being listed, and those that changed meanwhile and are listed once more after.
    asked: HashSet<PathBuf>,
    again: HashSet<PathBuf>,
    pub expanded: HashSet<PathBuf>,
    pub selected_dir: Option<PathBuf>,
    /// What git says of each changed file and the folders holding it, by repository and then by
    /// absolute path.
    marks: HashMap<PathBuf, Marks>,
    /// Open repositories whose marks are to be read again once the tree is drawn.
    marks_behind: HashSet<PathBuf>,
    /// Whether the repositories this host has no copy of are listed below the tree.
    elsewhere_open: bool,
    /// The rows as last laid out, until a listing or an opened folder changes them.
    rows: RefCell<Option<Rc<Vec<Row>>>>,
    pub naming: Option<Naming>,
    /// The row a right click last landed on, which the tree's one menu is about; none when
    /// it landed on the tree's empty space.
    menu_row: Option<(PathBuf, bool)>,
    /// The row the keys move from and act on while the tree has focus.
    keyed: Option<PathBuf>,
    /// Where the keyed row was last drawn, for its menu to open there.
    keyed_at: Rc<Cell<Option<Bounds<Pixels>>>>,
    scroll: UniformListScrollHandle,
    /// The file in front the tree last opened its folders to.
    revealed: Option<PathBuf>,
    /// Folders shown that changed since the tree was last drawn, listed again once it is, so
    /// a tree out of sight asks the core for nothing.
    behind: HashSet<PathBuf>,
    /// Per-project file tree LRU (most recent last) for instant frame-1 project switching.
    cache: Vec<SavedTree>,
}

actions!(
    file_tree,
    [Previous, Next, First, Last, Expand, Collapse, Activate, Rename, ShowMenu]
);

const CONTEXT: &str = "FileTree";

/// Binds the tree's keys, as the Mac's tree takes them.
pub fn install(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", Previous, context),
        KeyBinding::new("down", Next, context),
        KeyBinding::new("home", First, context),
        KeyBinding::new("end", Last, context),
        KeyBinding::new("right", Expand, context),
        KeyBinding::new("left", Collapse, context),
        KeyBinding::new("enter", Activate, context),
        KeyBinding::new("space", Activate, context),
        KeyBinding::new("f2", Rename, context),
        KeyBinding::new("shift-f10", ShowMenu, context),
    ]);
}

/// A new file or folder in `parent`, or `from` renamed, while the person types its name in the tree.
pub struct Naming {
    pub parent: PathBuf,
    pub dir: bool,
    pub from: Option<PathBuf>,
    pub input: Entity<InputState>,
    _typing: Subscription,
}

impl FileTree {
    /// Shows the folders `roots` of `project`, the one in front: restoring its cached tree when
    /// warm so frame 1 renders immediately while visible folders silently revalidate once drawn,
    /// else starting fresh and listing only the main folder.
    pub fn show(&mut self, project: Option<PathBuf>, roots: Vec<LocalRoot>, core: &Target) {
        let same = project == self.project && core.place() == &self.place;
        if same && roots == self.roots {
            return;
        }
        let mut restored = false;
        if !same {
            self.save_current();
            let mut cache = std::mem::take(&mut self.cache);
            if let Some(project_path) = project.as_ref() {
                if let Some(pos) = cache.iter().position(|saved| {
                    &saved.project == project_path && &saved.place == core.place()
                }) {
                    let saved = cache.remove(pos);
                    *self = FileTree {
                        project: Some(saved.project),
                        roots: saved.roots,
                        place: saved.place,
                        listed: saved.listed,
                        expanded: saved.expanded,
                        selected_dir: saved.selected_dir,
                        marks: saved.marks,
                        elsewhere_open: saved.elsewhere_open,
                        rows: RefCell::new(saved.rows),
                        keyed: saved.keyed,
                        scroll: saved.scroll,
                        revealed: saved.revealed,
                        cache,
                        ..FileTree::default()
                    };
                    restored = true;
                }
            }
            if !restored {
                *self = FileTree {
                    project,
                    place: core.place().clone(),
                    cache,
                    ..FileTree::default()
                };
            }
        }
        if restored && self.roots == roots {
            let stale = self.stale(None, None);
            self.behind.extend(stale);
            let repos = (self.roots.iter())
                .filter(|root| {
                    root.kind == LocalRootKind::Repo && self.expanded.contains(&root.path)
                })
                .map(|root| root.path.clone());
            self.marks_behind.extend(repos);
            return;
        }
        let main_was =
            (self.roots.len() > 1).then(|| self.roots.first().map(|root| root.path.clone()));
        self.roots = roots;
        self.rows.take();
        self.revealed = None;
        if restored {
            let stale = self.stale(None, None);
            self.behind.extend(stale);
        }
        let Some(main) = self.main_root().map(Path::to_owned) else {
            return;
        };
        if !self.flat() && main_was.flatten().as_ref() != Some(&main) {
            self.expand(&main);
        }
        if !self.listed.contains_key(&main) {
            self.relist(vec![main], core);
        }
    }

    fn save_current(&mut self) {
        let Some(project) = self.project.take() else {
            return;
        };
        let place = std::mem::take(&mut self.place);
        self.cache
            .retain(|saved| saved.project != project || saved.place != place);
        self.cache.push(SavedTree {
            project,
            roots: std::mem::take(&mut self.roots),
            place,
            listed: std::mem::take(&mut self.listed),
            expanded: std::mem::take(&mut self.expanded),
            selected_dir: self.selected_dir.take(),
            marks: std::mem::take(&mut self.marks),
            elsewhere_open: std::mem::take(&mut self.elsewhere_open),
            rows: self.rows.take(),
            keyed: self.keyed.take(),
            scroll: std::mem::take(&mut self.scroll),
            revealed: self.revealed.take(),
        });
        if self.cache.len() > FILE_TREE_CACHE_LIMIT {
            let overflow = self.cache.len() - FILE_TREE_CACHE_LIMIT;
            self.cache.drain(..overflow);
        }
    }

    /// The folder new files go to when no other is chosen.
    fn main_root(&self) -> Option<&Path> {
        self.roots.first().map(|root| root.path.as_path())
    }

    /// Whether the project's one folder stands for the tree, with no row of its own.
    fn flat(&self) -> bool {
        self.roots.len() <= 1
    }

    /// The project's folder `path` is in, the innermost when one holds another.
    pub(crate) fn root_of(&self, path: &Path) -> Option<&LocalRoot> {
        (self.roots.iter())
            .filter(|root| path.starts_with(&root.path))
            .max_by_key(|root| root.path.components().count())
    }

    fn root_at(&self, path: &Path) -> Option<&LocalRoot> {
        self.roots.iter().find(|root| root.path == path)
    }

    /// Opens `dir` in the tree, and has a repository's marks read; answers whether it was closed.
    fn expand(&mut self, dir: &Path) -> bool {
        if !self.expanded.insert(dir.to_owned()) {
            return false;
        }
        self.rows.take();
        if (self.root_at(dir)).is_some_and(|root| root.kind == LocalRootKind::Repo) {
            self.marks_behind.insert(dir.to_owned());
        }
        true
    }

    /// Follows a folder of the project's from `from` to `to`, keeping the folders the person
    /// opened, and lists them again.
    pub fn follow(&mut self, from: &Path, to: &Path, core: &Target) {
        let held = self.project.as_deref() == Some(from) || self.root_at(from).is_some();
        if !held || core.place() != &self.place {
            return;
        }
        let at = |path: PathBuf| rebase_path(&path, from, to).unwrap_or(path);
        self.project = self.project.take().map(at);
        for root in &mut self.roots {
            root.path = at(std::mem::take(&mut root.path));
        }
        self.listed = (std::mem::take(&mut self.listed).into_iter())
            .map(|(dir, entries)| (at(dir), entries))
            .collect();
        self.marks = (std::mem::take(&mut self.marks).into_iter())
            .map(|(repo, marks)| {
                let marks = marks.into_iter().map(|(path, mark)| (at(path), mark));
                (at(repo), marks.collect())
            })
            .collect();
        self.expanded = self.expanded.drain().map(at).collect();
        self.marks_behind = self.marks_behind.drain().map(at).collect();
        self.selected_dir = self.selected_dir.take().map(at);
        self.keyed = self.keyed.take().map(at);
        self.revealed = self.revealed.take().map(at);
        self.menu_row = None;
        self.naming = None;
        self.behind.clear();
        self.rows.take();
        self.relist_shown(core);
    }

    /// Lists every shown folder again from scratch, for when answers on their way were lost.
    pub fn relist_shown(&mut self, core: &Target) {
        self.asked.clear();
        self.again.clear();
        self.incoming.clear();
        let stale = self.stale(None, None);
        self.relist(stale, core);
    }

    /// Lists again the folders that changed while the tree was out of sight, once it is drawn.
    pub fn catch_up(&mut self, core: &Target) {
        let behind: Vec<PathBuf> = self.behind.drain().collect();
        if !behind.is_empty() {
            self.relist(behind, core);
        }
    }

    /// Asks the core to list `dirs`; one already being listed is listed once more when it is in.
    fn relist(&mut self, dirs: Vec<PathBuf>, core: &Target) {
        let fresh: Vec<PathBuf> = dirs
            .into_iter()
            .filter(|dir| {
                if self.asked.contains(dir) {
                    self.again.insert(dir.clone());
                    return false;
                }
                self.asked.insert(dir.clone());
                true
            })
            .collect();
        list(core, &fresh, None);
    }

    /// Takes in a `files.list` answer, asking for the next page of any folder it left short;
    /// answers whether any folder's entries changed.
    pub fn listed(&mut self, answer: Vec<FileListing>, core: &Target) -> bool {
        let mut changed = false;
        for folder in answer {
            let dir = PathBuf::from(folder.dir);
            if folder.error.is_some() {
                self.asked.remove(&dir);
                self.again.remove(&dir);
                self.incoming.remove(&dir);
                continue;
            }
            let entries: Vec<Entry> = (folder.entries.into_iter())
                .map(|entry| Entry {
                    name: entry.name,
                    dir: entry.dir,
                    ignored: entry.ignored,
                })
                .collect();
            let total = folder.total;
            let got = entries.len();
            let incoming = self.incoming.entry(dir.clone()).or_default();
            incoming.extend(entries);
            if got > 0 && incoming.len() < total {
                list_from(core, &dir, incoming.len());
                continue;
            }
            let whole = self.incoming.remove(&dir).unwrap_or_default();
            if self.listed.get(&dir) != Some(&whole) {
                self.listed.insert(dir.clone(), whole);
                self.rows.take();
                changed = true;
            }
            self.asked.remove(&dir);
            if self.again.remove(&dir) {
                self.relist(vec![dir], core);
            }
        }
        changed
    }

    /// Notes the folders shown that `paths`, given from `base`, could have changed, or every one
    /// shown in `base` when the core did not say what moved, to list again once the tree is
    /// drawn; answers whether the tree has to be drawn for that. Without a base, any folder of
    /// the project's could have changed.
    pub fn changed(&mut self, base: Option<&Path>, paths: Option<&[String]>) -> bool {
        let was_behind = self.is_behind();
        let stale = self.stale(base, paths);
        self.behind.extend(stale);
        let repos = (self.roots.iter())
            .filter(|root| root.kind == LocalRootKind::Repo && self.expanded.contains(&root.path))
            .filter(|root| base.is_none_or(|base| root.path.starts_with(base)))
            .map(|root| root.path.clone());
        self.marks_behind.extend(repos);
        !was_behind && self.is_behind()
    }

    fn is_behind(&self) -> bool {
        !self.behind.is_empty() || !self.marks_behind.is_empty()
    }

    fn stale(&self, base: Option<&Path>, paths: Option<&[String]>) -> Vec<PathBuf> {
        let shown = (self.main_root().filter(|_| self.flat()).into_iter())
            .chain(self.expanded.iter().map(PathBuf::as_path))
            .filter(|dir| base.is_none_or(|base| dir.starts_with(base)));
        let told = paths
            .filter(|paths| !paths.is_empty() && !paths.iter().any(|path| path == ".git"))
            .zip(base);
        let Some((paths, base)) = told else {
            return shown.map(Path::to_owned).collect();
        };
        let moved: Vec<PathBuf> = paths.iter().map(|path| base.join(path)).collect();
        shown
            .filter(|dir| {
                moved.iter().any(|path| {
                    path.parent() == Some(*dir)
                        || dir.starts_with(path)
                        || (path.file_name().is_some_and(|name| name == ".gitignore")
                            && path.parent().is_some_and(|folder| dir.starts_with(folder)))
                })
            })
            .map(Path::to_owned)
            .collect()
    }

    /// Opens or closes `dir`. What it last held shows at once, and it is listed again, as changes
    /// in a closed folder are not followed.
    pub fn toggle(&mut self, dir: &Path, core: &Target) {
        self.selected_dir = Some(dir.to_owned());
        if self.expand(dir) {
            self.relist(vec![dir.to_owned()], core);
        } else {
            self.expanded.remove(dir);
            self.rows.take();
        }
    }

    pub fn is_dir(&self, path: &Path) -> bool {
        if self.root_at(path).is_some() {
            return true;
        }
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return false;
        };
        self.listed
            .get(parent)
            .into_iter()
            .flatten()
            .any(|entry| entry.dir && entry.name == name.to_string_lossy())
    }

    /// Lists `dir` again, as after something was made in it.
    pub fn reload(&mut self, dir: &Path, core: &Target) {
        self.relist(vec![dir.to_owned()], core);
    }

    /// Opens the folders down to `file` once it comes to the front.
    pub fn reveal(&mut self, file: Option<PathBuf>, core: &Target) {
        if file == self.revealed {
            return;
        }
        if let Some(folder) = file.as_deref().and_then(Path::parent) {
            self.open_down_to(folder, core);
        }
        self.revealed = file;
    }

    /// Opens the folders down to `dir`, from the project's folder it is in, listing any not yet
    /// listed.
    pub fn open_down_to(&mut self, dir: &Path, core: &Target) {
        let Some(root) = self.root_of(dir).map(|root| root.path.clone()) else {
            return;
        };
        let mut folders: Vec<&Path> = (dir.ancestors())
            .take_while(|folder| folder.starts_with(&root))
            .filter(|folder| !self.flat() || *folder != root)
            .collect();
        folders.reverse();
        let mut unlisted = Vec::new();
        for folder in folders {
            self.expand(folder);
            if !self.listed.contains_key(folder) {
                unlisted.push(folder.to_owned());
            }
        }
        if !unlisted.is_empty() {
            self.relist(unlisted, core);
        }
    }

    /// Where the row typing a name goes, how deep, and whether it stands in for the row of
    /// what is renamed rather than coming after its folder's.
    fn naming_at(&self, rows: &[Row]) -> Option<(usize, usize, bool)> {
        let naming = self.naming.as_ref()?;
        if let Some(from) = &naming.from {
            let at = rows.iter().position(|row| &row.path == from)?;
            return Some((at, rows.get(at)?.depth, true));
        }
        Some(
            match rows.iter().position(|row| row.path == naming.parent) {
                Some(at) => (at + 1, rows.get(at)?.depth + 1, false),
                None => (0, 0, false),
            },
        )
    }

    pub fn collapse_all(&mut self) {
        self.expanded.clear();
        self.rows.take();
    }

    /// The row the keys are on and what is being renamed, for the test bundle's driver to check.
    #[cfg(feature = "drive")]
    pub fn drive_state(&self) -> serde_json::Value {
        json!({
            "keyed": self.keyed,
            "renaming": self.naming.as_ref().and_then(|naming| naming.from.clone()),
        })
    }

    /// Git's letter for the changed file at `path`, drawn in its mark's colour.
    pub fn letter(&self, path: &Path, cx: &App) -> Option<gpui_kit::Div> {
        let (Some(letter), mark) = self.mark_of(path)? else {
            return None;
        };
        Some(
            ui::text(letter.to_string(), TEXT_3XS, FontWeight::BOLD)
                .opacity(0.8)
                .text_color(mark.colour(Tokens::get(cx))),
        )
    }

    fn mark_of(&self, path: &Path) -> Option<(Option<char>, Mark)> {
        (self.marks.values()).find_map(|marks| marks.get(path).copied())
    }

    /// Takes in what git says of the files of the repository at `repo`; answers whether its marks
    /// changed.
    pub fn mark(&mut self, repo: &Path, status: &GitStatus) -> bool {
        let next = git_marks(repo, status);
        if self.marks.get(repo) == Some(&next) {
            return false;
        }
        self.marks.insert(repo.to_owned(), next);
        true
    }

    /// The rows to draw: the project's entries, under a row for each of its folders where it has
    /// several, and those of every open folder under its own.
    pub fn rows(&self) -> Rc<Vec<Row>> {
        self.rows
            .borrow_mut()
            .get_or_insert_with(|| {
                let mut rows = Vec::new();
                for root in &self.roots {
                    if self.flat() {
                        self.walk(&root.path, 0, &mut rows);
                        continue;
                    }
                    let open = self.expanded.contains(&root.path);
                    rows.push(Row {
                        path: root.path.clone(),
                        depth: 0,
                        entry: Entry {
                            name: root.name.clone(),
                            dir: true,
                            ignored: false,
                        },
                        open,
                        root: true,
                    });
                    if open {
                        self.walk(&root.path, 1, &mut rows);
                    }
                }
                Rc::new(rows)
            })
            .clone()
    }

    fn walk(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        for entry in self.listed.get(dir).into_iter().flatten() {
            let path = dir.join(&entry.name);
            if entry.dir && self.root_at(&path).is_some() {
                continue;
            }
            let open = entry.dir && self.expanded.contains(&path);
            rows.push(Row {
                path: path.clone(),
                depth,
                entry: entry.clone(),
                open,
                root: false,
            });
            if open {
                self.walk(&path, depth + 1, rows);
            }
        }
    }
}

/// How git sees a file, as one letter and the colour class it is drawn with.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    Modified,
    Renamed,
    Added,
    Deleted,
    Untracked,
    Conflicted,
}

impl Mark {
    fn of(change: GitChange) -> Option<(char, Mark)> {
        Some(match change {
            GitChange::Untracked => ('U', Mark::Untracked),
            GitChange::Unmerged => ('U', Mark::Conflicted),
            GitChange::Added => ('A', Mark::Added),
            GitChange::Deleted => ('D', Mark::Deleted),
            GitChange::Renamed => ('R', Mark::Renamed),
            GitChange::Copied => ('C', Mark::Renamed),
            GitChange::TypeChanged => ('T', Mark::Modified),
            GitChange::Modified => ('M', Mark::Modified),
            GitChange::Unchanged => return None,
        })
    }

    pub fn colour(self, t: &Tokens) -> gpui_kit::Hsla {
        match self {
            Mark::Modified => t.git_modified,
            Mark::Untracked => t.git_untracked,
            Mark::Added => t.git_added,
            Mark::Deleted => t.git_deleted,
            Mark::Renamed => t.git_renamed,
            Mark::Conflicted => t.danger,
        }
    }
}

/// Every changed file's letter and mark, and every folder holding changes with the most
/// telling mark below it, by absolute path.
fn git_marks(root: &Path, status: &GitStatus) -> Marks {
    let mut marks = Marks::new();
    for file in &status.files {
        let path = file.path.as_str();
        let sides = [file.index, file.worktree];
        let Some((letter, mark)) = sides
            .into_iter()
            .filter_map(Mark::of)
            .max_by_key(|(_, mark)| *mark)
        else {
            continue;
        };
        let full = root.join(path.trim_end_matches('/'));
        let mut folder = full.parent();
        marks.insert(full.clone(), (Some(letter), mark));
        while let Some(dir) = folder.filter(|dir| dir.starts_with(root) && *dir != root) {
            let held = marks.entry(dir.to_owned()).or_insert((None, mark));
            if held.0.is_none() && mark > held.1 {
                held.1 = mark;
            }
            folder = dir.parent();
        }
    }
    marks
}

fn list(core: &Target, dirs: &[PathBuf], from: Option<usize>) {
    let dirs: Vec<String> = dirs
        .iter()
        .map(|dir| dir.to_string_lossy().into_owned())
        .collect();
    for batch in dirs.chunks(512) {
        core.answer::<call::FilesList>(
            crate::reads::Read::FilesList,
            FileListParams {
                dirs: batch.to_vec(),
                from: from.unwrap_or(0),
            },
        );
    }
}

fn list_from(core: &Target, dir: &Path, from: usize) {
    list(core, &[dir.to_owned()], Some(from));
}

/// The tab rail's Files page: the project's name and what can be made in it, its tree, and the
/// repositories it lists that this host has no copy of.
pub fn page(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    if bench.files.is_behind() {
        let bench = cx.entity();
        cx.defer(move |cx| bench.update(cx, |bench, cx| bench.catch_up_files(cx)));
    }
    let rows = bench.files.rows();
    let count =
        rows.len() + usize::from(matches!(bench.files.naming_at(&rows), Some((_, _, false))));
    let empty = roots::empty(bench, count, cx);
    let page = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(roots::header(bench, cx))
        .children(open_files(bench, cx));
    if bench.files.roots.is_empty() {
        return page.children(empty).into_any_element();
    }
    let rows = uniform_list(
        "file-rows",
        count,
        cx.processor(|bench: &mut Workbench, range: Range<usize>, window, cx| {
            let front = bench.front_file().or_else(|| bench.desk_file(cx));
            let rows = bench.files.rows();
            let naming = bench.files.naming_at(&rows);
            range
                .filter_map(|index| {
                    let row = match naming {
                        Some((at, depth, _)) if index == at => {
                            let naming = bench.files.naming.as_ref()?;
                            return Some(naming_row(naming, depth, cx));
                        }
                        Some((at, _, false)) if index > at => rows.get(index - 1)?,
                        _ => rows.get(index)?,
                    };
                    Some(row_view(row, bench, front.as_deref(), window, cx))
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(&bench.files.scroll)
    .flex_1()
    .min_h_0()
    .px(SPACE_1H)
    .pb(SPACE_1)
    .into_any_element();
    macro_rules! key {
        ($action:ident) => {
            cx.listener(|bench, _: &$action, window, cx| on_key(bench, Key::$action, window, cx))
        };
    }
    let tree = div()
        .id("file-tree")
        .key_context(CONTEXT)
        .track_focus(&bench.files_focus)
        .on_action(key!(Previous))
        .on_action(key!(Next))
        .on_action(key!(First))
        .on_action(key!(Last))
        .on_action(key!(Expand))
        .on_action(key!(Collapse))
        .on_action(key!(Activate))
        .on_action(key!(Rename))
        .on_action(key!(ShowMenu))
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col();
    let this = cx.weak_entity();
    let tree = match bench.files.main_root().filter(|_| bench.files.flat()) {
        Some(root) => crate::drag::takes_drops(tree, root.to_owned(), this.clone()),
        None => tree,
    };
    let tree = tree
        .capture_any_mouse_down(
            cx.listener(|bench, _: &MouseDownEvent, _, _| bench.files.menu_row = None),
        )
        .context_menu(ui::menu(move |popup, _, cx| roots::menu(popup, &this, cx)))
        .child(empty.unwrap_or(rows));
    page.child(tree)
        .children(elsewhere(bench, Under::Files, cx))
        .into_any_element()
}

/// A file's icon by its name, in the box rows line marks up in.
pub(crate) fn file_glyph(name: &str, cx: &mut Context<Workbench>) -> AnyElement {
    ui::mark_box(22., crate::file_icons::glyph(name, 16., cx)).into_any_element()
}

/// The files open in the project's tabs, listed above its tree as the Mac's Files page does.
fn open_files(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let strip = bench
        .strip()
        .filter(|strip| matches!(strip, Strip::Project(_)))?;
    let open: Vec<(String, PathBuf, _)> = bench
        .tabs(&strip)
        .iter()
        .filter_map(|tab| match crate::tabs::first_view(&tab.pane)? {
            (PaneKind::Files, target) => Some((
                tab.id.clone(),
                PathBuf::from(target),
                crate::tabs::tab_menu(&strip, tab, cx),
            )),
            _ => None,
        })
        .collect();
    if open.is_empty() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let front = bench.front_file();
    let rows = open.into_iter().map(|(tab, path, menu)| {
        let active = front.as_deref() == Some(path.as_path());
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let folder = (bench.files.root_of(&path))
            .and_then(|root| path.parent()?.strip_prefix(&root.path).ok())
            .map(|dir| dir.display().to_string())
            .filter(|dir| !dir.is_empty());
        let strip = strip.clone();
        let menu_id = SharedString::from(format!("open-file-menu-{tab}"));
        let row = BaseButton::new(SharedString::from(format!("open-file-{tab}")))
            .accessibility_label(SharedString::from(name.clone()))
            .w_full()
            .h(px(crate::theme::dense(ROW_HEIGHT)))
            .pl(SPACE_1)
            .pr(SPACE_2)
            .flex()
            .items_center()
            .justify_start()
            .gap(px(5.))
            .rounded(theme::radius_2())
            .text_size(crate::theme::ui_text(TEXT_XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if active {
                t.text_primary
            } else {
                t.text_secondary
            })
            .when(active, |row| row.bg(t.surface_chosen))
            .when(!active, |row| {
                row.hover(move |style| style.bg(t.surface_hover).text_color(t.text_primary))
            })
            .on_click(cx.listener(move |bench, _, _, _| bench.activate_tab(&strip, &tab)))
            .child(file_glyph(&name, cx))
            .child(div().min_w_0().truncate().child(name))
            .children(folder.map(|folder| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_tertiary)
                    .child(folder)
            }));
        div()
            .id(menu_id)
            .context_menu(ui::menu(menu))
            .child(row)
            .into_any_element()
    });
    let rows: Vec<AnyElement> = rows.collect();
    Some(
        div()
            .flex_none()
            .mx(SPACE_1H)
            .mb(SPACE_1)
            .pb(SPACE_1)
            .flex()
            .flex_col()
            .border_b(crate::theme::border())
            .border_color(t.border)
            .children(rows)
            .into_any_element(),
    )
}

fn row_view(
    row: &Row,
    bench: &Workbench,
    front: Option<&Path>,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let tree = &bench.files;
    let t = Tokens::get(cx).clone();
    let mark = tree.mark_of(&row.path);
    let colour = |mark: Mark| mark.colour(&t);
    let active = !row.entry.dir && front == Some(row.path.as_path());
    let ink = match mark {
        _ if active => t.text_primary,
        Some((_, mark)) => colour(mark),
        None if row.entry.ignored => t.text_disabled,
        None if row.root => t.text_primary,
        None => t.text_secondary,
    };
    let pad = 4. + row.depth as f32 * 13.;
    let path = row.path.clone();
    let keyed = tree.keyed.as_ref() == Some(&row.path)
        && bench.files_focus.is_focused(window)
        && window.last_input_was_keyboard();
    let lead = if row.entry.dir {
        div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(motion::turn(
                format!("tree-chevron:{}", row.path.display()),
                motion::fold_angle(row.open),
                motion::TREE_FOLD,
                ui::icon(Icon::Chevron, 11.).text_color(t.text_disabled),
            ))
            .child(ui::icon(Icon::Folder, 17.).text_color(t.text_tertiary))
            .into_any_element()
    } else {
        file_glyph(&row.entry.name, cx)
    };
    let tail = match mark {
        _ if row.root => roots::tail(bench, &row.path, cx),
        Some((Some(_), _)) if !row.entry.dir => tree
            .letter(&row.path, cx)
            .map(|letter| letter.ml_auto().pl(SPACE_2).into_any_element()),
        Some((_, mark)) if row.entry.dir => Some(
            ui::text("●", 7., FontWeight::NORMAL)
                .ml_auto()
                .pl(SPACE_2)
                .text_color(colour(mark))
                .into_any_element(),
        ),
        _ => None,
    };
    let drawn = BaseButton::new(SharedString::from(format!("file-{}", row.path.display())))
        .accessibility_label(SharedString::from(row.entry.name.clone()))
        .when(row.root, |row| row.group(roots::ROW))
        .w_full()
        .h(px(crate::theme::dense(ROW_HEIGHT)))
        .pl(px(if row.entry.dir { pad } else { pad + 13. }))
        .pr(SPACE_2)
        .flex()
        .items_center()
        .justify_start()
        .gap(px(5.))
        .rounded(theme::radius_2())
        .text_size(crate::theme::ui_text(TEXT_XS))
        .font_weight(if row.root {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(ink)
        .when(active, |row| row.bg(t.surface_chosen))
        .when(!active, |row| {
            row.hover(move |style| style.bg(t.surface_hover).text_color(t.text_primary))
        })
        .when(keyed, |row| row.focus_ring_style(window, cx))
        .on_click(cx.listener(move |bench, event: &ClickEvent, window, cx| {
            window.focus(&bench.files_focus, cx);
            bench.files.keyed = Some(path.clone());
            click_row(bench, &path, event.click_count(), cx);
        }))
        .child(lead)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(row.entry.name.clone()),
        )
        .children(tail)
        .into_any_element();
    let pressed = (row.path.clone(), row.entry.dir);
    let drawn = div()
        .children(ui::spot(|| format!("tree-row-{}", row.entry.name)))
        .when(tree.keyed.as_ref() == Some(&row.path), |drawn| {
            let at = tree.keyed_at.clone();
            drawn.relative().child(
                canvas(move |bounds, _, _| at.set(Some(bounds)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
        })
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |bench, _: &MouseDownEvent, _, _| {
                bench.files.menu_row = Some(pressed.clone())
            }),
        )
        .child(drawn)
        .into_any_element();
    if row.root {
        crate::drag::root_row(drawn, &row.path, &cx.entity(), cx)
    } else {
        crate::drag::tree_row(drawn, &row.path, row.entry.dir, &cx.entity(), cx)
    }
}

const ROW_HEIGHT: f32 = 23.;

/// What clicking a row does: a folder opens or closes, a file shows in the editor, and stays
/// there once double-clicked.
fn click_row(bench: &mut Workbench, path: &Path, clicks: usize, cx: &mut Context<Workbench>) {
    if bench.files.expanded.contains(path) || bench.files.is_dir(path) {
        if clicks == 1 {
            bench.files.toggle(path, &bench.target());
        }
    } else if clicks == 2 {
        bench.open_file(path, cx);
    } else {
        bench.preview_file(path);
    }
    bench.parts.redraw(&bench.parts.agents, cx);
}

#[derive(Clone, Copy)]
enum Key {
    Previous,
    Next,
    First,
    Last,
    Expand,
    Collapse,
    Activate,
    Rename,
    ShowMenu,
}

/// A key on the tree, acting on the row the keys are on: the one they last moved to while it is
/// still shown, else the first.
fn on_key(bench: &mut Workbench, key: Key, window: &mut Window, cx: &mut Context<Workbench>) {
    let rows = bench.files.rows();
    let keyed = bench
        .files
        .keyed
        .as_ref()
        .and_then(|keyed| rows.iter().position(|row| &row.path == keyed));
    let Some(at) = keyed.or((!rows.is_empty()).then_some(0)) else {
        return;
    };
    let Some(row) = rows.get(at) else {
        return;
    };
    let last = rows.len() - 1;
    let to = match key {
        Key::Previous => Some(at.saturating_sub(1)),
        Key::Next => Some((at + 1).min(last)),
        Key::First => Some(0),
        Key::Last => Some(last),
        Key::Expand if row.entry.dir && !row.open => {
            bench.files.toggle(&row.path, &bench.target());
            Some(at)
        }
        Key::Expand if row.open => Some((at + 1).min(last)),
        Key::Collapse if row.open => {
            bench.files.toggle(&row.path, &bench.target());
            Some(at)
        }
        Key::Collapse => (rows.iter().take(at)).rposition(|above| above.depth < row.depth),
        Key::Expand => None,
        Key::Activate => {
            click_row(bench, &row.path.clone(), 1, cx);
            Some(at)
        }
        Key::Rename if row.root => None,
        Key::Rename => {
            bench.rename_entry(&row.path.clone(), row.entry.dir, window, cx);
            None
        }
        Key::ShowMenu => {
            open_menu_at(bench.files.keyed_at.get(), window, cx);
            None
        }
    };
    if let Some((to, row)) = to.and_then(|to| Some((to, rows.get(to)?))) {
        bench.files.keyed = Some(row.path.clone());
        bench
            .files
            .scroll
            .scroll_to_item(to, ScrollStrategy::Nearest);
    }
    bench.parts.redraw(&bench.parts.agents, cx);
}

/// Opens the tree's menu over the row drawn at `bounds`, at its bottom-left as the Mac does, by
/// right-clicking there once the key has been handled: Kit's menus open only from a click.
fn open_menu_at(bounds: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut App) {
    let Some(bounds) = bounds else {
        return;
    };
    let position = point(bounds.left() + px(1.), bounds.bottom() - px(1.));
    window.defer(cx, move |window, cx| {
        let modifiers = Modifiers::default();
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Right,
                position,
                modifiers,
                click_count: 1,
            }),
            cx,
        );
    });
}

/// The row a new file's or folder's name is typed in, where it will appear.
fn naming_row(naming: &Naming, depth: usize, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    div()
        .w_full()
        .h(px(crate::theme::dense(ROW_HEIGHT)))
        .pl(px(4.
            + depth as f32 * 13.
            + if naming.dir { 0. } else { 13. }))
        .pr(SPACE_2)
        .flex()
        .items_center()
        .gap(px(5.))
        .capture_key_down(cx.listener(|bench, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                bench.files.naming = None;
                cx.stop_propagation();
                bench.parts.redraw(&bench.parts.agents, cx);
            }
        }))
        .child(
            ui::icon(if naming.dir { Icon::Folder } else { Icon::File }, 16.)
                .text_color(t.text_tertiary),
        )
        .child(
            Input::new(&naming.input)
                .appearance(false)
                .p_0()
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.text_primary),
        )
        .into_any_element()
}

/// Whether `name` can name a file or folder: something, with no path in it.
fn valid_entry_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

impl Workbench {
    /// Asks in the tree for the name of a new file, or folder, in the folder chosen there,
    /// else the file in front's, else the project's.
    pub fn name_new_entry(&mut self, dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(main) = self.files.main_root().map(Path::to_owned) else {
            return;
        };
        let parent = self
            .files
            .selected_dir
            .clone()
            .or_else(|| {
                self.front_file()
                    .and_then(|file| file.parent().map(Path::to_path_buf))
            })
            .filter(|parent| self.files.root_of(parent).is_some())
            .unwrap_or(main);
        self.files.open_down_to(&parent, &self.target());
        self.ask_name(parent, dir, None, window, cx);
    }

    /// Asks in the tree, in `path`'s own row, for the name to give it, with its name up to its
    /// extension chosen.
    pub fn rename_entry(
        &mut self,
        path: &Path,
        dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = path.parent() else {
            return;
        };
        self.ask_name(parent.to_owned(), dir, Some(path.to_owned()), window, cx);
    }

    fn ask_name(
        &mut self,
        parent: PathBuf,
        dir: bool,
        from: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = from
            .as_ref()
            .and_then(|from| from.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = match name.rfind('.') {
            Some(dot) if dot > 0 && !dir => dot,
            _ => name.len(),
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if dir {
                    t!("folder name")
                } else {
                    t!("file name")
                })
                .default_value(name.clone())
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.set_selected_range(0..stem, cx);
        });
        let typing = cx.subscribe_in(
            &input,
            window,
            |bench, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let name = input.read(cx).value().trim().to_owned();
                    bench.make_entry(&name, window, cx);
                }
                InputEvent::Blur => {
                    bench.files.naming = None;
                    bench.parts.redraw(&bench.parts.agents, cx);
                }
                _ => {}
            },
        );
        self.files.naming = Some(Naming {
            parent,
            dir,
            from,
            input,
            _typing: typing,
        });
        self.parts.redraw(&self.parts.agents, cx);
    }

    /// Makes the file or folder named in the tree, opening a new file to write in.
    fn make_entry(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !valid_entry_name(name) {
            return;
        }
        let Some(naming) = self.files.naming.take() else {
            return;
        };
        let path = naming.parent.join(name);
        let made = match &naming.from {
            Some(from) if *from == path => return self.parts.redraw(&self.parts.agents, cx),
            Some(from) => Box::pin(self.target().request_typed::<call::FilesRename>(
                FileRenameParams {
                    from: from.to_string_lossy().into_owned(),
                    to: path.to_string_lossy().into_owned(),
                },
            ))
                as Pin<Box<dyn Future<Output = Result<(), String>> + Send>>,
            None => Box::pin(
                self.target()
                    .request_typed::<call::FilesCreate>(FileCreateParams {
                        path: path.to_string_lossy().into_owned(),
                        dir: naming.dir,
                    }),
            ),
        };
        let (parent, dir, from) = (
            naming.parent,
            naming.dir || naming.from.is_some(),
            naming.from,
        );
        cx.spawn_in(window, async move |bench, cx| {
            let made = made.await;
            bench
                .update(cx, |bench, cx| {
                    match made {
                        Ok(_) => {
                            bench.files.reload(&parent, &bench.target());
                            match &from {
                                Some(from) => bench.follow_rename(from, &path, cx),
                                None if !dir => bench.open_file(&path, cx),
                                None => {}
                            }
                        }
                        Err(error) => bench.notify(toast::error(error), cx),
                    }
                    bench.parts.redraw(&bench.parts.agents, cx);
                })
                .ok();
        })
        .detach();
        self.parts.redraw(&self.parts.agents, cx);
    }

    /// Moves the editors and tabs of `from`, or of the files under it, to the same names under
    /// `to`, each tab in its own place in the strip, leaving the tab in front where it was.
    fn follow_rename(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        crate::editor::renamed(self, &self.place(), from, to, cx);
        self.rename_desk_files(from, to, cx);
        let Some(strip) = self.strip() else {
            return;
        };
        let front = self.tab().map(|tab| tab.id.clone());
        let moved: Vec<(usize, String, PathBuf)> = self
            .tabs(&strip)
            .iter()
            .enumerate()
            .filter_map(|(at, tab)| {
                let (kind, target) = crate::tabs::first_view(&tab.pane)?;
                let rest = Path::new(target).strip_prefix(from).ok()?;
                (kind == PaneKind::Files).then(|| (at, tab.id.clone(), to.join(rest)))
            })
            .collect();
        if moved.is_empty() {
            return;
        }
        let core = self.target();
        cx.spawn(async move |_, _| {
            for (at, old, path) in moved {
                let tab = OpenTab::new(strip.at(), PaneKind::Files, path.to_string_lossy());
                let Ok(tab) = core.request_typed::<call::OpenTab>(tab).await else {
                    continue;
                };
                let _ = core
                    .request_typed::<call::MoveTab>(TabParams {
                        to: Some(at),
                        ..TabParams::new(strip.at(), tab)
                    })
                    .await;
                let _ = core
                    .request_typed::<call::CloseTab>(TabParams::new(strip.at(), old))
                    .await;
            }
            if let Some(front) = front {
                let _ = core
                    .request_typed::<call::ActivateTab>(TabParams::new(strip.at(), front))
                    .await;
            }
        })
        .detach();
    }

    /// Moves `path` to the Trash once the person confirms.
    pub fn delete_entry(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        self.confirm(
            t!("Move \"{name}\" to the Trash?", name = name),
            path.to_string_lossy().into_owned(),
            t!("Move to Trash"),
            true,
            move |bench, yes, _, cx| {
                if !yes {
                    return;
                }
                let deleted = bench
                    .target()
                    .request_typed::<call::FilesDelete>(FilePathParams {
                        path: path.to_string_lossy().into_owned(),
                    });
                let parent = path.parent().map(Path::to_path_buf);
                cx.spawn(async move |bench, cx| {
                    let deleted = deleted.await;
                    bench
                        .update(cx, |bench, cx| {
                            match deleted {
                                Ok(_) => {
                                    if let Some(parent) = &parent {
                                        bench.files.reload(parent, &bench.target());
                                    }
                                }
                                Err(error) => bench.notify(toast::error(error), cx),
                            }
                            bench.parts.redraw(&bench.parts.agents, cx);
                        })
                        .ok();
                })
                .detach();
            },
            cx,
        );
    }

    /// Moves `from` into the folder `into` on the host in front, taking its open editors and
    /// tabs along.
    pub fn move_entry(&mut self, from: PathBuf, into: PathBuf, cx: &mut Context<Self>) {
        let Some(name) = from.file_name() else {
            return;
        };
        let to = into.join(name);
        let moved = self
            .target()
            .request_typed::<call::FilesRename>(FileRenameParams {
                from: from.to_string_lossy().into_owned(),
                to: to.to_string_lossy().into_owned(),
            });
        cx.spawn(async move |bench, cx| {
            let moved = moved.await;
            bench
                .update(cx, |bench, cx| {
                    match moved {
                        Ok(_) => {
                            let core = bench.target();
                            if let Some(parent) = from.parent() {
                                bench.files.reload(parent, &core);
                            }
                            bench.files.reload(&into, &core);
                            bench.files.open_down_to(&into, &core);
                            bench.follow_rename(&from, &to, cx);
                        }
                        Err(error) => bench.notify(toast::error(error), cx),
                    }
                    bench.parts.redraw(&bench.parts.agents, cx);
                })
                .ok();
        })
        .detach();
    }

    /// Copies files from this disk into the folder `into`; another host's core cannot reach
    /// them, so a drop there is refused.
    pub fn copy_in(&mut self, from: Vec<PathBuf>, into: PathBuf, cx: &mut Context<Self>) {
        if self.place() != crate::hosts::Place::This {
            return self.notify(
                toast::error(t!(
                    "Files from this device can't be dropped into another host's project."
                )),
                cx,
            );
        }
        let core = self.target();
        let copies: Vec<_> = (from.iter())
            .map(|from| {
                core.request_typed::<call::FilesCopyInto>(FileCopyIntoParams {
                    from: from.to_string_lossy().into_owned(),
                    dir: into.to_string_lossy().into_owned(),
                })
            })
            .collect();
        cx.spawn(async move |bench, cx| {
            let mut failed = None;
            for copied in copies {
                if let Err(error) = copied.await {
                    failed = Some(error);
                }
            }
            bench
                .update(cx, |bench, cx| {
                    let core = bench.target();
                    bench.files.reload(&into, &core);
                    bench.files.open_down_to(&into, &core);
                    if let Some(error) = failed {
                        bench.notify(toast::error(error), cx);
                    }
                    bench.parts.redraw(&bench.parts.agents, cx);
                })
                .ok();
        })
        .detach();
    }
}
