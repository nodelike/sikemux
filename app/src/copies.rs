//! A project as the rail lists it, once for every host that holds a copy (ADR 0023): which copy
//! is in front, and how the person moves to another copy or makes one on a host without.

use crate::ui::Clicks;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, radians, Anchor, AnyElement, App, Context, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Transformation, Window,
};
use sikemux_calls::call;
use sikemux_calls::hosts::{MoveChatToHostParams, Reach};
use sikemux_calls::workspace::MoveProjectParams;
use sikemux_view::layout::{At, OpenTab, PaneKind};
use sikemux_view::prefs::{PreferenceChange, ProjectSort};
use sikemux_view::workspace::{ProjectGit, ProjectInfo};
use std::f32::consts::FRAC_PI_2;

use crate::core::Target;
use crate::hosts::{HostChoice, Place};
use crate::icons::Icon;
use crate::theme::{radius_1, Tokens, SPACE_1H, TEXT_2XS};
use crate::ui;
use crate::workbench::Workbench;

/// The copy a project's row goes to: the one in front, else the one last in front, else the
/// first in reach; one on a host out of reach only when no copy is in reach.
fn pick_copy<'a>(
    folded: &'a Folded,
    in_front: Option<&'a HostCopy>,
    chosen: Option<&String>,
) -> Option<&'a HostCopy> {
    let reached = |copy: &&HostCopy| !copy.away;
    in_front
        .or_else(|| {
            let chosen = chosen?;
            (folded.copies.iter())
                .filter(reached)
                .find(|copy| copy.front_key() == *chosen)
        })
        .or_else(|| folded.copies.iter().find(reached))
        .or_else(|| folded.copies.first())
}

/// The copies last in front with `copy` as the one of `identity`, when that changes them.
fn noted(
    fronts: &BTreeMap<String, String>,
    identity: &str,
    copy: &HostCopy,
) -> Option<BTreeMap<String, String>> {
    let key = copy.front_key();
    if fronts.get(identity) == Some(&key) {
        return None;
    }
    let mut fronts = fronts.clone();
    fronts.insert(identity.to_owned(), key);
    Some(fronts)
}

/// One host's copy of a project.
#[derive(Clone, PartialEq)]
pub struct HostCopy {
    pub place: Place,
    /// The project's id on that host.
    pub project: String,
    pub host: SharedString,
    pub path: PathBuf,
    pub git: Option<ProjectGit>,
    /// That host is out of reach, so the copy is as it last said.
    pub away: bool,
}

impl HostCopy {
    pub fn choice(&self) -> HostChoice {
        match &self.place {
            Place::This => HostChoice::This,
            Place::Account(key) => HostChoice::Account(key.clone()),
        }
    }

    /// What the person's choice of the copy in front keeps it by: its host and its project
    /// there, so one of two clones on a host can be the one in front.
    pub fn front_key(&self) -> String {
        format!("{}/{}", self.choice().key(), self.project)
    }
}

/// A project the rail lists once, with this host's copy first when it holds one.
#[derive(Clone)]
pub struct Folded {
    pub name: String,
    pub identity: Option<String>,
    /// This host's own project, when it holds a copy.
    pub own: Option<ProjectInfo>,
    /// This host's other projects of the same repository, its other clones.
    pub clones: Vec<ProjectInfo>,
    pub copies: Vec<HostCopy>,
}

impl Folded {
    /// What the person's order keeps it by: its identity, else its row's key.
    pub fn order_key(&self) -> String {
        self.identity.clone().unwrap_or_else(|| self.key())
    }

    /// This host's copies, the one its row stands for first.
    pub fn here(&self) -> impl Iterator<Item = &ProjectInfo> {
        self.own.iter().chain(&self.clones)
    }

    /// What tells its rows apart: this host's project, else the first copy's.
    pub fn key(&self) -> String {
        match (&self.own, self.copies.first()) {
            (Some(own), _) => own.id.clone(),
            (None, Some(copy)) => format!("{}:{}", copy.choice().key(), copy.project),
            (None, None) => self.name.clone(),
        }
    }
}

