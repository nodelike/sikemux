//! Work an agent leaves behind: commits that never landed, and changes it never committed.
//! Whoever hears of an idle agent ([`roster::hears_of`]) is woken for them a few minutes after
//! its turn ends, once per idle stretch; with only the person to hear, the agent's row says it
//! already. A lead closing a worker hears in `agent_close`'s answer what the close left, and a
//! project's chief hears of the tasks the person asked for that nobody has.

use crate::server::agent_now::AgentNowCore;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use sikemux_view::turn::{TurnPhase, TurnState, WorkAt};
use sikemux_view::workspace::WorkspaceAgent;

use super::roster::{self, Hears};
use super::Core;
use crate::git::Git;

const GRACE_MS: u64 = 5 * 60 * 1000;
const MOST_LISTED: usize = 10;
const FILES_LISTED: usize = 5;

/// Tracks when an agent stopped waiting and actually became idle with unlanded work, so the
/// grace runs from the end of a wait rather than from before the wait began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdleSeen {
    Waiting,
    IdleSince(u64),
}

pub(crate) struct Left {
    agent: String,
    to: String,
    text: String,
}

/// The idle agents whose left work is due to be told of now, and when the next one falls due.
pub(crate) fn read(
    core: &Core,
    turns: &HashMap<String, TurnState>,
    seen: &mut HashMap<String, IdleSeen>,
    now: u64,
) -> (Vec<Left>, Option<u64>) {
    let mut left = Vec::new();
    let mut next: Option<u64> = None;
    let agents = core.workspaces().agents();
    let open: HashSet<&str> = agents.iter().map(|agent| agent.id.as_str()).collect();
    seen.retain(|id, _| open.contains(id.as_str()));
    for agent in agents {
        let Some(turn) = turns.get(&agent.id) else {
            seen.remove(&agent.id);
            continue;
        };
        if turn.state == TurnPhase::Waiting {
            seen.insert(agent.id, IdleSeen::Waiting);
            continue;
        }
        let Some(changes) = done_with_work(turn) else {
            seen.remove(&agent.id);
            continue;
        };
        // Re-read the live turn state in case the agent began working or waiting while `finished`
        // ran before us, or already has mail on the way to wake it.
        let fresh = super::turn_state::now(core, &agent.id);
        let mail_waiting = core.agent_now(&agent.id).waits_on_something();
        if mail_waiting
            || fresh
                .as_ref()
                .is_some_and(|fresh| fresh.state == TurnPhase::Waiting)
        {
            seen.insert(agent.id, IdleSeen::Waiting);
            continue;
        }
        let Some(changes) = fresh.as_ref().map_or(Some(changes), done_with_work) else {
            seen.remove(&agent.id);
            continue;
        };
        let idle_since = match seen.get(&agent.id).copied() {
            Some(IdleSeen::IdleSince(since)) => since,
            Some(IdleSeen::Waiting) => {
                seen.insert(agent.id.clone(), IdleSeen::IdleSince(now));
                now
            }
            None => {
                seen.insert(agent.id.clone(), IdleSeen::IdleSince(turn.since));
                turn.since
            }
        };
        if core.inbox().told_left(&agent.id) {
            continue;
        }
        let due = idle_since + GRACE_MS;
        if now < due {
            next = Some(next.map_or(due, |next| next.min(due)));
            continue;
        }
        let hears = roster::hears_of(core, &agent.id);
        let Some(to) = hears.agent().map(str::to_owned) else {
            continue;
        };
        core.inbox().tell_left(&agent.id);
        let text = match changes {
            WorkAt::Committed => unlanded_text(core, &agent, &hears),
            _ => uncommitted_text(core, &agent, &hears),
        };
        if let Some(text) = text {
            left.push(Left {
                agent: agent.id,
                to,
                text,
            });
        }
    }
    (left, next)
}

pub(crate) fn tell(core: &Arc<Core>, left: Vec<Left>) {
    for left in left {
        super::messages::report_left(core, left.agent, left.to, left.text);
    }
}

/// A note for a project's chief on the tasks the person asked for that nobody has.
pub(crate) struct Unowned {
    chief: String,
    text: String,
}

