//! Option B · Stream: a lean read-only Changes review view with one borderless top bar
//! (checkout switcher, Changes N ⌄ file-jump popover, ↑M to-push scope, Unified/Split icon
//! toggles, fold all, Fetch, Pull, Push, PR) and a PR-style stacked diffs stream underneath.

use std::collections::{HashMap, HashSet, VecDeque};
use std::f32::consts::FRAC_PI_2;
use std::path::Path;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::{
    div, AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString, Styled, Subscription,
    WeakEntity, Window,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
#[cfg(feature = "drive")]
use serde_json::{json, Value};
use sikemux_agents::git::revisions::GitCompare;
use sikemux_agents::git::status::{GitChange, GitFile, GitStatus};
use sikemux_agents::git::worktree::GitWorktree;
use sikemux_calls::git::{call as git_call, PullRequestUrlParams};
use sikemux_calls::{call, Call};
use sikemux_view::owners::{CommitLines, Owners};
use sikemux_view::workspace::{ProjectCodeHost, ProjectPull};

mod bar;
mod owners;
mod pulls;
mod view;

use super::first_line;
use super::review::{review, AskAnchor, Review};
use crate::core::Target;
use crate::editor::OpenAt;
use crate::files::Mark;
use crate::send_to::{self, Recipient};
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2H, TEXT_2XS};
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;
use actions::*;
use keys::*;
use serde::Serialize;
use sikemux_calls::git::call as git_call;
use sikemux_calls::Call;
use sikemux_view::owners::{
    AgentOwner, CheckoutParams, CommitLines, CommitParams, CommitsParams, Owners,
};
use view::*;
pub(super) use view::{file_actions, hover};