fn fold_workspace(
    projects: &[ProjectInfo],
    elsewhere: &[sikemux_view::workspace::ProjectElsewhere],
    this_host: &str,
    sort: ProjectSort,
    order: &[String],
    include_space_homes: bool,
) -> Vec<Folded> {
    let mut folded: Vec<Folded> = Vec::new();
    for project in projects {
        if project.space_home && !include_space_homes {
            continue;
        }
        let is_wt = sikemux_view::workspace::is_worktree_path(&project.path);
        let display_name = sikemux_view::workspace::canonical_project_name(
            &project.name,
            &project.path,
            project.identity.as_deref(),
        );
        let here = HostCopy {
            place: Place::This,
            project: project.id.clone(),
            host: this_host.to_owned().into(),
            path: project.path.clone(),
            git: project.git.clone(),
            away: false,
        };
        let elsewhere_copies = project.copies.iter().map(copy_of);
        let same = (project.identity.as_ref()).and_then(|identity| {
            (folded.iter_mut()).find(|f| f.identity.as_ref() == Some(identity))
        });
        match same {
            Some(same) => {
                let promote = !is_wt
                    && same
                        .own
                        .as_ref()
                        .is_some_and(|own| sikemux_view::workspace::is_worktree_path(&own.path));
                if promote {
                    same.name = display_name;
                    if let Some(previous) = same.own.replace(project.clone()) {
                        same.clones.push(previous);
                    }
                    same.copies.insert(0, here);
                } else {
                    same.copies.push(here);
                    same.clones.push(project.clone());
                }
                for copy in elsewhere_copies {
                    let listed = (same.copies.iter())
                        .any(|held| held.place == copy.place && held.project == copy.project);
                    if !listed {
                        same.copies.push(copy);
                    }
                }
            }
            None => folded.push(Folded {
                name: display_name,
                identity: project.identity.clone(),
                copies: std::iter::once(here).chain(elsewhere_copies).collect(),
                own: Some(project.clone()),
                clones: Vec::new(),
            }),
        }
    }
    let elsewhere = elsewhere
        .iter()
        .filter(|project| {
            include_space_homes
                || !project
                    .identity
                    .as_deref()
                    .is_some_and(|id| id.starts_with("ws:space:"))
        })
        .map(|project| {
            let mut copies: Vec<HostCopy> = project.copies.iter().map(copy_of).collect();
            sikemux_base::sort::by_key(&mut copies, |copy| {
                sikemux_view::workspace::is_worktree_path(&copy.path)
            });
            let name = project
                .copies
                .iter()
                .find(|copy| !sikemux_view::workspace::is_worktree_path(&copy.path))
                .map(|copy| copy.name.clone())
                .unwrap_or_else(|| match project.copies.first() {
                    Some(first) => sikemux_view::workspace::canonical_project_name(
                        &project.name,
                        &first.path,
                        project.identity.as_deref(),
                    ),
                    None => project.name.clone(),
                });
            Folded {
                name,
                identity: project.identity.clone(),
                own: None,
                clones: Vec::new(),
                copies,
            }
        });
    folded.extend(elsewhere);
    if sort == ProjectSort::Manual && !order.is_empty() {
        let at = |row: &Folded| {
            let key = row.order_key();
            order
                .iter()
                .position(|kept| *kept == key)
                .unwrap_or(usize::MAX)
        };
        sikemux_base::sort::by_key(&mut folded, at);
    }
    folded
}

impl Workbench {
    fn folded_workspace(&self, include_space_homes: bool) -> Vec<Folded> {
        let Some(view) = self.this_view() else {
            return Vec::new();
        };
        let this_host = t!("This host");
        fold_workspace(
            &view.workspace.projects,
            &view.workspace.elsewhere,
            this_host,
            self.project_sort(),
            &self.preferences().project_order,
            include_space_homes,
        )
    }

    /// Every project the rail lists: this host's in its order, then those only other hosts hold.
    pub fn folded(&self) -> Vec<Folded> {
        self.folded_workspace(false)
    }

    /// Every project including workspace `@Chief` homes, for agent and terminal listings.
    pub fn folded_all(&self) -> Vec<Folded> {
        self.folded_workspace(true)
    }

    /// The person dropped the project row `dragged` on the row `target`: it takes that row's
    /// place in the order the rail keeps, and this host's own list moves with it when both
    /// rows are this host's.
    pub fn drop_project(&mut self, dragged: &str, target: &str, cx: &mut Context<Self>) {
        if dragged == target {
            return;
        }
        let listed = self.folded();
        let Some(to) = listed.iter().position(|row| row.key() == target) else {
            return;
        };
        let mut order: Vec<String> = listed.iter().map(Folded::order_key).collect();
        let Some(from) = listed.iter().position(|row| row.key() == dragged) else {
            return;
        };
        let moved = order.remove(from);
        order.insert(to, moved);
        let own_index = (self.this_view().into_iter())
            .flat_map(|view| &view.workspace.projects)
            .position(|project| project.id == target);
        let both_own = listed.get(from).is_some_and(|row| row.own.is_some());
        if let (Some(index), true) = (own_index, both_own) {
            Target::here(&self.asks).call_typed::<call::MoveProject>(MoveProjectParams {
                id: dragged.to_owned(),
                index,
            });
        }
        if self.project_sort() != ProjectSort::Manual {
            crate::settings::set(self, PreferenceChange::ProjectSort(ProjectSort::Manual));
            let note = crate::toast::info(t!("Projects now keep the order you drag them in"));
            self.notify(note, cx);
        }
        crate::settings::set(self, PreferenceChange::ProjectOrder(order));
    }

