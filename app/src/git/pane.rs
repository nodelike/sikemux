//! Option B · Stream: a lean read-only Changes review view with one borderless top bar
//! (checkout switcher, Changes N ⌄ file-jump popover, ↑M to-push scope, Unified/Split icon
//! toggles, fold all, Fetch, Pull, Push, PR) and a PR-style stacked diffs stream underneath.

use std::path::Path;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::{
    div, AnyElement, App, AppContext, Context, Div, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString, Styled, Subscription,
    WeakEntity, Window,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
#[cfg(feature = "drive")]
use serde_json::{json, Value};
use sikemux_calls::git::{call as git_call, PullRequestUrlParams};
use sikemux_calls::{call, Call};
use sikemux_view::git::GitCompare;
use sikemux_view::git::GitWorktree;
use sikemux_view::git::{GitChange, GitFile, GitStatus};
use sikemux_view::owners::{CommitLines, Owners};
use sikemux_view::workspace::{ProjectCodeHost, ProjectPull};

pub(super) mod bar;
mod owners;
pub(super) mod pickers;

pub fn install(cx: &mut App) {
    pickers::install(cx);
}

use super::first_line;
use super::review::{review, AskAnchor, Review};
use crate::core::Target;
use crate::files::Mark;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2H, TEXT_2XS};
use crate::to_agent::{self, Recipient};
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

const NARROW_900: f32 = 900.;
pub(super) const NARROW_760: f32 = 760.;
pub(super) const NARROW_660: f32 = 660.;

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

/// A pull, push or pull request of one repository among several that did not go through, told
/// under its name.
pub(super) struct Trouble {
    pub op: BusyOp,
    /// The remote has commits this copy lacks, so pulling first lets `op` through.
    pub behind: bool,
    pub said: SharedString,
    /// Those commits were counted, so none left to pull means it is settled.
    counted: bool,
}

impl Trouble {
    pub fn label(&self) -> SharedString {
        match self.op {
            _ if self.behind && self.said.is_empty() => t!("Pull first"),
            _ if self.behind => t!("Rejected"),
            BusyOp::Fetch => t!("Fetch failed"),
            BusyOp::Pull => t!("Pull failed"),
            BusyOp::Push => t!("Push failed"),
            BusyOp::Pr => t!("Pull request failed"),
        }
        .into()
    }
}

/// What the stream says while it has no diff to show.
pub(super) enum Empty {
    Clean,
    Loading,
    Failed,
}

/// How long a repository says what its last pull or push did.
const OUTCOME_SHOWS: Duration = Duration::from_secs(6);

