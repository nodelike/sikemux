//! ⌘O, ⌘⇧S and ⌘⇧O: the projects with the folders under the person's project
//! roots, the SSH hosts, or both.

use sikemux_calls::project_roots::ScanParams;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};
use std::rc::Rc;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::{
    div, AnyElement, App, Context, IntoElement, ParentElement, PathPromptOptions, Styled, Window,
};
use sikemux_calls::ssh::SshHost;
use sikemux_view::device::HostKind;
use sikemux_view::prefs::{PreferenceChange, ProjectRoot, MAX_PROJECT_DEPTH};

use crate::core::Target;
use crate::icons::Icon;
use crate::palette::{Mark, Row, Spec};
use crate::rail::PlaceMark;
use crate::reads::Read;
use crate::theme::{SPACE_2, SPACE_3, TEXT_3XS_H};
use crate::toast;
use crate::ui;
use crate::ui::path::{this_home, tilde};
use crate::workbench::Workbench;
use sikemux_calls::call;
use sikemux_calls::move_agent::MoveParams;
use sikemux_calls::move_agent::MoveToFolder;
use sikemux_calls::new_project;
use sikemux_calls::new_project::CloneProjectParams;
use sikemux_calls::workspace::AddProjectParams;
use sikemux_view::tailscale::TailnetPeer;
use sikemux_view::workspace::ProjectInfo;

const PROJECT: &str = "project:";
const FOLDER: &str = "folder:";
const HOST: &str = "host:";
const NEW: &str = "new:";
const CLONE: &str = "clone:";
const CREATE: &str = "create:";
const SSH_CONFIG: &str = "ssh-config";

/// What happens once a place is picked, past bringing it forward.
#[derive(Clone, Copy, PartialEq)]
pub enum ThenPicked {
    Open,
    StartChat,
    /// Moves the agent `Workbench::moving` names into the project picked.
    MoveAgent,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Picking {
    Projects,
    Hosts,
    Both,
}

impl Picking {
    const ALL: [Picking; 3] = [Picking::Projects, Picking::Hosts, Picking::Both];

    fn id(self) -> &'static str {
        match self {
            Picking::Projects => "project.open",
            Picking::Hosts => "ssh.open",
            Picking::Both => "session.open",
        }
    }

    fn projects(self) -> bool {
        self != Picking::Hosts
    }

    fn hosts(self) -> bool {
        self != Picking::Projects
    }
}

fn host_line(host: &SshHost) -> String {
    let user = host
        .user
        .as_deref()
        .map(|user| format!("{user}@"))
        .unwrap_or_default();
    let port = host
        .port
        .filter(|port| *port != 22)
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    let name = host.hostname.as_deref().unwrap_or(&host.alias);
    format!("{user}{name}{port}")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathProbe {
    Dir,
    NotDir,
    Creatable,
    Missing,
}

#[derive(Default)]
struct PathProbes {
    known: HashMap<String, PathProbe>,
    pending: HashSet<String>,
}

fn probe_path(path: &Path) -> PathProbe {
    if path.is_dir() {
        PathProbe::Dir
    } else if path.symlink_metadata().is_ok() {
        PathProbe::NotDir
    } else if can_make(path) {
        PathProbe::Creatable
    } else {
        PathProbe::Missing
    }
}

fn resolve_typed_path(query: &str) -> Option<(String, Option<String>)> {
    let home = this_home();
    let path = match query.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", home.as_deref()?)
        }
        Some(_) => return None,
        None if query.starts_with('/') => query.to_owned(),
        None => return None,
    };
    let path = path.trim_end_matches('/');
    let path = if path.is_empty() { "/" } else { path };
    Some((path.to_owned(), home))
}