    /// The copy of `folded` that is the project in front, if one is.
    pub fn copy_in_front<'a>(&self, folded: &'a Folded) -> Option<&'a HostCopy> {
        let place = self.place();
        let project = self.project()?;
        (folded.copies.iter()).find(|copy| copy.place == place && copy.project == project.id)
    }

    /// Whether the side rail leaves `folded` out: only hosts that failed to answer hold it, and
    /// it isn't the project in front.
    pub fn left_off_rail(&self, folded: &Folded) -> bool {
        folded.own.is_none()
            && self.copy_in_front(folded).is_none()
            && (folded.copies.iter()).all(|copy| match &copy.place {
                Place::This => false,
                Place::Account(key) => (self.reads.hosts.iter())
                    .any(|row| row.id.as_ref() == Some(key) && row.reach == Reach::Away),
            })
    }

    /// The copy of `folded` the person works on, as [`pick_copy`] picks it.
    pub fn front_copy<'a>(&self, folded: &'a Folded) -> Option<&'a HostCopy> {
        let chosen = (folded.identity.as_ref())
            .and_then(|identity| self.preferences().front_copies.get(identity));
        pick_copy(folded, self.copy_in_front(folded), chosen)
    }

    /// The project in front, as the rail lists it.
    pub fn folded_in_front(&self) -> Option<Folded> {
        (self.folded().into_iter()).find(|folded| self.copy_in_front(folded).is_some())
    }

    /// The project in front, including workspace `@Chief` homes.
    pub fn folded_all_in_front(&self) -> Option<Folded> {
        (self.folded_all().into_iter()).find(|folded| self.copy_in_front(folded).is_some())
    }

    /// The project `project` on `place`, as the rail lists it.
    pub fn folded_of(&self, place: &Place, project: &str) -> Option<Folded> {
        (self.folded().into_iter()).find(|folded| {
            folded
                .copies
                .iter()
                .any(|copy| copy.place == *place && copy.project == project)
        })
    }

    /// The project `project` on `place`, including workspace `@Chief` homes.
    pub fn folded_all_of(&self, place: &Place, project: &str) -> Option<Folded> {
        (self.folded_all().into_iter()).find(|folded| {
            folded
                .copies
                .iter()
                .any(|copy| copy.place == *place && copy.project == project)
        })
    }

    /// Puts `copy` of the project known as `identity` in front: its host, then the project there.
    pub fn go_to_copy(&mut self, copy: &HostCopy, identity: Option<&str>, cx: &mut Context<Self>) {
        let host_changed = self.choose_host_only(copy.choice(), cx);
        self.activate_project_impl(&copy.project, host_changed, cx);
        self.remember_copy(identity, copy);
    }

    /// Remembers the copy in front as the one its project's row goes back to, however the
    /// person got there: a chat's row, the host's row, the palette or Back.
    pub(crate) fn note_front_copy(&mut self) {
        let front = match self.strip() {
            Some(crate::workbench::Strip::Project(project)) => Some((self.place(), project)),
            _ => None,
        };
        if front.is_none() || self.front_copy_noted == front {
            return;
        }
        let Some(folded) = self.folded_in_front() else {
            return;
        };
        if let Some(copy) = self.copy_in_front(&folded) {
            self.remember_copy(folded.identity.as_deref(), copy);
        }
        self.front_copy_noted = front;
    }

    /// Moves the new chat `agent` onto `copy`, on its host, and puts it in front there. The
    /// chat's own core hands it over, with its draft, agent, model and effort.
    pub fn move_chat_to_copy(
        &mut self,
        agent: &str,
        copy: &HostCopy,
        identity: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.host_key(&copy.place) else {
            return;
        };
        self.keep_draft(agent, cx);
        let moving = self
            .chat_target(agent)
            .request_typed::<call::MoveChatToHost>(MoveChatToHostParams {
                agent_id: agent.to_owned(),
                host,
                project: copy.project.clone(),
            });
        let (copy, identity) = (copy.clone(), identity.map(str::to_owned));
        let agent = agent.to_owned();
        cx.spawn(async move |bench, cx| {
            let moved = moving.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.end_chat_sync(&agent, cx);
                match moved {
                    Ok(_) => bench.go_to_copy(&copy, identity.as_deref(), cx),
                    Err(error) => bench.notify(
                        crate::toast::error(t!(
                            "The chat stayed where it was: {error}",
                            error = error
                        )),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    /// Notes that the person works on the project known as `identity` in `copy`, so its row
    /// goes there next time.
    pub fn remember_copy(&self, identity: Option<&str>, copy: &HostCopy) {
        let Some(identity) = identity else {
            return;
        };
        if let Some(fronts) = noted(&self.preferences().front_copies, identity, copy) {
            crate::settings::set(self, PreferenceChange::FrontCopies(fronts));
        }
    }

    /// Opens the settings of `copy`'s project on its host.
    pub fn open_copy_settings(&self, copy: &HostCopy) {
        Target::new(&self.asks, copy.place.clone()).call_typed::<call::OpenTab>(OpenTab::new(
            At::project(&copy.project),
            PaneKind::ProjectSettings,
            copy.path.to_string_lossy(),
        ));
    }

    /// The account's hosts that hold no copy of `folded`, this one too: each one's key, its
    /// name, and whether this app reaches it.
    pub fn copy_targets(&self, folded: &Folded) -> Vec<(String, SharedString, bool)> {
        if folded.identity.is_none() {
            return Vec::new();
        }
        let this = (self.remote.as_ref())
            .filter(|_| !(folded.copies.iter()).any(|copy| copy.place == Place::This))
            .map(|remote| {
                (
                    remote.core_id.clone(),
                    SharedString::from(t!("This host")),
                    true,
                )
            });
        let others = (self.host_choices().into_iter())
            .filter_map(|option| match option.choice {
                HostChoice::Account(key) => Some((key, option.label)),
                _ => None,
            })
            .filter(|(key, _)| {
                !(folded.copies.iter()).any(|copy| copy.place == Place::Account(key.clone()))
            })
            .map(|(key, label)| {
                let reached = self.feeds.host(&key).is_some_and(|feed| feed.reached);
                (key, label, reached)
            });
        this.into_iter().chain(others).collect()
    }

    /// Where the host `key` is, as this app reaches it: this host by its own key, else that
    /// account host.
    pub fn place_of(&self, key: &str) -> Place {
        match &self.remote {
            Some(remote) if remote.core_id == key => Place::This,
            _ => Place::Account(key.to_owned()),
        }
    }

    /// The space `folded` is listed in: the one the person put any of this host's copies in,
    /// else the one a copy has from its parent, else, while only other hosts hold it, the one
    /// the person put the repository in.
    pub fn space_of<'a>(&'a self, folded: &'a Folded) -> Option<&'a str> {
        match &folded.own {
            Some(_) => {
                let (followed, chosen): (Vec<_>, Vec<_>) =
                    (folded.here()).partition(|project| project.space_followed);
                if let Some(space) = chosen.iter().find_map(|project| project.space.as_deref()) {
                    Some(space)
                } else if chosen.iter().any(|project| project.space_unassigned) {
                    None
                } else {
                    followed
                        .into_iter()
                        .find_map(|project| project.space.as_deref())
                }
            }
            None => (folded.identity.as_ref())
                .and_then(|identity| self.preferences().elsewhere_spaces.get(identity))
                .map(String::as_str),
        }
    }

    /// Lists the project known as `identity`, which only other hosts hold, in `space`.
    pub fn set_elsewhere_space(&self, identity: &str, space: Option<String>) {
        let mut spaces = self.preferences().elsewhere_spaces.clone();
        match space {
            Some(space) => spaces.insert(identity.to_owned(), space),
            None => spaces.remove(identity),
        };
        crate::settings::set(self, PreferenceChange::ElsewhereSpaces(spaces));
    }

    /// The project, by its id on the host `host`, of the copy the person has in front of the
    /// project `project` of the host at `from`, when that copy is on `host`.
    pub fn copy_in_front_on(&self, from: &Place, project: &str, host: &str) -> Option<String> {
        let target = self.place_of(host);
        let folded = (self.folded().into_iter()).find(|folded| {
            (folded.copies.iter()).any(|copy| copy.place == *from && copy.project == project)
        })?;
        let front = self.front_copy(&folded)?;
        (front.place == target).then(|| front.project.clone())
    }

    /// The account's key for the host at `place`.
    pub fn host_key(&self, place: &Place) -> Option<String> {
        match place {
            Place::Account(key) => Some(key.clone()),
            Place::This => self.remote.as_ref().map(|remote| remote.core_id.clone()),
        }
    }

    /// A project of the host at `place`, by its id there.
    pub fn project_on(&self, place: &Place, id: &str) -> Option<&ProjectInfo> {
        (self.view_at(place)?.workspace.projects.iter()).find(|project| project.id == id)
    }
}

fn copy_of(copy: &sikemux_view::workspace::ProjectCopy) -> HostCopy {
    HostCopy {
        place: Place::Account(copy.host.clone()),
        project: copy.project.clone(),
        host: copy.host_name.clone().into(),
        path: copy.path.clone(),
        git: copy.git.clone(),
        away: copy.away,
    }
}

pub type MenuItems = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// What the copy switch offers: each copy, the one in front ticked, then a copy on each host
/// without one.
pub fn copy_menu(
    bench: &Workbench,
    folded: &Folded,
    cx: &Context<Workbench>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let open_on = open_on_menu(bench, folded, cx);
    let copy_to = (!bench.copy_targets(folded).is_empty())
        .then(|| copy_to_menu(bench, folded, CopyRows::Verb, cx));
    move |popup, window, cx| {
        let popup = open_on(popup, window, cx);
        match &copy_to {
            Some(copy_to) => copy_to(popup.separator(), window, cx),
            None => popup,
        }
    }
}

/// Each copy of `folded`, by its host, the one in front ticked; choosing one brings it in front.
pub fn open_on_menu(bench: &Workbench, folded: &Folded, cx: &Context<Workbench>) -> MenuItems {
    let this = cx.weak_entity();
    let front = bench.front_copy(folded).cloned();
    let kinds: Vec<sikemux_view::device::HostKind> = folded
        .copies
        .iter()
        .map(|copy| bench.host_kind_at(&copy.place))
        .collect();
    let folded = folded.clone();
    let t = Tokens::get(cx).clone();
    Rc::new(move |mut popup, _, cx| {
        for (copy, &kind) in folded.copies.iter().zip(&kinds) {
            let (this, chosen, identity) = (this.clone(), copy.clone(), folded.identity.clone());
            let git = copy.git.as_ref();
            let hint = match (git, copy.away) {
                (_, true) => t!("out of reach").to_owned(),
                (Some(git), _) if git.ahead > 0 => format!("{} ↑{}", git.branch, git.ahead),
                (Some(git), _) => git.branch.clone(),
                (None, _) => String::new(),
            };
            let twins = (folded.copies.iter())
                .filter(|other| other.place == copy.place)
                .count();
            let hint = match (twins > 1, copy.path.file_name()) {
                (true, Some(folder)) => format!("{} · {hint}", folder.to_string_lossy()),
                _ => hint,
            };
            let ink = match copy.place {
                Place::This => t.text_primary,
                Place::Account(_) => t.host,
            };
            popup = popup.item(
                ui::MenuRow::new(copy.host.clone())
                    .mark(move || ui::icon(crate::hosts::host_icon(kind), 13.).text_color(ink))
                    .hint(hint)
                    .item(cx)
                    .checked(front.as_ref() == Some(copy))
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |bench, cx| {
                            bench.go_to_copy(&chosen, identity.as_deref(), cx)
                        });
                    }),
            );
        }
        popup
    })
}

/// How [`copy_to_menu`] names a host it offers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CopyRows {
    /// `Copy to <host>`, among other kinds of rows.
    Verb,
    /// The host's name and glyph alone, in a menu of only hosts to copy to.
    Host,
}