/// The tasks the person asked for that have had nobody on them for the grace, grouped by the
/// chief of their project, told once per stretch with nobody; and when the next one falls due.
pub(crate) fn asks(core: &Core, now: u64) -> (Vec<Unowned>, Option<u64>) {
    let nobody = super::now::asks::with_nobody_untold(core);
    let mut folder_counts: HashMap<&str, usize> = HashMap::new();
    for item in &nobody {
        *folder_counts.entry(item.folder.as_str()).or_default() += 1;
    }
    let open_calls: Vec<sikemux_view::calls::PersonCall> = super::person_calls::shown(core)
        .into_iter()
        .filter(|call| {
            call.state == sikemux_view::calls::CallState::Open
                && !call.snoozed()
                && call.kind != sikemux_view::calls::CallKind::Look
        })
        .collect();
    let mut told = Vec::new();
    let mut lines: HashMap<String, Vec<String>> = HashMap::new();
    let mut next: Option<u64> = None;
    for super::now::asks::Untold {
        id,
        folder,
        title,
        since,
        last_owners,
    } in &nobody
    {
        let seated = super::chief::chief_at(core, folder)
            .filter(|chief| core.workspaces().agent(chief).is_some());
        let Some(chief) = seated else {
            continue;
        };
        let lone_in_folder = folder_counts.get(folder.as_str()).copied().unwrap_or(0) == 1;
        if waiting_on_person_ask(
            core,
            &open_calls,
            &chief,
            folder,
            last_owners,
            lone_in_folder,
        ) {
            continue;
        }
        let due = *since + GRACE_MS;
        if now < due {
            next = Some(next.map_or(due, |next| next.min(due)));
            continue;
        }
        told.push((folder.clone(), *id));
        (lines.entry(chief).or_default()).push(format!(
            "- #{id} {title} ({} min)",
            now.saturating_sub(*since) / 60_000
        ));
    }
    let notes = (lines.into_iter())
        .map(|(chief, lines)| Unowned {
            chief,
            text: format!(
                "{} of the tasks the person asked for {} had nobody on them for over {} minutes:\n{}\n\nRoute each to a worker with its number as agent_spawn's or agent_send's task, close one already handled with task_update's asked, or if blocked on the person raise an ask or vault_request (never prose). You hear of each once until someone takes it.",
                lines.len(),
                if lines.len() == 1 { "has" } else { "have" },
                GRACE_MS / 60_000,
                lines.join("\n"),
            ),
        })
        .collect();
    super::now::asks::told(core, &told);
    (notes, next)
}

fn waiting_on_person_ask(
    core: &Core,
    open_calls: &[sikemux_view::calls::PersonCall],
    chief: &str,
    folder: &str,
    last_owners: &[String],
    lone_in_folder: bool,
) -> bool {
    let call_matches = open_calls.iter().any(|call| {
        if call.project != folder {
            return false;
        }
        let touches_owner = last_owners.iter().any(|owner| {
            call.asker.agent_id == *owner
                || call
                    .about
                    .as_ref()
                    .is_some_and(|about| about.agent_id == *owner)
        });
        touches_owner || (lone_in_folder && call.asker.agent_id == chief)
    });
    if call_matches {
        return true;
    }
    let vault_matches = last_owners
        .iter()
        .any(|owner| core.agent_vault().has_open_for(owner))
        || (lone_in_folder
            && (core.agent_vault().has_open_for(chief)
                || core.agent_vault().has_open_in_project(folder)));
    if vault_matches {
        return true;
    }
    lone_in_folder && super::sign_in_asks::waiting(core, chief).is_some()
}

pub(crate) fn tell_chiefs(core: &Arc<Core>, notes: Vec<Unowned>) {
    for note in notes {
        let core = core.clone();
        tokio::spawn(async move {
            let why = "because asks of the person's have nobody on them";
            if let Err(error) =
                super::messages::work_from_sikemux(&core, note.chief, note.text, why).await
            {
                eprintln!("sikemux core: the chief did not hear of asks with nobody: {error}");
            }
        });
    }
}

fn done_with_work(turn: &TurnState) -> Option<WorkAt> {
    (turn.state == TurnPhase::Done && turn.call.is_none())
        .then(|| turn.done.as_ref().map(|done| done.changes))
        .flatten()
        .filter(|changes| matches!(changes, WorkAt::Committed | WorkAt::Uncommitted))
}

fn opening(hears: &Hears) -> &'static str {
    match hears {
        Hears::Chief(_) => {
            "No lead of its is open, so this comes to you as the project's chief. It"
        }
        _ => "It",
    }
}