/// What typing offers past the projects: a folder its path names, a clone of the repository
/// its address names, or else a new project of that name.
fn typed(query: &str, make: bool, probes: &RefCell<PathProbes>) -> Option<Row> {
    if resolve_typed_path(query).is_some() {
        return folder_typed(query, make, probes);
    }
    if let Some(name) = new_project::repo_name(query) {
        let web = match query.split_once('@') {
            Some((_, scp)) if !query.contains("://") => {
                format!("https://{}", scp.replacen(':', "/", 1))
            }
            _ => query.to_owned(),
        };
        let mark = crate::chat::link::service_mark(&web).unwrap_or(Icon::Git);
        return Some(
            Row::new(format!("{CLONE}{query}"), t!("Clone {name}", name = name))
                .meta(t!("into a new project"))
                .mark(Mark::Place(mark)),
        );
    }
    (!query.is_empty()).then(|| {
        Row::new(
            format!("{NEW}{query}"),
            t!("New project “{name}”", name = query),
        )
        .meta(t!("with or without a repository"))
        .mark(Mark::Place(Icon::FolderPlus))
        .trailing()
    })
}

/// An address ~/.ssh/config does not name, offered to connect to as typed.
fn host_typed(query: &str, known: &[String]) -> Option<Row> {
    let fresh = !query.is_empty()
        && !query.starts_with('-')
        && !query.contains(char::is_whitespace)
        && !known.iter().any(|alias| alias == query);
    fresh.then(|| {
        Row::new(
            format!("{HOST}{query}"),
            t!("Connect to “{name}”", name = query),
        )
        .mark(Mark::Icon(Icon::Server))
        .trailing()
    })
}

/// A machine on the person's tailnet, reached over SSH by its tailnet name.
fn tailnet_row(peer: &TailnetPeer) -> Row {
    let kind = match peer.os.as_str() {
        "macos" => HostKind::Laptop,
        _ => HostKind::Server,
    };
    let (tone, state) = match peer.online {
        true => (ui::Tone::Ok, t!("Online")),
        false => (ui::Tone::Idle, t!("Offline")),
    };
    let address = peer.dns_name.clone();
    Row::new(format!("{HOST}{address}"), peer.name.clone())
        .tone(tone)
        .meta(state)
        .mark(Mark::Icon(crate::hosts::host_icon(kind)))
        .group(t!("On your tailnet"))
        .also(&peer.dns_name)
        .also_does(Icon::Server, t!("Install Sikemux here"), move |bench| {
            bench.open_install_pane(&address)
        })
}

fn edit_ssh_config_row(hosts: usize) -> Row {
    let count = match hosts {
        1 => t!("1 host").to_owned(),
        count => t!("{count} hosts", count = count).to_owned(),
    };
    Row::new(SSH_CONFIG, t!("Edit ~/.ssh/config"))
        .meta(count)
        .mark(Mark::Icon(Icon::Pencil))
}

/// The folder a typed absolute or `~` path names, to open as a project, or to make first
/// when `make` and nothing is there yet. Reads only background-probed results so typing never
/// blocks the GPUI main thread on `std::fs`.
fn folder_typed(query: &str, make: bool, probes: &RefCell<PathProbes>) -> Option<Row> {
    let (path, home) = resolve_typed_path(query)?;
    let probe = probes.borrow().known.get(&path).copied()?;
    let row = |key: &str| {
        Row::new(format!("{key}{path}"), tilde(&path, home.as_deref()))
            .mark(Mark::Place(Icon::FolderPlus))
    };
    Some(match probe {
        PathProbe::Dir => row(FOLDER).meta(if make && query.ends_with('/') {
            t!("open, or type a new folder's name")
        } else {
            t!("open as project")
        }),
        PathProbe::NotDir => row(FOLDER).meta(t!("a file, not a folder")).disabled(true),
        PathProbe::Creatable if make => row(CREATE).meta(t!("create & open folder")).after_whole(),
        PathProbe::Creatable | PathProbe::Missing => {
            row(FOLDER).meta(t!("no folder here")).disabled(true)
        }
    })
}

/// Whether the missing folder at `path` can be made: the nearest thing above it that exists is
/// a folder this person may write in.
fn can_make(path: &Path) -> bool {
    !path.components().any(|part| part == Component::ParentDir)
        && (path.ancestors().skip(1))
            .find(|above| above.symlink_metadata().is_ok())
            .is_some_and(|above| above.is_dir() && writable(above))
}