/// A copy of `folded` on each host without one, those in reach first, then whether the copy
/// brings the uncommitted changes.
pub fn copy_to_menu(
    bench: &Workbench,
    folded: &Folded,
    rows: CopyRows,
    cx: &Context<Workbench>,
) -> MenuItems {
    let this = cx.weak_entity();
    let front = bench.front_copy(folded).cloned();
    let mut targets: Vec<_> = (bench.copy_targets(folded).into_iter())
        .map(|(key, label, reached)| {
            let kind = bench.host_kind_at(&bench.place_of(&key));
            (key, label, reached, kind)
        })
        .collect();
    sikemux_base::sort::by_key(&mut targets, |(_, _, reached, _)| !reached);
    let leaves = bench.rails.copy_leaves_uncommitted;
    let identity = folded.identity.clone();
    let t = Tokens::get(cx).clone();
    Rc::new(move |mut popup, _, cx| {
        for (key, label, reached, kind) in &targets {
            let (this, from, identity) = (this.clone(), front.clone(), identity.clone());
            let (key, label, reached, kind) = (key.clone(), label.clone(), *reached, *kind);
            let row = match rows {
                CopyRows::Verb => {
                    ui::MenuRow::new(t!("Copy to {label}", label = label)).icon(Icon::Copy)
                }
                CopyRows::Host => {
                    let ink = if reached { t.host } else { t.text_tertiary };
                    ui::MenuRow::new(label.clone())
                        .mark(move || ui::icon(crate::hosts::host_icon(kind), 13.).text_color(ink))
                }
            };
            popup = popup.item(
                row.when(!reached, |row| row.hint(t!("out of reach")))
                    .item(cx)
                    .disabled(!reached)
                    .on_click(move |_, _, cx| {
                        let Some(from) = from.clone() else {
                            return;
                        };
                        let (key, label, identity) = (key.clone(), label.clone(), identity.clone());
                        let copying = crate::hosts::Copying {
                            from,
                            identity,
                            host: key,
                            label,
                            uncommitted: !leaves,
                            chat: None,
                        };
                        let _ = this.update(cx, |bench, cx| bench.copy_to(copying, cx));
                    }),
            );
        }
        let this = this.clone();
        popup.separator().item(
            ui::MenuRow::new(t!("Bring uncommitted changes"))
                .icon(Icon::Git)
                .item(cx)
                .checked(!leaves)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |bench, cx| {
                        bench.rails.copy_leaves_uncommitted = !leaves;
                        bench.parts.redraw_set(
                            crate::workbench::PartSet::SIDE | crate::workbench::PartSet::AGENTS,
                            cx,
                        );
                    });
                }),
        )
    })
}