fn unlanded_text(core: &Core, agent: &WorkspaceAgent, hears: &Hears) -> Option<String> {
    let (commits, branch) = commits_off(core, agent)?;
    let mut list: Vec<String> = (commits.iter().take(MOST_LISTED))
        .map(|commit| format!("- {commit}"))
        .collect();
    if commits.len() > MOST_LISTED {
        list.push(format!("- and {} more", commits.len() - MOST_LISTED));
    }
    Some(format!(
        "{} has been idle for {} minutes with {} off {branch}:\n{}\n\nLand what is listed (ask it to run git_commit with land: true, or land it yourself), or close it if that work is not wanted. You hear this once until it works again.",
        opening(hears),
        GRACE_MS / 60_000,
        counted(commits.len(), "a commit", "commits"),
        list.join("\n"),
    ))
}

fn uncommitted_text(core: &Core, agent: &WorkspaceAgent, hears: &Hears) -> Option<String> {
    let files = uncommitted(core, agent);
    if files.is_empty() {
        return None;
    }
    let mut list: Vec<String> = (files.iter().take(FILES_LISTED))
        .map(|file| format!("- {file}"))
        .collect();
    if files.len() > FILES_LISTED {
        list.push(format!("- and {} more", files.len() - FILES_LISTED));
    }
    Some(format!(
        "{} has been idle for {} minutes with {} it never committed:\n{}\n\nAsk it to commit and land them (git_commit with land: true), or to drop them and close if that work is not wanted. You hear this once until it works again.",
        opening(hears),
        GRACE_MS / 60_000,
        counted(files.len(), "a changed file", "changed files"),
        list.join("\n"),
    ))
}

/// What closing `agent_id` leaves with nobody to hear of it, in a line for the lead closing it.
pub(crate) fn left_by_close(core: &Core, agent_id: &str, name: &str) -> Option<String> {
    let agent = core.workspaces().agent(agent_id)?;
    let committed = super::turn_state::now(core, agent_id)
        .and_then(|turn| turn.done)
        .is_some_and(|done| done.changes == WorkAt::Committed);
    let mut parts = Vec::new();
    if committed || agent.worktree.is_some() {
        if let Some((commits, branch)) = commits_off(core, &agent) {
            parts.push(format!(
                "{} off {branch}",
                counted(commits.len(), "a commit", "commits")
            ));
        }
    }
    let files = uncommitted(core, &agent);
    if !files.is_empty() {
        parts.push(counted(
            files.len(),
            "an uncommitted file",
            "uncommitted files",
        ));
    }
    let triggers = core.triggers().titles(agent_id);
    if !triggers.is_empty() {
        let titles: Vec<String> = triggers
            .iter()
            .map(|title| format!("\"{title}\""))
            .collect();
        parts.push(format!("its triggers {}", titles.join(", ")));
    }
    if parts.is_empty() {
        return None;
    }
    let last = parts.pop()?;
    let listed = match parts.is_empty() {
        true => last,
        false => format!("{} and {last}", parts.join(", ")),
    };
    Some(format!(
        "{name} left {listed}, and nothing tells anyone of them now."
    ))
}

fn counted(count: usize, one: &str, many: &str) -> String {
    match count {
        1 => one.to_owned(),
        count => format!("{count} {many}"),
    }
}

fn uncommitted(core: &Core, agent: &WorkspaceAgent) -> Vec<String> {
    let Some(named) = core.names().get(&agent.id) else {
        return Vec::new();
    };
    super::inbox::uncommitted_files(core, &named.project, &agent.id, &agent.cwd)
}