const NARROW_900: f32 = 900.;
const NARROW_760: f32 = 760.;
const NARROW_660: f32 = 660.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffMode {
    #[default]
    Unified,
    Split,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    Changes,
    ToPush,
    Commit(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BusyOp {
    Fetch,
    Pull,
    Push,
    Pr,
    Sync,
}

pub(super) struct AskDraft {
    pub path: String,
    pub line: Option<u32>,
    pub input: Entity<InputState>,
    pub agent_label: SharedString,
    pub recipient: Option<Recipient>,
    _sub: Subscription,
}

pub(super) struct AskedNote {
    pub path: String,
    pub line: Option<u32>,
    pub agent: SharedString,
    pub text: SharedString,
}

/// What git's status letter for one file means: the letter shown, its colour, and tooltip word.
pub(super) fn decoration(
    change: GitChange,
    t: &Tokens,
) -> Option<(&'static str, Hsla, &'static str)> {
    Some(match change {
        GitChange::Unchanged => return None,
        GitChange::Untracked => ("U", Mark::Untracked.colour(t), t!("New file")),
        GitChange::Unmerged => ("U", Mark::Conflicted.colour(t), t!("Conflicted")),
        GitChange::Added => ("A", Mark::Added.colour(t), t!("Added")),
        GitChange::Deleted => ("D", Mark::Deleted.colour(t), t!("Deleted")),
        GitChange::Renamed => ("R", Mark::Renamed.colour(t), t!("Renamed")),
        GitChange::Copied => ("C", Mark::Renamed.colour(t), t!("Copied")),
        GitChange::TypeChanged => ("T", Mark::Modified.colour(t), t!("Type changed")),
        GitChange::Modified => ("M", Mark::Modified.colour(t), t!("Modified")),
    })
}

pub struct GitPane {
    pub(super) core: Target,
    /// The host the pane asks, while it is out of reach: the pane shows what it last said
    /// and takes no changes.
    out_of_reach: Option<SharedString>,
    pub(super) project_repo: String,
    pub repo: String,
    /// The repository's code host and the account chosen for it, as the workbench last said.
    code_host: Option<(ProjectCodeHost, Option<String>)>,
    status: Option<Result<GitStatus, String>>,
    pub(super) worktrees: Vec<GitWorktree>,
    pub(super) scope: Scope,
    to_push: Option<GitCompare>,
    to_push_loading: bool,
    pub(super) busy: Option<BusyOp>,
    fetched_at: Option<Instant>,
    pub(super) review: Review,
    pub(super) bench: WeakEntity<Workbench>,
    owners: Owners,
    /// Who wrote the staged lines, read while a file has both staged and unstaged changes.
    staged_owners: Owners,
    /// Who wrote the lines of the commit shown, as its note says.
    commit_lines: CommitLines,
    asked_commit: Option<String>,
    pane_width: f32,
    pub(super) ask: Option<AskDraft>,
    pub(super) asked: Vec<AskedNote>,
    pub(super) flash_card: Option<(String, Instant)>,
    focus: FocusHandle,
    _drafting: Subscription,
}

impl GitPane {
    /// The host whose core the pane asks.
    pub fn place(&self) -> &crate::hosts::Place {
        self.core.place()
    }

    pub fn project_repo(&self) -> &str {
        &self.project_repo
    }

    pub fn set_out_of_reach(&mut self, host: Option<SharedString>, cx: &mut Context<Self>) {
        if self.out_of_reach != host {
            self.out_of_reach = host;
            cx.notify();
        }
    }

    pub fn set_code_host(
        &mut self,
        host: Option<(ProjectCodeHost, Option<String>)>,
        cx: &mut Context<Self>,
    ) {
        if self.code_host != host {
            self.code_host = host;
            cx.notify();
        }
        cx.notify();
    }

    pub fn new(
        core: Target,
        repo: String,
        bench: WeakEntity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut pane = Self {
            core,
            out_of_reach: None,
            project_repo: repo.clone(),
            repo,
            code_host: None,
            status: None,
            worktrees: Vec::new(),
            scope: Scope::Changes,
            to_push: None,
            to_push_loading: false,
            busy: None,
            fetched_at: None,
            review: Review::default(),
            review_folded: false,
            page: Page::Changes,
            slide: Slide::default(),
            range: None,
            commit: 0,
            graph: Rc::new(graph(&[])),
            hashes: Vec::new(),
            commit_rows: ListState::new(0, ListAlignment::Top, px(400.)),
            asked_commit: None,
            reviewing_list: false,
            branches: Branches::default(),
            pulls: Pulls::default(),
            stashes: Vec::new(),
            writers: Vec::new(),
            writer: None,
            commits: Vec::new(),
            filters: Default::default(),
            branch_rows: ListState::new(0, ListAlignment::Top, px(400.)),
            draft,
            written: None,
            bench,
            owners: Owners::default(),
            staged_owners: Owners::default(),
            commit_lines: CommitLines::default(),
            asked_commit: None,
            pane_width: 0.,
            ask: None,
            asked: Vec::new(),
            flash_card: None,
            focus: cx.focus_handle(),
        };
        pane.read_worktrees(cx);
        pane
    }

    pub fn take_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    /// Takes what `git.status` last answered for the project repository.
    pub fn status(&mut self, status: &Result<GitStatus, String>, cx: &mut Context<Self>) {
        if self.repo != self.project_repo {
            return;
        }
        self.apply_status(status.clone(), cx);
    }

    fn apply_status(&mut self, status: Result<GitStatus, String>, cx: &mut Context<Self>) {
        let ahead = status.as_ref().map_or(0, |s| s.ahead);
        self.status = Some(status);
        if self.scope == Scope::ToPush && ahead <= 0 {
            self.scope = Scope::Changes;
            self.to_push = None;
        }
        self.read_stashes(cx);
        self.read_owners(cx);
        self.sync_review(cx);
        cx.notify();
    }

    /// Reads again the diffs a git change moved: those of `paths`, or every one when `.git` moved.
    pub fn git_moved(
        &mut self,
        project: Option<&str>,
        paths: Option<&[String]>,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.scope, Scope::Commit(_)) {
            return;
        }
        let repo = Path::new(&self.repo);
        let project = project.map(Path::new);
        if project.is_some_and(|project| !repo.starts_with(project) && !project.starts_with(repo)) {
            return;
        }
        let in_git = |path: &String| {
            Path::new(path)
                .components()
                .any(|part| part.as_os_str() == ".git")
        };
        match (project, paths.filter(|paths| !paths.iter().any(in_git))) {
            (Some(project), Some(paths)) => {
                let moved: Vec<_> = paths.iter().map(|path| project.join(path)).collect();
                self.review.reread_files(&moved);
            }
            _ => {
                self.review.reread();
                if self.scope == Scope::ToPush {
                    self.read_to_push(cx);
                }
                if self.repo != self.project_repo {
                    self.refresh_status(cx);
                }
            }
        }
        cx.notify();
    }

    /// Shows the commit `hash` in the stream, as a chat commit chip opens it.
    pub(crate) fn show_named_commit(&mut self, hash: String, cx: &mut Context<Self>) {
        self.scope = Scope::Commit(hash.clone());
        self.ask_commit(hash, cx);
        cx.notify();
    }

    fn ask_commit(&mut self, hash: String, cx: &mut Context<Self>) {
        self.asked_commit = Some(hash.clone());
        self.read_commit_lines(&hash, cx);
        let answer = self
            .core
            .request_typed::<git_call::CommitFiles>(git_call::CommitFiles {
                repo: self.repo.clone(),
                rev: hash.clone(),
            });
        cx.spawn(async move |pane, cx| {
            let paths = answer.await.unwrap_or_default();
            pane.update(cx, |pane, cx| {
                if pane.asked_commit.as_deref() == Some(hash.as_str()) {
                    let repo = pane.repo.clone();
                    pane.review.show_commit(&repo, &hash, &paths);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn sync_review(&mut self, cx: &mut Context<Self>) {
        match &self.scope {
            Scope::Changes => {
                let files = match &self.status {
                    Some(Ok(status)) => status.files.as_slice(),
                    _ => &[],
                };
                self.review.show_changes(&self.repo, files);
            }
            Scope::ToPush => {
                if let Some(compare) = &self.to_push {
                    let commits = compare
                        .commits
                        .iter()
                        .map(|c| SharedString::from(c.subject.clone()))
                        .collect();
                    let repo = self.repo.clone();
                    self.review
                        .show_to_push(&repo, &compare.merge_base, &compare.files, commits);
                } else {
                    self.read_to_push(cx);
                }
            }
            Scope::Commit(hash) => {
                if self.review.commit() != Some(hash.as_str())
                    && self.asked_commit.as_deref() != Some(hash.as_str())
                {
                    let hash = hash.clone();
                    self.ask_commit(hash, cx);
                }
            }
            Page::Pulls => self.pulls.chosen = 0,
        }
        cx.notify();
    }

    pub(super) fn changed_files(&self) -> &[GitFile] {
        match &self.status {
            Some(Ok(status)) => &status.files,
            _ => &[],
        }
        cx.notify();
    }

    pub(super) fn status_ok(&self) -> Option<&GitStatus> {
        self.status.as_ref().and_then(|s| s.as_ref().ok())
    }

    fn read_worktrees(&mut self, cx: &mut Context<Self>) {
        let answer = self
            .core
            .request_typed::<git_call::Worktrees>(git_call::Worktrees {
                repo: self.project_repo.clone(),
            });
        cx.spawn(async move |pane, cx| {
            let worktrees = answer.await.unwrap_or_default();
            pane.update(cx, |pane, cx| {
                pane.worktrees = worktrees;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn switch_checkout(&mut self, path: String, cx: &mut Context<Self>) {
        if self.repo == path {
            return;
        }
        self.repo = path;
        self.scope = Scope::Changes;
        self.to_push = None;
        self.to_push_loading = false;
        self.ask = None;
        self.asked.clear();
        self.review.sync_ask(None, Vec::new());
        self.owners = Owners::default();
        self.refresh_status(cx);
        self.read_worktrees(cx);
        cx.notify();
    }

    fn refresh_status(&mut self, cx: &mut Context<Self>) {
        let repo = self.repo.clone();
        let answer = self
            .core
            .request_typed::<git_call::Status>(git_call::Status { repo: repo.clone() });
        cx.spawn(async move |pane, cx| {
            let status = answer.await;
            pane.update(cx, |pane, cx| {
                if pane.repo == repo {
                    pane.apply_status(status, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn read_to_push(&mut self, cx: &mut Context<Self>) {
        let Some(upstream) = self.status_ok().and_then(|s| s.upstream.clone()) else {
            return;
        };
        if self.to_push_loading {
            return;
        }
        self.to_push_loading = true;
        let repo = self.repo.clone();
        let answer = self
            .core
            .request_typed::<git_call::Compare>(git_call::Compare {
                repo: repo.clone(),
                base: upstream,
                head: "HEAD".to_owned(),
            });
        cx.spawn(async move |pane, cx| {
            let compared = answer.await;
            pane.update(cx, |pane, cx| {
                pane.to_push_loading = false;
                if pane.repo != repo {
                    return;
                }
                match compared {
                    Ok(compare) => {
                        pane.to_push = Some(compare);
                        if pane.scope == Scope::ToPush {
                            pane.sync_review(cx);
                        }
                    }
                    Err(error) => pane.fail(&error, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.scope == scope {
            return;
        }
        self.scope = scope;
        self.ask = None;
        self.review.sync_ask(None, self.asked_anchors());
        self.sync_review(cx);
        cx.notify();
    }

    pub(super) fn jump_to(&mut self, card: usize, cx: &mut Context<Self>) {
        if let Some(path) = self.review.jump_to(card) {
            let at = Instant::now();
            self.flash_card = Some((path.clone(), at));
            cx.spawn(async move |pane, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(1150))
                    .await;
                let _ = pane.update(cx, |pane, cx| {
                    if pane.flash_card.as_ref().is_some_and(|(_, t)| *t == at) {
                        pane.flash_card = None;
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
        }
    }

    pub(super) fn narrow_900(&self) -> bool {
        self.pane_width > 0. && self.pane_width <= NARROW_900
    }

    pub(super) fn narrow_760(&self) -> bool {
        self.pane_width > 0. && self.pane_width <= NARROW_760
    }

    pub(super) fn narrow_660(&self) -> bool {
        self.pane_width > 0. && self.pane_width <= NARROW_660
    }

    pub(super) fn set_width(&mut self, width: f32) -> bool {
        let bucket = |w: f32| {
            if w <= 0. {
                0
            } else if w <= NARROW_660 {
                1
            } else if w <= NARROW_760 {
                2
            } else if w <= NARROW_900 {
                3
            } else {
                4
            }
        };
        let changed = bucket(self.pane_width) != bucket(width);
        self.pane_width = width;
        changed
    }

    /// Which agent the inline Ask composer targets by default: the worktree's agent when viewing
    /// an agent's copy, else the project's front agent.
    fn default_recipient(&self, cx: &App) -> (SharedString, Option<Recipient>) {
        let Some(bench) = self.bench.upgrade() else {
            return (t!("Agent").into(), None);
        };
        let bench = bench.read(cx);
        if self.repo != self.project_repo {
            if let Some(shown) = bench.shown() {
                if let Some(agent) = shown.workspace.agents.iter().find(|agent| {
                    agent
                        .worktree
                        .as_ref()
                        .is_some_and(|wt| wt.path == Path::new(&self.repo))
                }) {
                    let name = format!("@{}", agent.title);
                    return (name.into(), Some(Recipient::Agent(agent.id.clone())));
                }
            }
        }
        let choices = send_to::choices(bench);
        if let Some(first) = choices.into_iter().next() {
            let label = match &first.to {
                Recipient::Agent(_) => format!("@{}", first.label).into(),
                Recipient::NewChat { .. } => first.label,
            };
            return (label, Some(first.to));
        }
        (t!("Agent").into(), None)
    }

    pub(super) fn ask_agent_label(&self, cx: &App) -> SharedString {
        self.default_recipient(cx).0
    }

    pub(super) fn start_ask(
        &mut self,
        path: String,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.review.unfold_path(&path);
        let placeholder = match line {
            Some(ln) => t!("Ask about line {ln}, or say what to fix", ln = ln),
            None => t!("Ask about {path}, or say what to fix", path = path),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        input.update(cx, |state, cx| state.focus(window, cx));
        let sub =
            cx.subscribe_in(
                &input,
                window,
                |pane, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => pane.send_ask(window, cx),
                    InputEvent::Blur => {}
                    _ => {}
                },
            );
        let (agent_label, recipient) = self.default_recipient(cx);
        self.ask = Some(AskDraft {
            path: path.clone(),
            line,
            input,
            agent_label,
            recipient,
            _sub: sub,
        });
        self.review
            .sync_ask(Some(AskAnchor { path, line }), self.asked_anchors());
        cx.notify();
    }

    pub(super) fn cancel_ask(&mut self, cx: &mut Context<Self>) {
        if self.ask.take().is_some() {
            self.review.sync_ask(None, self.asked_anchors());
            cx.notify();
        }
    }

    pub(super) fn send_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = self.ask.take() else {
            return;
        };
        let typed = ask.input.read(cx).value().trim().to_owned();
        let text = if typed.is_empty() {
            t!("Why this change?").to_owned()
        } else {
            typed
        };
        let reference = match ask.line {
            Some(ln) => format!("{}:{ln}", ask.path),
            None => ask.path.clone(),
        };
        let message = format!("In `{reference}`: {text}");
        if let Some(recipient) = ask.recipient {
            let _ = self.bench.update(cx, |bench, cx| {
                send_to::send(
                    bench,
                    recipient,
                    std::future::ready(Some(message)),
                    window,
                    cx,
                );
            });
            self.say(
                toast::success(t!(
                    "Sent to {agent} with {reference}",
                    agent = ask.agent_label,
                    reference = reference
                )),
                cx,
            );
        } else {
            self.fail(
                t!("Open an agent chat in this project to ask about changes."),
                cx,
            );
        }
        self.asked.push(AskedNote {
            path: ask.path,
            line: ask.line,
            agent: ask.agent_label,
            text: text.into(),
        });
        self.review.sync_ask(None, self.asked_anchors());
        cx.notify();
    }

    fn asked_anchors(&self) -> Vec<AskAnchor> {
        self.asked
            .iter()
            .map(|note| AskAnchor {
                path: note.path.clone(),
                line: note.line,
            })
            .collect()
    }

    /// Copy shown in the clean-tree empty state.
    pub(super) fn empty_copy(&self) -> (SharedString, SharedString) {
        if let Some(Err(error)) = &self.status {
            return (
                t!("Could not read repository").into(),
                first_line(error).into(),
            );
        }
        let fetched = self.fetched_label();
        let Some(status) = self.status_ok() else {
            return (t!("Loading changes…").into(), String::new().into());
        };
        let remote = status
            .upstream
            .clone()
            .unwrap_or_else(|| format!("origin/{}", status.branch));
        let subtitle = match (status.ahead, status.behind, status.upstream.is_some()) {
            (0, 0, true) => t!(
                "up to date with {remote} · fetched {fetched}",
                remote = remote,
                fetched = fetched
            ),
            (a, 0, true) if a > 0 => t!(
                "{a} to push to {remote} · fetched {fetched}",
                a = plural(a as usize, "commit"),
                remote = remote,
                fetched = fetched
            ),
            (0, b, true) if b > 0 => t!(
                "{b} to pull from {remote} · fetched {fetched}",
                b = plural(b as usize, "commit"),
                remote = remote,
                fetched = fetched
            ),
            (a, b, true) => t!(
                "{a} ahead, {b} behind {remote} · fetched {fetched}",
                a = a,
                b = b,
                remote = remote,
                fetched = fetched
            ),
            (_, _, false) => t!("local branch {branch}", branch = status.branch),
        };
        let title = match self.scope {
            Scope::ToPush => t!("Nothing to push").into(),
            Scope::Commit(_) => t!("No file changes in this commit").into(),
            Scope::Changes => t!("Working tree clean").into(),
        };
        (title, subtitle.into())
    }

    pub(super) fn fetched_label(&self) -> String {
        let Some(at) = self.fetched_at else {
            return t!("recently").to_owned();
        };
        let secs = at.elapsed().as_secs();
        if secs < 45 {
            t!("just now").to_owned()
        } else if secs < 3600 {
            format!("{}m ago", secs / 60)
        } else {
            format!("{}h ago", secs / 3600)
        }
    }

    pub(super) fn open_pull(&self, cx: &App) -> Option<ProjectPull> {
        let bench = self.bench.upgrade()?;
        let bench = bench.read(cx);
        let branch = self
            .status_ok()
            .map(|s| s.branch.as_str())
            .unwrap_or_default();
        if self.repo == self.project_repo {
            let project_git = bench.project()?.git.as_ref()?;
            if project_git.branch == branch {
                return project_git.pull.clone();
            }
        }
        None
    }

    pub(super) fn worktree_label(&self, wt: &GitWorktree, cx: &App) -> SharedString {
        if wt.is_main || Path::new(&wt.path) == Path::new(&self.project_repo) {
            return t!("project folder").into();
        }
        if let Some(bench) = self.bench.upgrade() {
            let bench = bench.read(cx);
            if let Some(shown) = bench.shown() {
                if let Some(agent) = shown.workspace.agents.iter().find(|agent| {
                    agent
                        .worktree
                        .as_ref()
                        .is_some_and(|w| w.path == Path::new(&wt.path))
                }) {
                    return t!("@{name}'s copy", name = agent.title).into();
                }
            }
        }
        Path::new(&wt.path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned().into())
            .unwrap_or_else(|| t!("worktree").into())
    }

    pub(super) fn is_worktree(&self) -> bool {
        self.repo != self.project_repo
    }

    pub(super) fn current_worktree_where(&self, cx: &App) -> Option<SharedString> {
        if !self.is_worktree() {
            return None;
        }
        let wt = self
            .worktrees
            .iter()
            .find(|wt| Path::new(&wt.path) == Path::new(&self.repo))?;
        Some(self.worktree_label(wt, cx))
    }

    fn say(&self, note: Notification, cx: &mut Context<Self>) {
        toast::show(&self.bench, note, cx);
    }

    fn fail(&self, error: &str, cx: &mut Context<Self>) {
        let line = first_line(error);
        if looks_like_auth_error(error) {
            let msg = format!(
                "{line} · {}",
                t!("Check Git/GitHub sign-in in Settings → Connectors")
            );
            self.say(toast::error(msg).autohide(false), cx);
        } else {
            self.say(toast::error(line).autohide(false), cx);
        }
    }

    fn run_op<C>(
        &mut self,
        op: BusyOp,
        params: C::Params,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<C::Answer, String>, &mut Context<Self>) + 'static,
    ) where
        C: Call + 'static,
        C::Params: Serialize,
        C::Answer: DeserializeOwned + 'static,
    {
        if self.busy.is_some() {
            return;
        }
        if let Some(host) = &self.out_of_reach {
            let said = t!(
                "{host} is out of reach, so this waits until it is back.",
                host = host
            );
            self.fail(&said, cx);
            return;
        }
        self.busy = Some(op);
        let answer = self.core.request_typed::<C>(params);
        cx.spawn(async move |pane, cx| {
            let answer = answer.await;
            pane.update(cx, |pane, cx| {
                pane.busy = None;
                if let Err(error) = &answer {
                    pane.fail(error, cx);
                }
                then(pane, answer, cx);
                pane.refresh_status(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn fetch(&mut self, cx: &mut Context<Self>) {
        let remote = self
            .status_ok()
            .and_then(|s| s.upstream.clone())
            .unwrap_or_else(|| "origin".to_owned());
        self.run_op::<git_call::Fetch>(
            BusyOp::Fetch,
            git_call::Fetch {
                repo: self.repo.clone(),
                remote: None,
            },
            cx,
            move |pane, answer, cx| {
                if answer.is_ok() {
                    pane.fetched_at = Some(Instant::now());
                    pane.say(toast::info(t!("Fetched {remote}", remote = remote)), cx);
                }
            },
        );
    }

    pub(crate) fn pull(&mut self, cx: &mut Context<Self>) {
        let (behind, remote) = match self.status_ok() {
            Some(s) => (
                s.behind.max(0) as usize,
                s.upstream
                    .clone()
                    .unwrap_or_else(|| format!("origin/{}", s.branch)),
            ),
            None => (0, "origin".to_owned()),
        };
        self.run_op::<git_call::Pull>(
            BusyOp::Pull,
            git_call::Pull {
                repo: self.repo.clone(),
            },
            cx,
            move |pane, answer, cx| {
                if answer.is_ok() {
                    pane.fetched_at = Some(Instant::now());
                    let msg = if behind > 0 {
                        t!(
                            "Pulled {n} from {remote}",
                            n = plural(behind, "commit"),
                            remote = remote
                        )
                    } else {
                        t!("Pulled from {remote}", remote = remote)
                    };
                    pane.say(toast::success(msg), cx);
                }
            },
        );
    }

    pub(crate) fn push(&mut self, cx: &mut Context<Self>) {
        let (ahead, behind, remote) = match self.status_ok() {
            Some(s) => (
                s.ahead.max(0) as usize,
                s.behind.max(0) as usize,
                s.upstream
                    .clone()
                    .unwrap_or_else(|| format!("origin/{}", s.branch)),
            ),
            None => (0, 0, "origin".to_owned()),
        };
        if behind > 0 {
            self.say(
                toast::error(t!(
                    "{remote} has {n} you don't have. Pull first.",
                    remote = remote,
                    n = plural(behind, "commit")
                ))
                .autohide(true),
                cx,
            );
            return;
        }
        self.run_op::<git_call::Push>(
            BusyOp::Push,
            git_call::Push {
                repo: self.repo.clone(),
            },
            cx,
            move |pane, answer, cx| {
                if answer.is_ok() {
                    pane.to_push = None;
                    if pane.scope == Scope::ToPush {
                        pane.scope = Scope::Changes;
                    }
                    let msg = if ahead > 0 {
                        t!(
                            "Pushed {n} to {remote}",
                            n = plural(ahead, "commit"),
                            remote = remote
                        )
                    } else {
                        t!("Pushed to {remote}", remote = remote)
                    };
                    pane.say(toast::success(msg), cx);
                }
            },
        );
    }

    pub(crate) fn sync_now(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let (ahead, behind) = match self.status_ok() {
            Some(s) => (s.ahead.max(0) as usize, s.behind.max(0) as usize),
            None => return,
        };
        if ahead == 0 && behind == 0 {
            return;
        }
        self.busy = Some(BusyOp::Sync);
        let core = self.core.clone();
        let repo = self.repo.clone();
        cx.spawn(async move |pane, cx| {
            if behind > 0 {
                if let Err(error) = core
                    .request_typed::<git_call::Pull>(git_call::Pull { repo: repo.clone() })
                    .await
                {
                    let _ = pane.update(cx, |pane, cx| {
                        pane.busy = None;
                        pane.fail(&error, cx);
                        pane.refresh_status(cx);
                        cx.notify();
                    });
                    return;
                }
            }
            if ahead > 0 {
                if let Err(error) = core
                    .request_typed::<git_call::Push>(git_call::Push { repo: repo.clone() })
                    .await
                {
                    let _ = pane.update(cx, |pane, cx| {
                        pane.busy = None;
                        pane.fail(&error, cx);
                        pane.refresh_status(cx);
                        cx.notify();
                    });
                    return;
                }
            }
            let _ = pane.update(cx, |pane, cx| {
                pane.busy = None;
                pane.fetched_at = Some(Instant::now());
                pane.to_push = None;
                if pane.scope == Scope::ToPush {
                    pane.scope = Scope::Changes;
                }
                let mut parts = Vec::new();
                if behind > 0 {
                    parts.push(format!("pulled {behind}"));
                }
                if ahead > 0 {
                    parts.push(format!("pushed {ahead}"));
                }
                pane.say(
                    toast::success(t!("Synced · {what}", what = parts.join(", "))),
                    cx,
                );
                pane.refresh_status(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn pull_request(&mut self, cx: &mut Context<Self>) {
        if let Some(pull) = self.open_pull(cx) {
            self.open_url_in_desk_or_browser(&pull.url, pull.number, cx);
            return;
        }
        let (ahead, behind, branch, remote) = match self.status_ok() {
            Some(s) => (
                s.ahead.max(0) as usize,
                s.behind.max(0) as usize,
                s.branch.clone(),
                s.upstream
                    .clone()
                    .unwrap_or_else(|| format!("origin/{}", s.branch)),
            ),
            None => return,
        };
        if is_default_branch(&branch) {
            self.say(
                toast::info(t!(
                    "{branch} is the default branch · nothing to open a PR from",
                    branch = branch
                )),
                cx,
            );
            return;
        }
        if behind > 0 {
            self.say(
                toast::error(t!(
                    "{remote} has {n} you don't have. Pull first.",
                    remote = remote,
                    n = plural(behind, "commit")
                ))
                .autohide(true),
                cx,
            );
            return;
        }
        let open_compare = |pane: &mut Self, cx: &mut Context<Self>| {
            let params = PullRequestUrlParams {
                repo: pane.repo.clone(),
            };
            pane.run_op::<call::GitPullRequestUrl>(BusyOp::Pr, params, cx, |pane, answer, cx| {
                if let Ok(url) = answer {
                    cx.open_url(&url);
                    pane.say(toast::info(t!("Opened pull request page")), cx);
                }
            });
        };
        if ahead > 0 || self.status_ok().is_some_and(|s| s.upstream.is_none()) {
            self.run_op::<git_call::Push>(
                BusyOp::Push,
                git_call::Push {
                    repo: self.repo.clone(),
                },
                cx,
                move |pane, answer, cx| {
                    if answer.is_ok() {
                        pane.to_push = None;
                        if pane.scope == Scope::ToPush {
                            pane.scope = Scope::Changes;
                        }
                        open_compare(pane, cx);
                    }
                },
            );
        } else {
            open_compare(self, cx);
        }
        self.synced = kept;
    }

    fn open_url_in_desk_or_browser(&self, url: &str, number: u64, cx: &mut Context<Self>) {
        let opened = self
            .bench
            .update(cx, |bench, cx| {
                if let Some(agent) = bench.agent() {
                    bench.open_on_desk(&agent.id, url, cx);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if !opened {
            cx.open_url(url);
        }
        self.say(toast::info(t!("Opened PR #{number}", number = number)), cx);
    }

    #[cfg(feature = "drive")]
    pub fn drive_state(&self) -> Value {
        json!({
            "repo": self.repo,
            "files": self.review.file_count(),
            "mode": match self.review.mode() {
                DiffMode::Unified => "unified",
                DiffMode::Split => "split",
            },
        })
    }
}

impl Focusable for GitPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for GitPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bar: AnyElement = self.top_bar(cx);
        let away = self.out_of_reach.clone().map(|host| {
            let t = Tokens::get(cx);
            div()
                .flex_none()
                .px(SPACE_2H)
                .py(SPACE_1H)
                .border_b(crate::theme::border())
                .border_color(t.border)
                .bg(t.warn.opacity(0.08))
                .font_family(theme::ui_font())
                .text_size(theme::ui_text(TEXT_2XS))
                .text_color(t.warn)
                .child(t!(
                    "{host} is out of reach · showing last known state",
                    host = host
                ))
        });
        let stream = review(self, window, cx);
        ui::pane(cx)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|pane, event: &gpui_kit::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && pane.ask.is_some() {
                    pane.cancel_ask(cx);
                }
            }))
            .child(bar)
            .children(away)
            .child(div().flex_1().min_h_0().child(stream))
    }
}

pub(super) fn is_default_branch(branch: &str) -> bool {
    matches!(branch, "main" | "master" | "develop" | "trunk")
}

pub(super) fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

fn looks_like_auth_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("authentication failed")
        || lower.contains("permission denied")
        || lower.contains("could not read username")
        || lower.contains("terminal prompts disabled")
        || lower.contains("not signed in")
        || lower.contains("bad credentials")
        || lower.contains("unauthorized")
}