/// `on <host> ▾`, which opens the copy switch of `folded`.
pub fn copy_chip(
    id: &'static str,
    bench: &Workbench,
    folded: &Folded,
    cx: &Context<Workbench>,
) -> Option<AnyElement> {
    let front = bench.front_copy(folded)?;
    let kind = bench.host_kind_at(&front.place);
    let t = Tokens::get(cx).clone();
    let chip = gpui_kit::base::Button::new(SharedString::from(format!("{id}-button")))
        .accessibility_label(t!("Copy in front"))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(18.))
        .px(SPACE_1H)
        .rounded(radius_1())
        .bg(t.surface_hover)
        .text_color(t.host)
        .hover(move |style| style.bg(t.surface_active))
        .child(ui::icon(crate::hosts::host_icon(kind), 11.).text_color(t.host))
        .child(ui::text(
            t!("on {host}", host = front.host),
            TEXT_2XS,
            gpui_kit::FontWeight::MEDIUM,
        ))
        .child(
            ui::icon(Icon::Chevron, 8.)
                .with_transformation(Transformation::rotate(radians(FRAC_PI_2)))
                .text_color(t.host),
        );
    Some(
        ui::menu_button(id, Anchor::TopRight, chip, copy_menu(bench, folded, cx))
            .into_any_element(),
    )
}