/// The agent's commits not on the branch it lands on, newest first, with that branch.
fn commits_off(core: &Core, agent: &WorkspaceAgent) -> Option<(Vec<String>, String)> {
    let project = core.workspaces().project_path(&agent.project).ok()?;
    let repo: PathBuf = (agent.worktree.as_ref()).map_or(project.clone(), |tree| tree.repo.clone());
    let tip = super::turn_state::landing_tip(core, &project.to_string_lossy(), &repo)?;
    let listed = Git::quick(&agent.cwd)
        .text(&[
            "log",
            "--cherry-pick",
            "--right-only",
            "--no-merges",
            "--format=%h %s",
            &format!("{tip}...HEAD"),
        ])
        .ok()?;
    let commits: Vec<String> = (listed.lines())
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    if commits.is_empty() {
        return None;
    }
    let branch = (tip.strip_prefix("refs/heads/"))
        .or_else(|| tip.strip_prefix("refs/remotes/"))
        .unwrap_or(&tip)
        .to_owned();
    Some((commits, branch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::activity::{Activity, ActivityCore};
    use crate::server::names::{Starting, Worker};
    use crate::server::turn_state::Work;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;
    use serde_json::json;
    use std::collections::HashSet;
    use std::path::Path;

    fn git(dir: &Path, args: &[&str]) {
        let mut all = vec!["-c", "user.name=test", "-c", "user.email=test@localhost"];
        all.extend(args);
        Git::at(dir).text(&all).expect("git");
    }

    async fn project(core: &Arc<Core>, dir: &Path) -> sikemux_view::workspace::ProjectInfo {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "start"]);
        crate::server::workspace::add_project(core, AddProjectParams::at(dir.to_owned()))
            .await
            .expect("the project")
    }

    fn open(core: &Core, id: &str, project: &str, cwd: &Path, lead: Option<&str>) {
        let agent = json!({
            "id": id,
            "provider": "claude",
            "project": project,
            "cwd": cwd,
            "title": id,
            "lead": lead,
            "permissionMode": "auto",
        })
        .as_object()
        .cloned()
        .expect("an agent is an object");
        core.workspaces().put_agent_draft(agent).expect("the agent");
    }

    fn name(core: &Core, id: &str, path: &str, lead: Option<&str>) {
        match lead {
            Some(lead) => {
                let worker = Worker {
                    agent_id: id,
                    lead,
                    project: None,
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                };
                core.names().hire(worker, HashSet::new()).expect("named");
            }
            None => {
                let starting = Starting {
                    agent_id: id,
                    project: path.to_owned(),
                    provider: None,
                    resume_id: None,
                };
                core.names().give(starting, HashSet::new());
            }
        }
    }

    /// @Roswaal's lead closed and @Hazamada was started by the person, so their left work reached
    /// nobody, while a stall reached only a lead that was awake.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_lead_hears_while_open_asleep_or_not_then_the_chief() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = project(&core, dir.path()).await;
        let path = project.path.to_string_lossy().into_owned();
        for (id, lead) in [
            ("chief", None),
            ("lead", None),
            ("worker", Some("lead")),
            ("solo", None),
        ] {
            name(&core, id, &path, lead);
            open(&core, id, &project.id, dir.path(), lead);
        }
        core.workspaces()
            .set_chief(&project.id, "chief", 1)
            .expect("the chief");

        assert_eq!(
            roster::hears_of(&core, "worker"),
            Hears::Lead("lead".into())
        );
        assert_eq!(
            roster::hears_of(&core, "solo"),
            Hears::Chief("chief".into())
        );
        assert_eq!(roster::hears_of(&core, "chief"), Hears::Person);

        crate::server::workspace::close(&core, &["lead".to_owned()]).expect("closed");
        assert_eq!(
            roster::hears_of(&core, "worker"),
            Hears::Chief("chief".into())
        );
    }

    /// On 15 Nov five workers were closed by their leads with commits off main, and nothing
    /// said so after.
    #[tokio::test(flavor = "multi_thread")]
    async fn closing_a_worker_with_commits_off_the_branch_says_so() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = project(&core, dir.path()).await;
        let tree = dir.path().join("worker-tree");
        git(
            dir.path(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "work",
                tree.to_str().unwrap(),
            ],
        );
        git(
            &tree,
            &["commit", "-q", "--allow-empty", "-m", "the worker's change"],
        );
        let path = project.path.to_string_lossy().into_owned();
        name(&core, "lead", &path, None);
        name(&core, "worker", &path, Some("lead"));
        open(&core, "worker", &project.id, &tree, Some("lead"));
        assert_eq!(left_by_close(&core, "worker", "@Worker"), None);

        core.note_activity("worker", Activity::Started);
        core.note_activity("worker", Activity::Finished { cancelled: false });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while (core.inbox().ending("worker")).is_none_or(|ended| ended.work.is_none()) {
            assert!(
                std::time::Instant::now() < deadline,
                "the work was never read"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        core.inbox().keep_work(
            "worker",
            Work {
                changes: WorkAt::Committed,
                head: None,
                head_at: None,
                project: path,
                can_try: false,
                own: Vec::new(),
                shared: 0,
            },
        );

        assert_eq!(
            left_by_close(&core, "worker", "@Worker").as_deref(),
            Some("@Worker left a commit off main, and nothing tells anyone of them now.")
        );
    }

    /// @Kiyal heard of @Miroku's unlanded commits after each of three core starts on 18-19 Nov,
    /// while @Miroku stayed idle.
    #[test]
    fn the_lead_is_told_once_per_idle_stretch_across_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let turns = crate::server::inbox::Turns::new(Some(dir.path()));
        turns.started("worker");
        turns.ended("worker", None, None);
        turns.tell_left("worker");
        turns.flush();

        let restarted = crate::server::inbox::Turns::new(Some(dir.path()));
        assert!(restarted.told_left("worker"));

        restarted.started("worker");
        restarted.ended("worker", None, None);
        assert!(!restarted.told_left("worker"));
    }

    /// On 25 Nov @Chief got "left work behind" for @Bansai while its process trigger was waking
    /// its asleep chat, and for @Shimazaki in the 144 ms after its background task ended before
    /// the next turn began.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_worker_whose_wait_is_firing_or_just_ended_is_not_reported_left_behind() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = project(&core, dir.path()).await;
        let tree = dir.path().join("worker-tree");
        git(
            dir.path(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "work",
                tree.to_str().unwrap(),
            ],
        );
        git(
            &tree,
            &["commit", "-q", "--allow-empty", "-m", "unlanded work"],
        );
        let path = project.path.to_string_lossy().into_owned();
        name(&core, "lead", &path, None);
        open(&core, "lead", &project.id, dir.path(), None);
        name(&core, "worker", &path, Some("lead"));
        open(&core, "worker", &project.id, &tree, Some("lead"));

        core.note_activity("worker", Activity::Started);
        core.note_activity("worker", Activity::Finished { cancelled: false });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while (core.inbox().ending("worker")).is_none_or(|ended| ended.work.is_none()) {
            assert!(
                std::time::Instant::now() < deadline,
                "the work was never read"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        core.inbox().keep_work(
            "worker",
            Work {
                changes: WorkAt::Committed,
                head: None,
                head_at: None,
                project: path.clone(),
                can_try: false,
                own: Vec::new(),
                shared: 0,
            },
        );
        let ended_at = core.inbox().ending("worker").and_then(|e| e.at).unwrap();
        let later = ended_at + GRACE_MS + 60_000;

        let request = crate::cli::protocol::HarnessRequest {
            id: "1".to_owned(),
            project: path,
            agent_id: Some("worker".to_owned()),
            method: "trigger_add".to_owned(),
            params: json!({
                "title": "org vault tests and clippy",
                "prompt": "continue",
                "in": 3600,
            }),
        };
        crate::server::triggers::add(&core, &request)
            .await
            .expect("the trigger");

        let mut seen = HashMap::new();
        let turns = HashMap::from([(
            "worker".to_owned(),
            crate::server::turn_state::now(&core, "worker").unwrap(),
        )]);
        assert_eq!(turns["worker"].state, TurnPhase::Waiting);
        let (left, _) = read(&core, &turns, &mut seen, later);
        assert!(left.is_empty());

        // Trigger is popped to fire, while fire() is still waking the asleep chat: still Waiting.
        let guard =
            crate::server::triggers::take_first_for_firing(&core, "worker").expect("firing guard");
        let while_firing = crate::server::turn_state::now(&core, "worker").unwrap();
        assert_eq!(while_firing.state, TurnPhase::Waiting);
        assert!(crate::server::turn_state::set_a_wake(&core, "worker"));
        let mut fresh_seen = HashMap::new();
        let (left, _) = read(
            &core,
            &HashMap::from([("worker".to_owned(), while_firing)]),
            &mut fresh_seen,
            later,
        );
        assert!(left.is_empty());

        // Once the wait ends without starting a turn (e.g. brief gap before turn_started),
        // the 5-minute grace starts from when the wait ended, not from pre-wait ended_at.
        drop(guard);
        let after_wait = crate::server::turn_state::now(&core, "worker").unwrap();
        assert_eq!(after_wait.state, TurnPhase::Done);
        let turns = HashMap::from([("worker".to_owned(), after_wait)]);
        let (left, due) = read(&core, &turns, &mut seen, later);
        assert!(left.is_empty());
        assert_eq!(due, Some(later + GRACE_MS));

        let (left, _) = read(&core, &turns, &mut seen, later + GRACE_MS - 1);
        assert!(left.is_empty());

        let (left, _) = read(&core, &turns, &mut seen, later + GRACE_MS);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].to, "lead");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unowned_task_waiting_on_open_ask_or_vault_request_is_not_nudged() {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = project(&core, dir.path()).await;
        let path = project.path.to_string_lossy().into_owned();
        name(&core, "chief", &path, None);
        open(&core, "chief", &project.id, dir.path(), None);
        core.workspaces()
            .set_chief(&project.id, "chief", 1)
            .expect("chief");
        name(&core, "zenon", &path, Some("chief"));
        open(&core, "zenon", &project.id, dir.path(), Some("chief"));

        let task_id = crate::server::now::asks::asked(
            &core,
            "chief",
            "Check Windows VM on nexus:8006",
            &[],
            None,
        )
        .expect("asked");
        crate::server::now::asks::handed(
            &core,
            "chief",
            &["zenon".into()],
            &[],
            Some("Check Windows VM"),
            true,
            true,
        );
        // Simulate zenon making progress then closing so the task enters nobody_since with last_owners=["zenon"].
        core.inbox().started("zenon");
        core.inbox().ended("zenon", None, None);
        core.inbox().keep_work(
            "zenon",
            Work {
                changes: WorkAt::Uncommitted,
                head: None,
                head_at: None,
                project: path.clone(),
                can_try: false,
                own: Vec::new(),
                shared: 0,
            },
        );
        crate::server::now::asks::closing(&core, "zenon");
        let untold = crate::server::now::asks::with_nobody_untold(&core);
        assert_eq!(untold.len(), 1);
        assert_eq!(untold[0].id, task_id);
        let due = untold[0].since + GRACE_MS + 60_000;

        // Open a non-blocking vault_request on the project -> nudge is suppressed.
        let vreq = crate::server::agent_vault::tool_request(
            &core,
            &crate::cli::protocol::HarnessRequest {
                id: "vreq-1".into(),
                method: "vault.request".into(),
                params: json!({
                    "category": "secrets",
                    "title": "NoVNC Password",
                    "waitMs": 0
                }),
                project: path.clone(),
                agent_id: Some("chief".into()),
            },
        )
        .await
        .expect("vault_request");
        let req_id = vreq["requestId"].as_str().expect("requestId").to_owned();
        let (notes, _) = asks(&core, due);
        assert!(
            notes.is_empty(),
            "vault_request should suppress unowned nudge"
        );

        // Cancel vault_request, open an ask about @Zenon -> nudge still suppressed.
        crate::server::agent_vault::cancel_request(
            &core,
            sikemux_calls::vault::VaultRequestCancelParams {
                request_id: req_id,
                reason: None,
            },
        )
        .await
        .expect("cancel");
        core.harness().questions.hold(json!({
            "id": "question-chief-about-zenon",
            "agentId": "chief",
            "name": "Chief",
            "cli": "claude",
            "project": path,
            "header": "NoVNC access",
            "asked": "Provide NoVNC credentials",
            "text": "Provide NoVNC credentials",
            "choices": [],
            "blocked": true,
            "secret": false,
            "kind": "access",
            "about": {
                "agentId": "zenon",
                "name": "Zenon",
                "cli": "claude",
                "chief": false
            },
            "at": due,
            "stage": { "stage": "person", "lead": null }
        }));
        crate::server::questions::settle(&core);
        let (notes, _) = asks(&core, due);
        assert!(
            notes.is_empty(),
            "open ask about former owner should suppress nudge"
        );

        // Once the call closes without an owner taking the task, the nudge fires.
        crate::server::questions::ask(
            &core,
            &crate::cli::protocol::HarnessRequest {
                id: "withdraw-1".into(),
                method: "agent.ask".into(),
                params: json!({
                    "edit": "question-chief-about-zenon",
                    "withdraw": true
                }),
                project: path,
                agent_id: Some("chief".into()),
            },
        )
        .await
        .expect("withdraw");
        crate::server::questions::settle(&core);
        let (notes, _) = asks(&core, due);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].text.contains("raise an ask or vault_request"));
    }
}