#[cfg(unix)]
fn writable(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(folder.as_os_str().as_bytes()).is_ok_and(|folder| {
        // SAFETY: `folder` is a NUL-terminated string that outlives the call.
        unsafe { libc::access(folder.as_ptr(), libc::W_OK) == 0 }
    })
}

#[cfg(not(unix))]
fn writable(_: &Path) -> bool {
    true
}

impl Workbench {
    pub fn toggle_picker(&mut self, picking: Picking, window: &mut Window, cx: &mut Context<Self>) {
        self.moving = None;
        self.open_picker(picking, ThenPicked::Open, window, cx);
    }

    /// The project picker, doing `then` with the project picked.
    pub fn pick_project(&mut self, then: ThenPicked, window: &mut Window, cx: &mut Context<Self>) {
        self.moving = None;
        self.open_picker(Picking::Projects, then, window, cx);
    }

    /// The project picker, moving `agent` into the project or folder picked, as the Mac's
    /// Move to Project… does; its own project is left out.
    pub fn pick_project_for(&mut self, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.moving = Some(agent.to_owned());
        self.open_picker(Picking::Projects, ThenPicked::MoveAgent, window, cx);
    }

    /// The host whose projects the picker lists and acts on: the moving chat's own, else the
    /// host in front.
    fn picking_place(&self) -> crate::hosts::Place {
        match self.moving.as_deref() {
            Some(agent) => self.chat_target(agent).place().clone(),
            None => self.place(),
        }
    }

    /// The agent the picker moves, and the folder it is in now.
    fn moving_from(&self) -> Option<(&str, &Path)> {
        let agent = self.moving.as_deref()?;
        let held = self
            .view_at(&self.picking_place())?
            .workspace
            .agents
            .iter()
            .find(|held| held.id == agent)?;
        Some((agent, held.cwd.as_path()))
    }

    /// Asks again what lies under the project roots, for either project picker to offer.
    pub(crate) fn read_project_folders(&self) {
        self.scan_roots(self.preferences().project_roots.clone());
    }

    fn scan_roots(&self, roots: Vec<ProjectRoot>) {
        if !roots.is_empty() {
            Target::here(&self.asks)
                .answer::<call::ProjectRoots>(Read::PickerFolders, ScanParams { roots });
        }
    }

    /// The path a picker row stands for on this computer.
    fn row_path(&self, key: &str) -> Option<String> {
        if let Some(path) = key.strip_prefix(FOLDER) {
            return Some(path.to_owned());
        }
        let id = key.strip_prefix(PROJECT)?;
        let view = self.view_at(&crate::hosts::Place::This)?;
        let project = view
            .workspace
            .projects
            .iter()
            .find(|project| project.id == id)?;
        Some(project.path.to_string_lossy().into_owned())
    }