/// How a copy the person asked for goes, kept on its project's row until they dismiss it.
#[derive(Clone)]
pub struct CopyNote {
    pub host: SharedString,
    pub state: CopyState,
    /// What happened, in full, for the note's tooltip.
    pub said: SharedString,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CopyState {
    Going,
    Done,
    Failed,
}

/// A new chat's project on its way to another host, which the chat moves to once the copy is
/// there: what its host chip says meanwhile.
#[derive(Clone)]
pub struct ChatSync {
    /// The host it goes to, by its key, and its name.
    pub key: String,
    pub host: SharedString,
    /// The copy is there, and the chat is moving onto it.
    pub ready: bool,
}

impl Workbench {
    /// Whether the chat `agent` still waits on its copy to the host `key`, which the person
    /// may have called off since.
    pub(crate) fn chat_syncs_to(&self, agent: &str, key: &str) -> bool {
        (self.rails.chat_syncs.get(agent)).is_some_and(|sync| sync.key == key)
    }

    /// Leaves the chat `agent` where it is: the copy it waited on still lands on its host.
    pub fn end_chat_sync(&mut self, agent: &str, cx: &mut Context<Self>) {
        if self.rails.chat_syncs.remove(agent).is_some() {
            self.parts.redraw_stage(cx);
        }
    }

    /// Notes on `identity`'s row how its copy to `host` goes.
    pub fn note_copy(
        &mut self,
        identity: Option<&str>,
        host: SharedString,
        state: CopyState,
        said: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let Some(identity) = identity else {
            return;
        };
        let note = CopyNote {
            host,
            state,
            said: said.into(),
        };
        self.rails.copy_notes.insert(identity.to_owned(), note);
        self.parts.redraw_set(
            crate::workbench::PartSet::SIDE | crate::workbench::PartSet::AGENTS,
            cx,
        );
    }
}

/// How the copy of `folded` the person asked for goes: a spinner while it runs, then whether
/// it was made, which a click dismisses.
pub fn copy_note(
    bench: &Workbench,
    folded: &Folded,
    cx: &Context<Workbench>,
) -> Option<AnyElement> {
    let identity = folded.identity.clone()?;
    let note = bench.rails.copy_notes.get(&identity)?.clone();
    let word = match note.state {
        CopyState::Going => t!("to {host}", host = note.host),
        CopyState::Done => t!("on {host}", host = note.host),
        CopyState::Failed => t!("copy failed").to_owned(),
    };
    let said = match note.state {
        CopyState::Going => note.said.to_string(),
        _ => format!("{} {}", note.said, t!("Click to dismiss.")),
    };
    let dismiss = (note.state != CopyState::Going).then(|| {
        Box::new(move |bench: &mut Workbench, cx: &mut Context<Workbench>| {
            bench.rails.copy_notes.remove(&identity);
            bench.parts.redraw_set(
                crate::workbench::PartSet::SIDE | crate::workbench::PartSet::AGENTS,
                cx,
            );
        }) as Dismiss
    });
    let id = format!("copy-note-{}", folded.key());
    Some(row_note(id, note.state, word, said, dismiss, cx))
}

/// How the clone of the project in front of `folded` comes down: a spinner and how far while
/// git works, then why it failed, which a click closes the project over.
pub fn clone_note(
    bench: &Workbench,
    folded: &Folded,
    cx: &Context<Workbench>,
) -> Option<AnyElement> {
    let copy = bench.front_copy(folded)?;
    let project = bench.project_on(&copy.place, &copy.project)?.clone();
    let cloning = project.cloning.clone()?;
    let id = format!("clone-note-{}", folded.key());
    let Some(failed) = cloning.failed else {
        let said = t!(
            "Cloning {url}: {phase}",
            url = cloning.url,
            phase = cloning.phase
        );
        let word = format!("{}%", cloning.percent);
        return Some(row_note(id, CopyState::Going, word, said, None, cx));
    };
    let place = copy.place.clone();
    let dismiss = Box::new(move |bench: &mut Workbench, cx: &mut Context<Workbench>| {
        bench.close_project(place.clone(), project.clone(), cx)
    }) as Dismiss;
    let said = format!(
        "{failed}. {}",
        t!("Click to close the project and remove its folder.")
    );
    let word = t!("clone failed").to_owned();
    Some(row_note(
        id,
        CopyState::Failed,
        word,
        said,
        Some(dismiss),
        cx,
    ))
}

type Dismiss = Box<dyn Fn(&mut Workbench, &mut Context<Workbench>)>;

/// A note at the end of a project's row on something under way for it: a spinner while it
/// goes, then a tick or a warning, `said` on hover and `dismiss` on a click once settled.
fn row_note(
    id: String,
    state: CopyState,
    word: String,
    said: String,
    dismiss: Option<Dismiss>,
    cx: &Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (mark, tone) = match state {
        CopyState::Going => (
            crate::ui::sign_in::spinner("row-note-spinner", cx),
            t.text_secondary,
        ),
        CopyState::Done => (
            ui::icon(Icon::Check, 11.)
                .text_color(t.live)
                .into_any_element(),
            t.live,
        ),
        CopyState::Failed => (
            ui::icon(Icon::Warning, 11.)
                .text_color(t.danger)
                .into_any_element(),
            t.danger,
        ),
    };
    let this = cx.weak_entity();
    div()
        .id(SharedString::from(id))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(3.))
        .text_color(tone)
        .child(mark)
        .child(ui::text(word, TEXT_2XS, gpui_kit::FontWeight::MEDIUM))
        .tooltip(ui::tooltip(said))
        .when_some(dismiss, |chip, dismiss| {
            chip.clicks(move |_, _, cx| {
                cx.stop_propagation();
                let _ = this.update(cx, |bench, cx| dismiss(bench, cx));
            })
        })
        .into_any_element()
}