/// What git's status letter for one file means: the letter shown, its colour, and tooltip word.
pub(super) fn decoration(
    change: GitChange,
    t: &Tokens,
) -> Option<(&'static str, Hsla, &'static str)> {
    Some(match change {
        GitChange::Unchanged => return None,
        GitChange::Untracked => ("U", Mark::Untracked.colour(t), t!("New file")),
        GitChange::Unmerged => ("!", Mark::Conflicted.colour(t), t!("Conflicted")),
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
    out_of_reach: Option<SharedString>,
    pub(super) project_repo: String,
    pub repo: String,
    code_host: Option<(ProjectCodeHost, Option<String>)>,
    status: Option<Result<GitStatus, String>>,
    pub(super) worktrees: Vec<GitWorktree>,
    pub(super) scope: Scope,
    to_push: Option<GitCompare>,
    to_push_loading: bool,
    /// Why the commits to push, or the commit in front, could not be read.
    scope_error: Option<String>,
    pub(super) busy: Option<BusyOp>,
    fetched_at: Option<Instant>,
    pub(super) review: Review,
    pub(super) bench: WeakEntity<Workbench>,
    owners: Owners,
    commit_lines: CommitLines,
    asked_commit: Option<String>,
    pane_width: f32,
    /// The repository's name when it is one of several in a stream.
    pub(super) section: Option<SharedString>,
    pub(super) trouble: Option<Trouble>,
    pub(super) outcome: Option<(SharedString, Instant)>,
    loaded: bool,
    reading: bool,
    read_again: bool,
    pub(super) ask: Option<AskDraft>,
    pub(super) asked: Vec<AskedNote>,
    pub(super) flash_card: Option<(String, Instant)>,
    focus: FocusHandle,
}

impl GitPane {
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
    }

    pub fn new(
        core: Target,
        repo: String,
        bench: WeakEntity<Workbench>,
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
            scope_error: None,
            busy: None,
            fetched_at: None,
            review: Review::default(),
            bench,
            owners: Owners::default(),
            commit_lines: CommitLines::default(),
            asked_commit: None,
            pane_width: 0.,
            section: None,
            trouble: None,
            outcome: None,
            loaded: true,
            reading: false,
            read_again: false,
            ask: None,
            asked: Vec::new(),
            flash_card: None,
            focus: cx.focus_handle(),
        };
        pane.read_worktrees(cx);
        pane
    }

    /// The pane behind one repository of a stream. When `eager` is false, it renders from
    /// the project's listed chip until first expanded or interacted with.
    pub(super) fn section_deferred(
        core: Target,
        repo: String,
        name: SharedString,
        mode: DiffMode,
        bench: WeakEntity<Workbench>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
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
            scope_error: None,
            busy: None,
            fetched_at: None,
            review: Review::shut(mode),
            bench,
            owners: Owners::default(),
            commit_lines: CommitLines::default(),
            asked_commit: None,
            pane_width: 0.,
            section: Some(name),
            trouble: None,
            outcome: None,
            loaded: false,
            reading: false,
            read_again: false,
            ask: None,
            asked: Vec::new(),
            flash_card: None,
            focus: cx.focus_handle(),
        }
    }

    pub(super) fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Whether its status was asked for and has never come.
    pub(super) fn is_first_read(&self) -> bool {
        self.reading && self.status.is_none()
    }

    pub(super) fn ensure_loaded(&mut self, cx: &mut Context<Self>) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.read_worktrees(cx);
        self.refresh_status(cx);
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
        let behind = status.as_ref().map_or(-1, |s| s.behind);
        self.status = Some(status);
        if let Some(trouble) = self.trouble.as_mut().filter(|trouble| trouble.behind) {
            match behind {
                0 if trouble.counted => self.trouble = None,
                1.. => trouble.counted = true,
                _ => {}
            }
        }
        if self.scope == Scope::ToPush && ahead <= 0 {
            self.scope = Scope::Changes;
            self.to_push = None;
        }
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
        if self.section.is_some() {
            let touched = match (project, paths) {
                (Some(project), Some(paths)) => {
                    crate::core::paths_affect_folder(&self.repo, project, paths, false)
                }
                _ => true,
            };
            if !touched {
                return;
            }
            self.refresh_status(cx);
        }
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
                if self.section.is_none() && self.repo != self.project_repo {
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
        self.scope_error = None;
        self.read_commit_lines(&hash, cx);
        let answer = self
            .core
            .request_typed::<git_call::CommitFiles>(git_call::CommitFiles {
                repo: self.repo.clone(),
                rev: hash.clone(),
            });
        cx.spawn(async move |pane, cx| {
            let paths = answer.await;
            pane.update(cx, |pane, cx| {
                if pane.asked_commit.as_deref() != Some(hash.as_str()) {
                    return;
                }
                match paths {
                    Ok(paths) => {
                        let repo = pane.repo.clone();
                        pane.review.show_commit(&repo, &hash, &paths);
                    }
                    Err(error) => pane.scope_error = Some(error),
                }
                cx.notify();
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
        }
    }

    pub(super) fn changed_files(&self) -> &[GitFile] {
        match &self.status {
            Some(Ok(status)) => &status.files,
            _ => &[],
        }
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
        self.scope_error = None;
        self.ask = None;
        self.asked.clear();
        self.review.sync_ask(None, Vec::new());
        self.owners = Owners::default();
        self.trouble = None;
        self.outcome = None;
        self.refresh_status(cx);
        self.read_worktrees(cx);
        cx.notify();
    }

    /// Reads the status again; asked for while a read is out, once more after it.
    fn refresh_status(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            self.read_again = true;
            return;
        }
        self.reading = true;
        let repo = self.repo.clone();
        let answer = self
            .core
            .request_typed::<git_call::Status>(git_call::Status { repo: repo.clone() });
        cx.spawn(async move |pane, cx| {
            let status = answer.await;
            pane.update(cx, |pane, cx| {
                pane.reading = false;
                if pane.repo == repo {
                    pane.apply_status(status, cx);
                }
                if std::mem::take(&mut pane.read_again) {
                    pane.refresh_status(cx);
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
        self.scope_error = None;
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
                    Err(error) => {
                        pane.fail(&error, cx);
                        pane.scope_error = Some(error);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reads again what the empty state said could not be read.
    pub(super) fn read_again(&mut self, cx: &mut Context<Self>) {
        self.scope_error = None;
        self.asked_commit = None;
        match &self.status {
            Some(Err(_)) => {
                self.status = None;
                self.refresh_status(cx);
            }
            _ => self.sync_review(cx),
        }
        cx.notify();
    }

    pub(super) fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.scope == scope {
            return;
        }
        self.scope = scope;
        self.scope_error = None;
        self.asked_commit = None;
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
                    let name = handle_or_title(bench, &agent.id, &agent.title);
                    return (name, Some(Recipient::Agent(agent.id.clone())));
                }
            }
        }
        let choices = to_agent::choices(bench);
        if let Some(first) = choices.into_iter().next() {
            let label = match &first.to {
                Recipient::Agent(id) => handle_or_title(bench, id, &first.label),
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

    /// Puts the question in the agent's draft, where the person sends it from. With no agent to
    /// take it, the box stays open with what was typed.
    pub(super) fn send_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = &self.ask else {
            return;
        };
        let (agent, recipient) = match &ask.recipient {
            Some(recipient) => (ask.agent_label.clone(), Some(recipient.clone())),
            None => self.default_recipient(cx),
        };
        let Some(recipient) = recipient else {
            self.say(
                toast::error(t!(
                    "No agent to ask. Open an agent chat in this project; your question stays here."
                )),
                cx,
            );
            return;
        };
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
        let reference = match &self.section {
            Some(repo) => format!("{repo}/{reference}"),
            None => reference,
        };
        let message = format!("In `{reference}`: {text}");
        let _ = self.bench.update(cx, |bench, cx| {
            to_agent::send(
                bench,
                recipient,
                std::future::ready(Some(message)),
                window,
                cx,
            );
        });
        self.say(
            toast::info(t!(
                "Added to {agent}'s draft. Send it from the chat.",
                agent = agent
            )),
            cx,
        );
        self.asked.push(AskedNote {
            path: ask.path,
            line: ask.line,
            agent,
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

    /// What the empty stream says: its mark, title and the line under it.
    pub(super) fn empty_copy(&self) -> (Empty, SharedString, SharedString) {
        if let Some(Err(error)) = &self.status {
            return (
                Empty::Failed,
                t!("Could not read repository").into(),
                first_line(error).into(),
            );
        }
        if let Some(error) = &self.scope_error {
            let title = match self.scope {
                Scope::Commit(_) => t!("Could not read this commit"),
                _ => t!("Could not read the commits to push"),
            };
            return (Empty::Failed, title.into(), first_line(error).into());
        }
        let Some(status) = self.status_ok() else {
            return (
                Empty::Loading,
                t!("Loading changes…").into(),
                SharedString::default(),
            );
        };
        let reading = match &self.scope {
            Scope::Changes => false,
            Scope::ToPush => self.to_push_loading,
            Scope::Commit(hash) => self.review.commit() != Some(hash.as_str()),
        };
        if reading {
            let title = match self.scope {
                Scope::Commit(_) => t!("Loading this commit…"),
                _ => t!("Loading the commits to push…"),
            };
            return (Empty::Loading, title.into(), SharedString::default());
        }
        let remote = status
            .upstream
            .clone()
            .unwrap_or_else(|| format!("origin/{}", status.branch));
        let subtitle = match (status.ahead, status.behind, status.upstream.is_some()) {
            (0, 0, true) => t!("up to date with {remote}", remote = remote),
            (a, 0, true) if a > 0 => t!(
                "{a} to push to {remote}",
                a = plural(a as usize, "commit"),
                remote = remote
            ),
            (0, b, true) if b > 0 => t!(
                "{b} to pull from {remote}",
                b = plural(b as usize, "commit"),
                remote = remote
            ),
            (a, b, true) => t!(
                "{a} ahead, {b} behind {remote}",
                a = a,
                b = b,
                remote = remote
            ),
            (_, _, false) => t!("local branch {branch}", branch = status.branch),
        };
        let subtitle = match self.fetched_label().filter(|_| status.upstream.is_some()) {
            Some(fetched) => format!(
                "{subtitle} · {}",
                t!("fetched {fetched}", fetched = fetched)
            ),
            None => subtitle,
        };
        let title = match self.scope {
            Scope::ToPush => t!("Nothing to push").into(),
            Scope::Commit(_) => t!("No file changes in this commit").into(),
            Scope::Changes => t!("Working tree clean").into(),
        };
        (Empty::Clean, title, subtitle.into())
    }

    /// How long ago this window last fetched; none while it has not.
    pub(super) fn fetched_label(&self) -> Option<String> {
        let secs = self.fetched_at?.elapsed().as_secs();
        Some(if secs < 45 {
            t!("just now").to_owned()
        } else if secs < 3600 {
            format!("{}m ago", secs / 60)
        } else {
            format!("{}h ago", secs / 3600)
        })
    }

    pub(super) fn open_pull(&self, cx: &App) -> Option<ProjectPull> {
        let bench = self.bench.upgrade()?;
        let bench = bench.read(cx);
        let branch = self
            .status_ok()
            .map(|s| s.branch.as_str())
            .unwrap_or_default();
        if self.repo == self.project_repo {
            let project = bench.project()?;
            let attached = (project.repos.iter())
                .find(|held| held.path.as_deref() == Some(Path::new(&self.project_repo)))
                .and_then(|held| held.git.as_ref());
            let of_project = (self.section.is_none())
                .then_some(project.git.as_ref())
                .flatten();
            let project_git = attached.or(of_project)?;
            if project_git.branch == branch {
                return project_git.pull.clone();
            }
        }
        None
    }

    /// Whether the branch is one a pull request can be opened from.
    pub(super) fn can_open_pr(&self) -> bool {
        self.status_ok()
            .is_some_and(|s| !s.branch.is_empty() && !is_default_branch(&s.branch))
    }

    /// The branch's upstream, or where publishing it would put it.
    pub(super) fn remote(&self) -> String {
        self.status_ok().map_or_else(
            || "origin".to_owned(),
            |s| {
                s.upstream
                    .clone()
                    .unwrap_or_else(|| format!("origin/{}", s.branch))
            },
        )
    }

    pub(super) fn ahead(&self) -> usize {
        self.status_ok().map_or(0, |s| s.ahead.max(0) as usize)
    }

    pub(super) fn behind(&self) -> usize {
        self.status_ok().map_or(0, |s| s.behind.max(0) as usize)
    }

    /// Whether the branch has no upstream yet, so a push makes one.
    pub(super) fn publishes(&self) -> bool {
        self.status_ok()
            .is_some_and(|s| s.upstream.is_none() && !s.branch.is_empty())
    }

    /// Whether there are commits to send to a branch the remote already has.
    pub(super) fn can_push(&self) -> bool {
        self.ahead() > 0 && !self.publishes()
    }

    pub(super) fn in_sync(&self) -> bool {
        self.status_ok().is_some_and(|s| s.upstream.is_some()) && self.ahead() + self.behind() == 0
    }

    pub(super) fn status_error(&self) -> Option<&str> {
        self.status.as_ref()?.as_ref().err().map(String::as_str)
    }

    pub(super) fn is_away(&self) -> bool {
        self.out_of_reach.is_some()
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

    /// Tells that a sync went through: as `short` under the repository's name in a stream, else
    /// as `full` in a toast.
    fn done(&mut self, short: String, full: Notification, cx: &mut Context<Self>) {
        if self.section.is_none() {
            self.say(full, cx);
            return;
        }
        let at = Instant::now();
        self.outcome = Some((short.into(), at));
        cx.spawn(async move |pane, cx| {
            cx.background_executor().timer(OUTCOME_SHOWS).await;
            let _ = pane.update(cx, |pane, cx| {
                if pane.outcome.as_ref().is_some_and(|(_, shown)| *shown == at) {
                    pane.outcome = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn op_failed(&mut self, op: BusyOp, error: &str, cx: &mut Context<Self>) {
        if self.section.is_none() {
            self.fail(error, cx);
            return;
        }
        let behind = matches!(op, BusyOp::Push | BusyOp::Pr) && was_rejected(error);
        let mut said = error_line(error).to_owned();
        if looks_like_auth_error(error) {
            said = format!(
                "{said} · {}",
                t!("Check Git/GitHub sign-in in Settings → Connectors")
            );
        }
        self.trouble = Some(Trouble {
            op,
            behind,
            said: said.into(),
            counted: false,
        });
        if behind {
            self.count_new_commits(cx);
        }
    }

    /// Fetches after a rejected push, so the repository says how many commits it lacks.
    fn count_new_commits(&mut self, cx: &mut Context<Self>) {
        let answer = self.core.request_typed::<git_call::Fetch>(git_call::Fetch {
            repo: self.repo.clone(),
            remote: None,
        });
        cx.spawn(async move |pane, cx| {
            if answer.await.is_ok() {
                let _ = pane.update(cx, |pane, cx| {
                    pane.fetched_at = Some(Instant::now());
                    pane.refresh_status(cx);
                });
            }
        })
        .detach();
    }

    /// Stops `op` while the remote has commits this copy lacks, and says so.
    fn stopped_behind(&mut self, op: BusyOp, cx: &mut Context<Self>) -> bool {
        let behind = self.behind();
        if behind == 0 {
            return false;
        }
        if self.section.is_some() {
            self.trouble = Some(Trouble {
                op,
                behind: true,
                said: SharedString::default(),
                counted: true,
            });
            cx.notify();
        } else {
            self.say(
                toast::error(t!(
                    "{remote} has {n} you don't have. Pull first.",
                    remote = self.remote(),
                    n = plural(behind, "commit")
                ))
                .autohide(true),
                cx,
            );
        }
        true
    }

    /// Tries again what [`Trouble`] tells of, pulling first when the remote was ahead.
    pub(super) fn retry(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let Some(trouble) = self.trouble.take() else {
            return;
        };
        let again = move |pane: &mut Self, cx: &mut Context<Self>| match trouble.op {
            BusyOp::Push => pane.send(cx),
            BusyOp::Pr => pane.send_and_open_pr(cx),
            BusyOp::Fetch => pane.fetch(cx),
            BusyOp::Pull => pane.pull(cx),
        };
        if !trouble.behind {
            again(self, cx);
            return;
        }
        self.run_op::<git_call::Pull>(
            BusyOp::Pull,
            git_call::Pull {
                repo: self.repo.clone(),
            },
            cx,
            move |pane, answer, cx| {
                if answer.is_ok() {
                    pane.fetched_at = Some(Instant::now());
                    again(pane, cx);
                }
            },
        );
    }

    pub(super) fn dismiss_trouble(&mut self, cx: &mut Context<Self>) {
        self.trouble = None;
        cx.notify();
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
        self.trouble = None;
        self.outcome = None;
        let answer = self.core.request_typed::<C>(params);
        cx.spawn(async move |pane, cx| {
            let answer = answer.await;
            pane.update(cx, |pane, cx| {
                pane.busy = None;
                if let Err(error) = &answer {
                    pane.op_failed(op, error, cx);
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
                    let full = toast::info(t!("Fetched {remote}", remote = remote));
                    pane.done(t!("Fetched").to_owned(), full, cx);
                }
            },
        );
    }

    pub(crate) fn pull(&mut self, cx: &mut Context<Self>) {
        let (behind, remote) = (self.behind(), self.remote());
        self.run_op::<git_call::Pull>(
            BusyOp::Pull,
            git_call::Pull {
                repo: self.repo.clone(),
            },
            cx,
            move |pane, answer, cx| {
                if answer.is_ok() {
                    pane.fetched_at = Some(Instant::now());
                    let (short, full) = if behind > 0 {
                        let n = plural(behind, "commit");
                        (
                            t!("Pulled {n}", n = n),
                            t!("Pulled {n} from {remote}", n = n, remote = remote),
                        )
                    } else {
                        (
                            t!("Pulled").to_owned(),
                            t!("Pulled from {remote}", remote = remote),
                        )
                    };
                    pane.done(short, toast::success(full), cx);
                }
            },
        );
    }

    pub(crate) fn push(&mut self, cx: &mut Context<Self>) {
        if !self.stopped_behind(BusyOp::Push, cx) {
            self.send(cx);
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let (ahead, remote) = (self.ahead(), self.remote());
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
                    let (short, full) = if ahead > 0 {
                        let n = plural(ahead, "commit");
                        (
                            t!("Pushed {n}", n = n),
                            t!("Pushed {n} to {remote}", n = n, remote = remote),
                        )
                    } else {
                        (
                            t!("Pushed").to_owned(),
                            t!("Pushed to {remote}", remote = remote),
                        )
                    };
                    pane.done(short, toast::success(full), cx);
                }
            },
        );
    }

    pub(crate) fn pull_request(&mut self, cx: &mut Context<Self>) {
        if let Some(pull) = self.open_pull(cx) {
            self.open_url_in_desk_or_browser(&pull.url, pull.number, cx);
            return;
        }
        let Some(branch) = self.status_ok().map(|s| s.branch.clone()) else {
            return;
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
        if !self.stopped_behind(BusyOp::Pr, cx) {
            self.send_and_open_pr(cx);
        }
    }

    fn send_and_open_pr(&mut self, cx: &mut Context<Self>) {
        let open_compare = |pane: &mut Self, cx: &mut Context<Self>| {
            let params = PullRequestUrlParams {
                repo: pane.repo.clone(),
            };
            pane.run_op::<call::GitPullRequestUrl>(BusyOp::Pr, params, cx, |pane, answer, cx| {
                if let Ok(url) = answer {
                    cx.open_url(&url);
                    let said = t!("Opened pull request page");
                    pane.done(said.to_owned(), toast::info(said), cx);
                }
            });
        };
        if self.ahead() > 0 || self.status_ok().is_some_and(|s| s.upstream.is_none()) {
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
            "folded": self.review.folded_paths(),
            "ask": self.ask.as_ref().map(|ask| &ask.path),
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
        ui::forget_spots(|| "git-".into());
        let bar: AnyElement = self.top_bar(cx);
        let away = (self.out_of_reach.clone()).map(|host| away_strip(host, cx));
        let stream = review(self, window, cx);
        let place = self.place().clone();
        let elsewhere = super::elsewhere_under(&self.bench, &place, &[&self.project_repo], cx);
        ui::pane(cx)
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|pane, event: &gpui_kit::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && pane.ask.is_some() {
                    pane.cancel_ask(cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(bar)
                    .children(away)
                    .child(div().flex_1().min_h_0().child(stream))
                    .children(elsewhere),
            )
    }
}

fn handle_or_title(bench: &Workbench, id: &str, title: &str) -> SharedString {
    match bench.agent_handle(id) {
        Some(handle) => format!("@{handle}").into(),
        None => title.to_owned().into(),
    }
}

pub(super) fn away_strip(host: SharedString, cx: &App) -> Div {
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
}

fn is_default_branch(branch: &str) -> bool {
    matches!(branch, "main" | "master" | "develop" | "trunk")
}

pub(super) fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

fn was_rejected(error: &str) -> bool {
    error.contains("[rejected]")
        || error.contains("non-fast-forward")
        || error.contains("fetch first")
}

/// The line of git's answer that says what went wrong, past where it was pushing to.
fn error_line(error: &str) -> &str {
    (error.lines().map(str::trim))
        .find(|line| {
            line.starts_with("error:") || line.starts_with("fatal:") || line.starts_with("! [")
        })
        .or_else(|| error.trim().lines().next())
        .unwrap_or_default()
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