    /// The project folder the chosen row lies in, with its two settings, or a typed folder
    /// that is not one yet.
    fn picker_foot(
        &self,
        row: &Row,
        probes: &RefCell<PathProbes>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.picking_place() != crate::hosts::Place::This {
            return None;
        }
        let path = self.row_path(&row.key)?;
        let roots = &self.preferences().project_roots;
        let held = roots
            .iter()
            .filter(|root| path == root.path || path.starts_with(&format!("{}/", root.path)))
            .max_by_key(|root| root.path.len())
            .cloned();
        let listed = held.is_some();
        let is_known_dir = !row.disabled
            && (probes.borrow().known.get(&path) == Some(&PathProbe::Dir)
                || self
                    .reads
                    .picker_folders
                    .iter()
                    .any(|found| found.path == path));
        let root = match held {
            Some(root) => root,
            None if row.key.starts_with(FOLDER) && is_known_dir => ProjectRoot {
                path,
                depth: 0,
                self_index: false,
            },
            None => return None,
        };
        let below = format!("{}/", root.path);
        let repos = (self.reads.picker_folders.iter())
            .filter(|found| found.path.starts_with(&below))
            .count();
        let said = match (listed, repos) {
            (false, _) => t!("not a project folder").to_owned(),
            (true, 0) => t!("no repos").to_owned(),
            (true, 1) => t!("1 repo").to_owned(),
            (true, n) => t!("{count} repos", count = n),
        };
        let shown = tilde(&root.path, this_home().as_deref());
        let bench = cx.entity().downgrade();
        let set = move |root: ProjectRoot, window: &mut Window, cx: &mut App| {
            let _ = bench.update(cx, |bench, cx| bench.set_root(root, window, cx));
        };
        let set = std::rc::Rc::new(set);
        let (tick, step) = (set.clone(), set);
        let (ticked, stepped) = (root.clone(), root.clone());
        Some(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(SPACE_3)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(SPACE_2)
                        .child(ui::mono(shown, TEXT_3XS_H, cx).truncate())
                        .child(ui::meta(said, cx).flex_none()),
                )
                .child(
                    Checkbox::new("picker-root-itself")
                        .label(t!("Index itself"))
                        .checked(root.self_index)
                        .on_click(move |on: &bool, window, cx| {
                            let mut root = ticked.clone();
                            root.self_index = *on;
                            tick(root, window, cx);
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(SPACE_2)
                        .child(ui::meta(t!("Depth"), cx))
                        .child(ui::stepper(
                            "picker-root-depth",
                            root.depth,
                            MAX_PROJECT_DEPTH,
                            move |depth, window, cx| {
                                let mut root = stepped.clone();
                                root.depth = depth;
                                step(root, window, cx);
                            },
                            cx,
                        )),
                )
                .into_any_element(),
        )
    }

    /// Saves a project folder's settings from the picker, adding it when new, and searches
    /// the folders again with them at once.
    fn set_root(&mut self, root: ProjectRoot, window: &mut Window, cx: &mut Context<Self>) {
        let mut roots = self.preferences().project_roots.clone();
        match roots.iter_mut().find(|held| held.path == root.path) {
            Some(held) => *held = root,
            None => roots.push(root),
        }
        crate::settings::set(self, PreferenceChange::ProjectRoots(roots.clone()));
        self.scan_roots(roots);
        if let Some(palette) = self.overlays.palette.as_ref() {
            palette.refocus(window, cx);
        }
        self.parts.redraw(&self.parts.finder, cx);
    }

    /// Makes the folder at `path` a project, answering its id, or tells the person why not.
    pub(crate) fn add_project(
        &self,
        path: &str,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Task<Option<String>> {
        let added = Target::here(&self.asks).request_typed::<call::AddProject>(AddProjectParams {
            path: path.into(),
            name: None,
            id: None,
            space: self.shown_space(),
        });
        cx.spawn(async move |bench, cx| match added.await {
            Ok(project) => Some(project.id),
            Err(error) => {
                let note = toast::error(t!(
                    "The folder did not open as a project: {error}",
                    error = error
                ));
                let _ = bench.update(cx, |bench, cx| bench.notify(note, cx));
                None
            }
        })
    }

    fn open_picker(
        &mut self,
        picking: Picking,
        then: ThenPicked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if picking.projects() {
            self.read_project_folders();
        }
        if picking.hosts() {
            self.read_ssh_hosts();
        }
        let moved = self.moving.as_deref().and_then(|agent| {
            let held = self
                .view_at(&self.picking_place())?
                .workspace
                .agents
                .iter()
                .find(|held| held.id == agent)?;
            Some(match &held.name {
                Some(name) => format!("@{name}"),
                None => held.title.clone(),
            })
        });
        let placeholder = match (picking, then) {
            (_, ThenPicked::MoveAgent) => {
                t!("move {agent} to…", agent = moved.unwrap_or_default())
            }
            (_, ThenPicked::StartChat) => {
                t!("start a chat in a project or type a path…").to_owned()
            }
            (Picking::Projects, _) => {
                t!("open a project, type a path, a new name or a repo URL…").to_owned()
            }
            (Picking::Hosts, _) => t!("connect to a host…").to_owned(),
            (Picking::Both, _) => {
                t!("open a project or host, or type a path, name or repo URL…").to_owned()
            }
        };
        let spec = Spec::new(
            picking.id(),
            placeholder,
            self.places(picking),
            move |row, bench, window, cx| {
                bench.open_place(&row.key, then, window, cx);
            },
        )
        .empty(if picking == Picking::Hosts {
            t!("no hosts in ~/.ssh/config match")
        } else {
            t!("no projects match")
        });
        let moving = then == ThenPicked::MoveAgent;
        let make = !moving && self.picking_place() == crate::hosts::Place::This;
        let spec = match picking.projects() {
            true if make => spec.aside(
                Icon::FolderPlus,
                t!("New project…"),
                move |bench, window, cx| {
                    bench.close_palette(window, cx);
                    bench.new_project("", then, window, cx);
                },
            ),
            _ => spec,
        };
        let spec = match picking.projects() {
            true => {
                let probes = Rc::new(RefCell::new(PathProbes::default()));
                let typed_probes = Rc::clone(&probes);
                let foot_probes = Rc::clone(&probes);
                let typing_probes = Rc::clone(&probes);
                let palette_id = picking.id();
                let mut spec = spec
                    .typed(move |query| match moving {
                        true => folder_typed(query, false, &typed_probes),
                        false => typed(query, make, &typed_probes),
                    })
                    .foot(move |row, bench, cx| bench.picker_foot(row, &foot_probes, cx))
                    .aside(Icon::Folder, t!("Open folder"), move |bench, window, cx| {
                        bench.close_palette(window, cx);
                        let picked = cx.prompt_for_paths(PathPromptOptions {
                            files: false,
                            directories: true,
                            multiple: false,
                            prompt: None,
                        });
                        cx.spawn_in(window, async move |bench, cx| {
                            let Ok(Ok(Some(paths))) = picked.await else {
                                return;
                            };
                            let Some(path) = paths.first() else {
                                return;
                            };
                            let key = format!("{FOLDER}{}", path.to_string_lossy());
                            let _ = bench.update_in(cx, |bench, window, cx| {
                                bench.open_place(&key, then, window, cx)
                            });
                        })
                        .detach();
                    });
                spec.typing = Some(Rc::new(move |bench, _window, cx| {
                    let Some(query) = bench
                        .overlays
                        .palette
                        .as_ref()
                        .filter(|palette| palette.id() == palette_id)
                        .map(|palette| palette.query(cx))
                    else {
                        return;
                    };
                    let Some((path, _)) = resolve_typed_path(query.trim()) else {
                        return;
                    };
                    {
                        let mut state = typing_probes.borrow_mut();
                        if state.known.contains_key(&path) || !state.pending.insert(path.clone()) {
                            return;
                        }
                    }
                    let probe_target = path.clone();
                    let probed = cx
                        .background_executor()
                        .spawn(async move { probe_path(Path::new(&probe_target)) });
                    let probes_done = Rc::clone(&typing_probes);
                    cx.spawn(async move |bench, cx| {
                        let result = probed.await;
                        let _ = bench.update(cx, |bench, cx| {
                            {
                                let mut state = probes_done.borrow_mut();
                                state.pending.remove(&path);
                                state.known.insert(path, result);
                            }
                            if let Some(palette) = bench
                                .overlays
                                .palette
                                .as_mut()
                                .filter(|palette| palette.id() == palette_id)
                            {
                                palette.refilter(cx);
                                bench.parts.redraw(&bench.parts.finder, cx);
                            }
                        });
                    })
                    .detach();
                }));
                spec
            }
            false => spec,
        };
        let spec = match picking {
            Picking::Hosts => {
                let aliases = self.reads.ssh_hosts.iter().map(|host| &host.alias);
                let peers = self.reads.tailscale.peers.iter().map(|peer| &peer.dns_name);
                let known: Vec<String> = aliases.chain(peers).cloned().collect();
                spec.typed(move |query| host_typed(query, &known))
                    .last(edit_ssh_config_row(self.reads.ssh_hosts.len()))
            }
            _ => spec,
        };
        self.toggle_palette(spec, window, cx);
    }

    /// Lists what the core answered since the picker opened.
    pub fn picker_answered(&mut self, cx: &mut Context<Self>) {
        let Some(picking) = Picking::ALL.into_iter().find(|picking| {
            self.overlays
                .palette
                .as_ref()
                .is_some_and(|open| open.id() == picking.id())
        }) else {
            return;
        };
        let rows = self.places(picking);
        let hosts = self.reads.ssh_hosts.len();
        if let Some(palette) = self.overlays.palette.as_mut() {
            if picking == Picking::Hosts {
                palette.last_row(edit_ssh_config_row(hosts));
            }
            palette.refill(rows, cx);
        }
        self.parts.redraw(&self.parts.finder, cx);
    }

    fn places(&self, picking: Picking) -> Vec<Row> {
        let mut rows = Vec::new();
        if picking.projects() {
            let place = self.picking_place();
            let projects =
                (self.view_at(&place)).map_or(&[][..], |view| view.workspace.projects.as_slice());
            let home = self.home_at(&place);
            let from = self.moving_from().map(|(_, from)| from);
            for project in projects
                .iter()
                .filter(|project| Some(project.path.as_path()) != from)
            {
                let path = tilde(&project.path.to_string_lossy(), home.as_deref());
                let folder = (project.path.parent())
                    .filter(|_| !project.kept_by_sikemux())
                    .map(|folder| tilde(&folder.to_string_lossy(), home.as_deref()))
                    .unwrap_or_default();
                rows.push(
                    Row::new(format!("{PROJECT}{}", project.id), project.name.clone())
                        .path(folder)
                        .mark(Mark::Project(PlaceMark::of_project(self, Some(project))))
                        .group(t!("Projects"))
                        .also(&path),
                );
            }
            let added = |path: &str| {
                projects
                    .iter()
                    .any(|project| project.path == Path::new(path))
            };
            let found =
                (self.reads.picker_folders.iter()).filter(|_| place == crate::hosts::Place::This);
            for folder in found {
                let (name, path) = (folder.name.as_str(), folder.path.as_str());
                if added(path) {
                    continue;
                }
                let shown = tilde(path, this_home().as_deref());
                let folder = shown
                    .strip_suffix(name)
                    .map(|folder| folder.trim_end_matches('/'))
                    .unwrap_or(&shown)
                    .to_owned();
                rows.push(
                    Row::new(format!("{FOLDER}{path}"), name.to_owned())
                        .path(folder)
                        .mark(Mark::Place(Icon::FolderPlus))
                        .group(t!("Folders"))
                        .also(&shown),
                );
            }
        }
        if picking.hosts() {
            for host in &self.reads.ssh_hosts {
                let alias = host.alias.as_str();
                let line = host_line(host);
                rows.push(
                    Row::new(format!("{HOST}{alias}"), alias.to_owned())
                        .meta(line.clone())
                        .mark(Mark::Icon(crate::hosts::host_icon(HostKind::Server)))
                        .group(t!("SSH hosts"))
                        .also(&line),
                );
            }
            rows.extend(self.reads.tailscale.peers.iter().map(tailnet_row));
        }
        rows
    }

    pub(crate) fn open_place(
        &mut self,
        key: &str,
        then: ThenPicked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if then == ThenPicked::MoveAgent {
            let Some(agent) = self.moving.take() else {
                return;
            };
            let host = self.chat_target(&agent);
            if let Some(project) = key.strip_prefix(PROJECT) {
                host.call_typed::<call::MoveAgentToProject>(MoveParams {
                    agent_id: agent,
                    project: project.to_owned(),
                });
            } else if let Some(path) = key.strip_prefix(FOLDER) {
                host.call_typed::<call::MoveAgentToFolder>(MoveToFolder {
                    agent_id: agent,
                    path: path.into(),
                });
            }
            return;
        }
        if let Some(project) = key.strip_prefix(PROJECT) {
            let opens_on_chat = self.opens_on_chat(project);
            self.activate_project(project, cx);
            self.follow_space_of(project, cx);
            if then == ThenPicked::StartChat && !opens_on_chat {
                self.start_chat_in(project, window, cx);
            }
        } else if let Some(path) = key.strip_prefix(FOLDER) {
            let added = self.add_project(path, cx);
            cx.spawn_in(window, async move |bench, cx| {
                let Some(project) = added.await else {
                    return;
                };
                let _ = bench.update_in(cx, |bench, window, cx| {
                    let opens_on_chat = bench.opens_on_chat(&project);
                    bench.activate_project(&project, cx);
                    if then == ThenPicked::StartChat && !opens_on_chat {
                        bench.start_chat_in(&project, window, cx);
                    }
                });
            })
            .detach();
        } else if let Some(path) = key.strip_prefix(CREATE) {
            self.make_folder(path.to_owned(), then, window, cx);
        } else if let Some(name) = key.strip_prefix(NEW) {
            self.new_project(name, then, window, cx);
        } else if let Some(url) = key.strip_prefix(CLONE) {
            let space = (self.place() == crate::hosts::Place::This)
                .then(|| self.shown_space())
                .flatten();
            let made = self
                .target()
                .request_typed::<call::CloneProject>(CloneProjectParams {
                    url: url.to_owned(),
                    space,
                });
            self.made_project(made, ThenPicked::Open, window, cx);
        } else if let Some(alias) = key.strip_prefix(HOST) {
            self.open_ssh_terminal(alias, cx);
        } else if key == SSH_CONFIG {
            self.edit_ssh_config(None, cx);
        }
    }

    /// Makes the folder at `path` on this host, parents and all, then opens it as a project.
    fn make_folder(
        &mut self,
        path: String,
        then: ThenPicked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = path.clone();
        let made = cx
            .background_executor()
            .spawn(async move { std::fs::create_dir_all(folder) });
        cx.spawn_in(window, async move |bench, cx| {
            let made = made.await;
            let _ = bench.update_in(cx, |bench, window, cx| match made {
                Ok(()) => {
                    let said = t!("Made {path}", path = tilde(&path, this_home().as_deref()));
                    bench.notify(toast::success(said), cx);
                    bench.open_place(&format!("{FOLDER}{path}"), then, window, cx);
                }
                Err(error) => bench.notify(
                    toast::error(t!("No project made: {error}", error = error)),
                    cx,
                ),
            });
        })
        .detach();
    }

    fn made_project(
        &mut self,
        made: impl std::future::Future<Output = Result<ProjectInfo, String>> + 'static,
        then: ThenPicked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |bench, cx| {
            let made = made.await;
            let _ = bench.update_in(cx, |bench, window, cx| {
                bench.show_made(made, then, window, cx)
            });
        })
        .detach();
    }

    /// Brings forward the project the core made, saying where, or says why it was not made.
    pub(crate) fn show_made(
        &mut self,
        made: Result<ProjectInfo, String>,
        then: ThenPicked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match made {
            Ok(project) => {
                let home = self.home_at(&self.place());
                let path = tilde(&project.path.to_string_lossy(), home.as_deref());
                let said = match project.cloning {
                    Some(_) => t!("Cloning into {path}", path = path),
                    None => t!("Made {path}", path = path),
                };
                self.notify(toast::success(said), cx);
                let opens_on_chat = self.opens_on_chat(&project.id);
                self.activate_project(&project.id, cx);
                if then == ThenPicked::StartChat && !opens_on_chat {
                    self.start_chat_in(&project.id, window, cx);
                }
            }
            Err(error) => self.notify(
                toast::error(t!("No project made: {error}", error = error)),
                cx,
            ),
        }
    }
}