/// Where `folded` is held, for the row's tooltip, and the front copy's host in quiet text at
/// the end of its row while another row reads the same name. Nothing when only this host holds it.
pub fn where_held(
    bench: &Workbench,
    folded: &Folded,
    named_alike: bool,
    cx: &App,
) -> (Option<SharedString>, Option<(AnyElement, f32)>) {
    let mut hosts: Vec<&HostCopy> = Vec::new();
    for copy in &folded.copies {
        if !hosts.iter().any(|held| held.place == copy.place) {
            hosts.push(copy);
        }
    }
    if hosts.iter().all(|copy| copy.place == Place::This) {
        return (None, None);
    }
    let names: Vec<&str> = hosts.iter().map(|copy| copy.host.as_ref()).collect();
    let tip = SharedString::from(t!("On {host}", host = names.join(", ")));
    let front = bench.front_copy(folded).or(hosts.first().copied());
    let label = front
        .filter(|copy| named_alike && copy.place != Place::This)
        .map(|copy| {
            let width = (copy.host.chars().count() as f32 * 6.5).min(56.);
            let text = ui::text(copy.host.clone(), TEXT_2XS, gpui_kit::FontWeight::NORMAL)
                .flex_none()
                .max_w(px(56.))
                .overflow_hidden()
                .text_ellipsis()
                .text_color(Tokens::get(cx).text_tertiary);
            (text.into_any_element(), width)
        });
    (Some(tip), label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(place: Place, host: &str) -> HostCopy {
        HostCopy {
            place,
            project: "sikemux".into(),
            host: host.to_owned().into(),
            path: "/code/sikemux".into(),
            git: None,
            away: false,
        }
    }

    #[test]
    fn coming_back_to_a_project_goes_to_the_copy_last_in_front_not_the_last_clicked() {
        let here = copy(Place::This, "This host");
        let nexus = copy(Place::Account("nexus".into()), "nexus");
        let sikemux = Folded {
            name: "sikemux".into(),
            identity: Some("github.com/nodelike/sikemux".into()),
            own: None,
            clones: Vec::new(),
            copies: vec![here.clone(), nexus.clone()],
        };
        let identity = sikemux.identity.as_deref().unwrap();
        let clicked_nexus = noted(&BTreeMap::new(), identity, &nexus).unwrap();
        let chat_here_in_front = noted(&clicked_nexus, identity, &here).unwrap();
        let back = pick_copy(&sikemux, None, chat_here_in_front.get(identity));
        assert!(back == Some(&here));
        assert!(noted(&chat_here_in_front, identity, &here).is_none());
    }

    fn project_info(id: &str, name: &str, path: &str, identity: &str) -> ProjectInfo {
        ProjectInfo {
            id: id.into(),
            name: name.into(),
            path: PathBuf::from(path),
            pinned: false,
            added_at: 0,
            space: None,
            space_parent: None,
            space_followed: false,
            space_unassigned: false,
            code_hosts: BTreeMap::new(),
            identity: Some(identity.into()),
            repos: Vec::new(),
            attached_folders: Vec::new(),
            copies: Vec::new(),
            git: None,
            launcher: None,
            worktree_default: false,
            code_host: None,
            saved_chats: BTreeMap::new(),
            chief: None,
            chief_count: 0,
            chief_home: None,
            agents: 0,
            standing: Default::default(),
            calls: 0,
            cloning: None,
            shared: None,
            browser_profile: None,
            space_home: false,
            execution_lease: None,
            work_badge: None,
            org_project: None,
            org_match_hint: None,
            org_affinity: None,
            permission_policy: None,
            kept_separate: Vec::new(),
        }
    }

    #[test]
    fn worktree_sorted_ahead_of_main_checkout_never_renames_folded_project() {
        let mut worktree = project_info(
            "wt-id",
            "feat-2-pm-executive-workflow-pptx",
            "/home/nodelike/proj/pers/sikemux.worktrees/feat-2-pm-executive-workflow-pptx",
            "github.com/nodelike/sikemux",
        );
        worktree.copies.push(sikemux_view::workspace::ProjectCopy {
            host: "throne".into(),
            host_name: "throne".into(),
            project: "throne-sikemux".into(),
            name: "sikemux".into(),
            path: PathBuf::from("/Users/nodelike/proj/pers/sikemux"),
            git: None,
            away: false,
        });
        let main = project_info(
            "main-id",
            "sikemux",
            "/home/nodelike/proj/pers/sikemux",
            "github.com/nodelike/sikemux",
        );

        let rows = fold_workspace(
            &[worktree, main],
            &[],
            "This host",
            ProjectSort::Recent,
            &[],
            false,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "sikemux");
        assert_eq!(rows[0].own.as_ref().map(|p| p.id.as_str()), Some("main-id"));
        assert_eq!(rows[0].copies[0].project, "main-id");
        assert!(rows[0].copies.iter().any(|c| c.project == "wt-id"));
        assert!(rows[0].copies.iter().any(|c| c.project == "throne-sikemux"));
    }

    #[test]
    fn elsewhere_worktree_entry_resolves_to_canonical_repo_name() {
        let elsewhere = vec![sikemux_view::workspace::ProjectElsewhere {
            name: "feat-2-pm-executive-workflow-pptx".into(),
            identity: Some("github.com/nodelike/sikemux".into()),
            copies: vec![
                sikemux_view::workspace::ProjectCopy {
                    host: "temple".into(),
                    host_name: "temple".into(),
                    project: "wt-id".into(),
                    name: "feat-2-pm-executive-workflow-pptx".into(),
                    path: PathBuf::from(
                        "/home/nodelike/proj/pers/sikemux.worktrees/feat-2-pm-executive-workflow-pptx",
                    ),
                    git: None,
                    away: false,
                },
                sikemux_view::workspace::ProjectCopy {
                    host: "throne".into(),
                    host_name: "throne".into(),
                    project: "main-id".into(),
                    name: "sikemux".into(),
                    path: PathBuf::from("/Users/nodelike/proj/pers/sikemux"),
                    git: None,
                    away: false,
                },
            ],
        }];

        let rows = fold_workspace(
            &[],
            &elsewhere,
            "This host",
            ProjectSort::Recent,
            &[],
            false,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "sikemux");
        assert_eq!(rows[0].copies[0].project, "main-id");
    }

    #[test]
    fn space_homes_excluded_from_projects_rail_but_folded_for_agents() {
        let mut space_home = project_info(
            "space-home:nodelike",
            "NODELIKE",
            "/Users/me/.sikemux/spaces/nodelike",
            "ws:space:nodelike",
        );
        space_home.space_home = true;
        space_home
            .copies
            .push(sikemux_view::workspace::ProjectCopy {
                host: "temple".into(),
                host_name: "temple".into(),
                project: "space-home:nodelike".into(),
                name: "NODELIKE".into(),
                path: PathBuf::from("/home/me/.sikemux/spaces/nodelike"),
                git: None,
                away: false,
            });
        let real = project_info(
            "proj-sikemux",
            "sikemux",
            "/Users/me/proj/sikemux",
            "github.com/nodelike/sikemux",
        );
        let elsewhere = vec![sikemux_view::workspace::ProjectElsewhere {
            name: "Personal".into(),
            identity: Some("ws:space:personal".into()),
            copies: vec![sikemux_view::workspace::ProjectCopy {
                host: "temple".into(),
                host_name: "temple".into(),
                project: "space-home:personal".into(),
                name: "Personal".into(),
                path: PathBuf::from("/home/me/.sikemux/spaces/personal"),
                git: None,
                away: false,
            }],
        }];

        let rail_rows = fold_workspace(
            &[space_home.clone(), real.clone()],
            &elsewhere,
            "This host",
            ProjectSort::Recent,
            &[],
            false,
        );
        assert_eq!(rail_rows.len(), 1);
        assert_eq!(rail_rows[0].key(), "proj-sikemux");

        let all_rows = fold_workspace(
            &[space_home, real],
            &elsewhere,
            "This host",
            ProjectSort::Recent,
            &[],
            true,
        );
        assert_eq!(all_rows.len(), 3);
        let home_row = all_rows
            .iter()
            .find(|row| row.key() == "space-home:nodelike")
            .expect("local space_home included");
        assert_eq!(home_row.name, "NODELIKE");
        assert_eq!(home_row.copies.len(), 2);
        assert!(home_row
            .copies
            .iter()
            .any(|copy| copy.place == Place::Account("temple".into())));
        assert!(all_rows
            .iter()
            .any(|row| row.identity.as_deref() == Some("ws:space:personal")));
    }
}
