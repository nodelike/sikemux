#![allow(unused_imports)]

use crate::cli::protocol::HarnessRequest;
use crate::server::connection::blocking;
use crate::server::edits::committer;
use crate::server::edits::footer::{agent, attributed, known};
use crate::server::edits::named;
use crate::server::edits::owners::{git, run, traced, Diff, FileOwners, Hunk, Owners};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_events::{commit_made, CommitMade};
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;
use crate::trailers::{self, Commit};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use crate::server::edits::commit::*;
use crate::server::edits::tests_git::git_in;
use crate::server::names::{Starting, Worker};
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::server::ServerCore;

#[test]
fn a_path_in_a_folder_of_repositories_is_found_one_level_down() {
    let folder = tempfile::tempdir().unwrap();
    let folder = sikemux_process::files::real_path(folder.path()).unwrap();
    for repo in ["api", "web"] {
        let repo = folder.join(repo);
        std::fs::create_dir_all(repo.join("lib")).unwrap();
        git_in(&repo, &["init", "-q"]);
        std::fs::write(repo.join("shared.ts"), "").unwrap();
    }
    std::fs::write(folder.join("api/lib/only.ts"), "").unwrap();
    let named = |path: &str| vec![folder.join(path).to_string_lossy().into_owned()];
    let core = Core::new(Default::default(), None).unwrap();
    let checkout_for = |named: &[String]| checkout_for(&core, "agent", &folder, named);

    let (dir, paths) = checkout_for(&named("lib/only.ts")).unwrap();
    assert_eq!(dir, folder.join("api"));
    let as_paths = |paths: &[String]| paths.iter().map(PathBuf::from).collect::<Vec<_>>();
    assert_eq!(as_paths(&paths), as_paths(&named("api/lib/only.ts")));

    let several = checkout_for(&named("shared.ts")).unwrap_err();
    assert!(
        several.contains("api") && several.contains("web"),
        "{several}"
    );

    let nowhere = checkout_for(&named("missing.ts")).unwrap_err();
    assert!(nowhere.contains("is not in a git checkout"), "{nowhere}");
}

/// A folder of two made-up repositories, `web` and `api`, each pushed to a remote of its own and
/// with a worktree beside it on a branch of its own. The agent's own checkout is web's.
struct TwoRepos {
    _home: tempfile::TempDir,
    folder: PathBuf,
    core: Arc<Core>,
}

impl TwoRepos {
    async fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let folder = sikemux_process::files::real_path(home.path()).unwrap();
        for repo in ["web", "api"] {
            let dir = folder.join(repo);
            std::fs::create_dir(&dir).unwrap();
            git_in(
                &folder,
                &["init", "-q", "--bare", "-b", "main", &format!("{repo}.git")],
            );
            git_in(&dir, &["init", "-q", "-b", "main"]);
            git_in(&dir, &["config", "user.name", "t"]);
            git_in(&dir, &["config", "user.email", "t@t"]);
            std::fs::write(dir.join("a.txt"), "one\n").unwrap();
            git_in(&dir, &["add", "a.txt"]);
            git_in(&dir, &["commit", "-qm", "start"]);
            git_in(
                &dir,
                &["remote", "add", "origin", &format!("../{repo}.git")],
            );
            git_in(&dir, &["push", "-q", "-u", "origin", "main"]);
            let tree = format!("../{repo}.worktrees/feat-{repo}");
            git_in(
                &dir,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    &format!("feat/{repo}"),
                    &tree,
                ],
            );
            let remote = folder.join(format!("{repo}.git"));
            git_in(
                &dir,
                &["remote", "set-url", "origin", &remote.to_string_lossy()],
            );
        }
        let core = Core::new(Default::default(), None).unwrap();
        let open =
            || HashSet::from(["lead", "agent", "second", "third", "stray"].map(str::to_owned));
        for agent_id in ["lead", "stray"] {
            core.names().give(
                Starting {
                    agent_id,
                    project: folder.to_string_lossy().into_owned(),
                    provider: None,
                    resume_id: None,
                },
                open(),
            );
        }
        for agent_id in ["agent", "second", "third"] {
            let worker = Worker {
                agent_id,
                lead: "lead",
                project: None,
                provider: "claude",
                session: None,
                reports: true,
                task: None,
            };
            core.names().hire(worker, open()).unwrap();
        }
        let project =
            crate::server::workspace::add_project(&core, AddProjectParams::at(folder.clone()))
                .await
                .unwrap();
        let draft = serde_json::json!({
            "id": "agent", "title": "claude", "provider": "claude",
            "project": project.id, "cwd": folder.join("web.worktrees/feat-web"),
            "permissionMode": "bypass",
            "worktree": {
                "repo": folder.join("web"), "path": folder.join("web.worktrees/feat-web"),
                "branch": "feat/web", "base": "main", "startSha": ""
            },
        });
        let draft = serde_json::from_value(draft).unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
        let lead = serde_json::json!({
            "id": "lead", "title": "claude", "provider": "claude",
            "project": project.id, "cwd": folder, "permissionMode": "bypass",
        });
        let lead = serde_json::from_value(lead).unwrap();
        core.workspaces().put_agent_draft(lead).unwrap();
        Self {
            _home: home,
            folder,
            core,
        }
    }

    async fn git_commit(&self, params: Value) -> Result<Value, String> {
        self.git_commit_by("agent", params).await
    }

    async fn git_commit_by(&self, agent: &str, params: Value) -> Result<Value, String> {
        let request = HarnessRequest {
            id: "1".into(),
            project: self.folder.to_string_lossy().into_owned(),
            agent_id: Some(agent.into()),
            method: "git.commit".into(),
            params,
        };
        call(&self.core, &request).await
    }

    fn git(&self, repo: &str, args: &[&str]) -> String {
        git_in(&self.folder.join(repo), args).trim().to_owned()
    }

    /// The checkout's path as git writes it, which on Windows has forward slashes.
    fn top(&self, repo: &str) -> String {
        self.git(repo, &["rev-parse", "--show-toplevel"])
    }

    /// `agent` commits `line` at the end of `file` in api's worktree, and the file's path.
    fn adds(&self, agent: &str, file: &str, line: &str) -> String {
        self.adds_in("api.worktrees/feat-api", agent, file, line)
    }

    /// [`Self::adds`] in the checkout at `checkout`.
    fn adds_in(&self, checkout: &str, agent: &str, file: &str, line: &str) -> String {
        let api = self.folder.join(checkout);
        let path = api.join(file);
        let was = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, format!("{was}{line}\n")).unwrap();
        let made_by = trailers::Agent {
            name: agent.into(),
            cli: "claude".into(),
            cli_version: None,
            model: None,
            sikemux: None,
            session: None,
            chat: agent.into(),
        };
        let unsigned = Commit {
            tree: "",
            parents: &[],
        };
        let footer = trailers::footer(&[made_by], &unsigned, None);
        let message = trailers::append(&format!("Add {line}"), &footer);
        git_in(&api, &["add", file]);
        let tree = git_in(&api, &["write-tree"]);
        let made = ["commit-tree", tree.trim(), "-p", "HEAD", "-m", &message];
        let made = git_in(&api, &made);
        git_in(&api, &["update-ref", "HEAD", made.trim()]);
        path.to_string_lossy().into_owned()
    }

    async fn pushes(&self, agent: &str, file: &str) -> Result<Value, String> {
        let asked = serde_json::json!({ "push": true, "paths": [file] });
        self.git_commit_by(agent, asked).await
    }
}

/// An agent whose own checkout is in one repository pushed work it had made in another, and was
/// answered `"branch": "main"` with nothing pushed and no refusal.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_that_sends_nothing_is_refused_and_one_naming_paths_goes_from_their_checkout() {
    let repos = TwoRepos::new().await;
    let file = repos.adds("agent", "new.txt", "new");

    let refused = repos.git_commit(serde_json::json!({ "push": true })).await;
    let refused = refused.unwrap_err();
    let web = repos.top("web");
    assert!(
        refused.contains("main") && refused.contains(&web),
        "{refused}"
    );

    let asked = serde_json::json!({ "push": true, "paths": [file] });
    let pushed = repos.git_commit(asked.clone()).await.unwrap();
    assert_eq!(pushed["pushed"]["branch"], "feat/api");
    assert_eq!(
        pushed["pushed"]["checkout"],
        repos.top("api.worktrees/feat-api")
    );
    assert_eq!(
        repos.git("api.git", &["rev-parse", "feat/api"]),
        repos.git("api.worktrees/feat-api", &["rev-parse", "HEAD"])
    );

    let again = repos.git_commit(asked).await.unwrap_err();
    assert!(again.contains("feat/api"), "{again}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_and_land_act_on_the_checkout_of_the_paths_or_refuse() {
    let repos = TwoRepos::new().await;
    let file = repos.adds("agent", "new.txt", "new");
    for repo in ["web", "api"] {
        let dir = repos.folder.join(repo);
        std::fs::write(dir.join("later.txt"), "later\n").unwrap();
        git_in(&dir, &["add", "later.txt"]);
        git_in(&dir, &["commit", "-qm", "later"]);
    }
    let web_was = repos.git("web.worktrees/feat-web", &["rev-parse", "HEAD"]);

    let asked = serde_json::json!({ "sync": true, "paths": [file] });
    let synced = repos.git_commit(asked).await.unwrap();
    let api = repos.top("api.worktrees/feat-api");
    assert_eq!(synced["synced"]["checkout"], api);
    assert!(Path::new(&api).join("later.txt").exists());
    assert_eq!(
        repos.git("web.worktrees/feat-web", &["rev-parse", "HEAD"]),
        web_was
    );

    let asked = serde_json::json!({ "land": true, "paths": [file] });
    let refused = repos.git_commit(asked).await.unwrap_err();
    let web = repos.top("web.worktrees/feat-web");
    for named in [&api, &web] {
        assert!(refused.contains(named), "{refused}");
    }
}

/// Three agents' commits lay interleaved on a branch the remote lacked, so each one's push was
/// told to ask the others to go first.
#[tokio::test(flavor = "multi_thread")]
async fn interleaved_commits_go_whole_with_the_lead_every_refusal_names() {
    let repos = TwoRepos::new().await;
    let authors = ["agent", "second", "third"];
    let mut file = String::new();
    for line in ["one", "two"] {
        for author in authors {
            let line = format!("{author} {line}");
            file = repos.adds(author, "shared.txt", &line);
        }
    }
    let api = repos.top("api.worktrees/feat-api");
    for author in authors {
        let refused = repos.pushes(author, &file).await.unwrap_err();
        assert!(refused.contains("(lead)"), "{refused}");
        assert!(refused.contains(&api), "{refused}");
        assert!(!refused.contains("Ask them"), "{refused}");
    }
    let above = repos.pushes("second", &file).await.unwrap_err();
    assert!(!above.contains("Add third two"), "{above}");

    let pushed = repos.pushes("lead", &file).await.unwrap();
    assert_eq!(pushed["pushed"]["pushed"].as_array().unwrap().len(), 6);
    assert_eq!(
        repos.git("api.git", &["rev-parse", "feat/api"]),
        repos.git("api.worktrees/feat-api", &["rev-parse", "HEAD"])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_stuck_on_commits_no_lead_shares_names_the_person() {
    let repos = TwoRepos::new().await;
    repos.adds("stray", "shared.txt", "stray");
    let file = repos.adds("agent", "shared.txt", "agent");
    let refused = repos.pushes("agent", &file).await.unwrap_err();
    assert!(refused.contains("the person"), "{refused}");
    assert!(!refused.contains("(lead)"), "{refused}");
}

/// A worker's push from the project's own checkout sent another agent's unchecked commits there
/// with its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_from_the_projects_checkout_refuses_other_agents_commits() {
    let repos = TwoRepos::new().await;
    let was = repos.git("api.git", &["rev-parse", "main"]);
    repos.adds_in("api", "stray", "theirs.txt", "theirs");
    let file = repos.adds_in("api", "agent", "mine.txt", "mine");

    let refused = repos.pushes("agent", &file).await.unwrap_err();
    assert!(refused.contains("Nothing was pushed"), "{refused}");
    assert!(refused.contains("Add theirs (stray)"), "{refused}");
    assert!(!refused.contains("Add mine"), "{refused}");
    assert_eq!(repos.git("api.git", &["rev-parse", "main"]), was);
}

/// A push asked for while another agent's ran from the same checkout was answered with that
/// one's outcome, which counted its commits as another agent's and sent none of them.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_push_asked_for_during_another_agents_sends_its_own_commits_after() {
    use std::os::unix::fs::PermissionsExt;
    let repos = TwoRepos::new().await;
    let go = repos.folder.join("go");
    let started = repos.folder.join("started");
    let hook = repos.folder.join("api/.git/hooks/pre-push");
    let script = format!(
        "#!/bin/sh\ntouch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\n",
        started.display(),
        go.display()
    );
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let first = repos.adds("agent", "first.txt", "first");
    let second = repos.adds("second", "second.txt", "second");

    let wait_for = |what: &'static str, met: Box<dyn Fn() -> bool>| {
        for _ in 0..400 {
            if met() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{what}");
    };
    let joined = async {
        tokio::task::block_in_place(|| {
            let started = started.clone();
            wait_for("the first push runs", Box::new(move || started.exists()));
        });
        let joined = repos.pushes("second", &second).await;
        std::fs::write(&go, "").unwrap();
        joined
    };
    let (pushed, joined) = tokio::join!(repos.pushes("agent", &first), joined);
    assert_eq!(
        pushed.unwrap()["pushed"]["pushed"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(joined.unwrap()["stillPushing"].is_string());
    let remote = repos.folder.join("api.git");
    tokio::task::block_in_place(|| {
        let sent =
            move || git_in(&remote, &["log", "--format=%s", "feat/api"]).contains("Add second");
        wait_for("the second agent's commit goes", Box::new(sent));
    });
}

/// @Akaza edited StoryDeckHero.kt with both Edit/Write and a Bash/python command in an isolated
/// own worktree; git_commit left the Bash hunk behind as "no agent", forcing a second commit.
#[tokio::test(flavor = "multi_thread")]
async fn an_isolated_own_worktree_commits_unattributed_bash_hunks_without_paths() {
    let repos = TwoRepos::new().await;
    let tree = repos.folder.join("web.worktrees/feat-web");
    let hero = tree.join("StoryDeckHero.kt");
    let base = "fun top() = 1\n\n\nfun bottom() = 2\n";
    std::fs::write(&hero, base).unwrap();
    std::fs::write(tree.join("old.txt"), "remove me\n").unwrap();
    git_in(&tree, &["add", "StoryDeckHero.kt", "old.txt"]);
    git_in(&tree, &["commit", "-qm", "seed hero"]);

    let after_edit = "fun top() = 10\n\n\nfun bottom() = 2\n";
    std::fs::write(&hero, after_edit).unwrap();
    repos
        .core
        .edits()
        .record_formatted(&repos.core, &tree, "agent", &hero, base, after_edit);

    let after_bash = "fun top() = 10\n\n\nfun bottom() = 20\n";
    std::fs::write(&hero, after_bash).unwrap();
    std::fs::write(tree.join("Generated.kt"), "val generated = true\n").unwrap();
    std::fs::remove_file(tree.join("old.txt")).unwrap();

    let committed = repos
        .git_commit(serde_json::json!({ "message": "fix story deck hero" }))
        .await
        .unwrap();
    assert_eq!(committed["left"].as_array().unwrap().len(), 0);
    assert_eq!(git_in(&tree, &["status", "--porcelain"]), "");
    assert_eq!(
        git_in(&tree, &["show", "HEAD:StoryDeckHero.kt"]),
        after_bash.trim_end()
    );
    assert_eq!(
        git_in(&tree, &["show", "HEAD:Generated.kt"]),
        "val generated = true"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_checkout_still_leaves_unattributed_hunks_and_protects_other_agents() {
    let repos = TwoRepos::new().await;
    let web = repos.folder.join("web");
    let hero = web.join("StoryDeckHero.kt");
    let base = "fun a() = 1\n\n\nfun b() = 2\n\n\nfun c() = 3\n";
    std::fs::write(&hero, base).unwrap();
    git_in(&web, &["add", "StoryDeckHero.kt"]);
    git_in(&web, &["commit", "-qm", "seed shared hero"]);

    let project = repos.core.workspaces().view().projects[0].id.clone();
    let lead_in_web = serde_json::json!({
        "id": "lead-web", "title": "claude", "provider": "claude",
        "project": project, "cwd": web, "permissionMode": "bypass",
    });
    repos
        .core
        .workspaces()
        .put_agent_draft(serde_json::from_value(lead_in_web).unwrap())
        .unwrap();
    let open = HashSet::from(["lead-web".to_owned(), "stray".to_owned()]);
    for id in ["lead-web", "stray"] {
        repos.core.names().give(
            Starting {
                agent_id: id,
                project: repos.folder.to_string_lossy().into_owned(),
                provider: None,
                resume_id: None,
            },
            open.clone(),
        );
    }

    let step1 = "fun a() = 10\n\n\nfun b() = 2\n\n\nfun c() = 3\n";
    std::fs::write(&hero, step1).unwrap();
    repos
        .core
        .edits()
        .record_formatted(&repos.core, &web, "lead-web", &hero, base, step1);

    let step2 = "fun a() = 10\n\n\nfun b() = 2\n\n\nfun c() = 30\n";
    std::fs::write(&hero, step2).unwrap();
    repos
        .core
        .edits()
        .record_formatted(&repos.core, &web, "stray", &hero, step1, step2);

    let step3 = "fun a() = 10\n\n\nfun b() = 20\n\n\nfun c() = 30\n";
    std::fs::write(&hero, step3).unwrap();

    let committed = repos
        .git_commit_by(
            "lead-web",
            serde_json::json!({ "message": "lead hunk only" }),
        )
        .await
        .unwrap();
    let head = git_in(&web, &["show", "HEAD:StoryDeckHero.kt"]);
    assert!(head.contains("fun a() = 10"), "{head}");
    assert!(head.contains("fun b() = 2\n"), "{head}");
    assert!(head.contains("fun c() = 3"), "{head}");
    assert!(!head.contains("fun b() = 20"), "{head}");
    assert!(!head.contains("fun c() = 30"), "{head}");
    let left = committed["left"].as_array().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["path"], "StoryDeckHero.kt");
}

/// stray changes main.go, which is committed when `committed`, then a change no tool reported
/// loses the record's place in the file before lead-web replaces two old lines beside it. What
/// lead-web's commit of main.go answered, and main.go as committed.
async fn lead_commits_beside_a_lost_place(committed: bool) -> (Result<Value, String>, String) {
    let repos = TwoRepos::new().await;
    let web = repos.folder.join("web");
    let main = web.join("main.go");
    let base = "a\nb\nold1\nold2\nc\n";
    std::fs::write(&main, base).unwrap();
    git_in(&web, &["add", "main.go"]);
    git_in(&web, &["commit", "-qm", "seed main"]);

    let project = repos.core.workspaces().view().projects[0].id.clone();
    for id in ["lead-web", "stray"] {
        let in_web = serde_json::json!({
            "id": id, "title": "claude", "provider": "claude",
            "project": project, "cwd": web, "permissionMode": "bypass",
        });
        repos
            .core
            .workspaces()
            .put_agent_draft(serde_json::from_value(in_web).unwrap())
            .unwrap();
    }
    let open = HashSet::from(["lead-web".to_owned(), "stray".to_owned()]);
    for id in ["lead-web", "stray"] {
        repos.core.names().give(
            Starting {
                agent_id: id,
                project: repos.folder.to_string_lossy().into_owned(),
                provider: None,
                resume_id: None,
            },
            open.clone(),
        );
    }

    let stray_done = "A\nb\nold1\nold2\nc\n";
    std::fs::write(&main, stray_done).unwrap();
    repos
        .core
        .edits()
        .record_formatted(&repos.core, &web, "stray", &main, base, stray_done);
    if committed {
        let later = format!("{} +0000", sikemux_process::clock::epoch_ms() / 1000 + 60);
        let made = sikemux_process::user_environment::command("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["commit", "-qam", "stray's change"])
            .env("GIT_COMMITTER_DATE", later)
            .current_dir(&web)
            .status()
            .unwrap();
        assert!(made.success());
    }

    let unrecorded = "A\nb\nnote\nold1\nold2\nc\n";
    std::fs::write(&main, unrecorded).unwrap();
    let lead_done = "A\nb\nnote\nnew\nc\n";
    std::fs::write(&main, lead_done).unwrap();
    repos.core.edits().record_formatted(
        &repos.core,
        &web,
        "lead-web",
        &main,
        unrecorded,
        lead_done,
    );

    let answer = repos
        .git_commit_by(
            "lead-web",
            serde_json::json!({ "message": "lead's hunk", "paths": ["main.go"] }),
        )
        .await;
    (answer, git_in(&web, &["show", "HEAD:main.go"]))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_whose_lines_were_committed_does_not_hold_back_a_hunk_it_never_touched() {
    let (answer, head) = lead_commits_beside_a_lost_place(true).await;
    answer.unwrap();
    assert_eq!(head, "A\nb\nnote\nnew\nc");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_whose_lines_are_uncommitted_still_holds_back_a_hunk_it_may_be_in() {
    let (answer, head) = lead_commits_beside_a_lost_place(false).await;
    assert!(
        answer.as_ref().is_err_and(|why| why.contains("(stray)")),
        "{answer:?}"
    );
    assert_eq!(head, "a\nb\nold1\nold2\nc");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_own_worktree_shared_with_a_helper_does_not_auto_take_unattributed_hunks() {
    let repos = TwoRepos::new().await;
    let tree = repos.folder.join("web.worktrees/feat-web");
    let project = repos.core.workspaces().view().projects[0].id.clone();
    let helper = serde_json::json!({
        "id": "second", "title": "claude", "provider": "claude",
        "project": project, "cwd": tree, "permissionMode": "bypass",
    });
    repos
        .core
        .workspaces()
        .put_agent_draft(serde_json::from_value(helper).unwrap())
        .unwrap();

    let hero = tree.join("StoryDeckHero.kt");
    let base = "fun top() = 1\n\n\nfun bottom() = 2\n";
    std::fs::write(&hero, base).unwrap();
    git_in(&tree, &["add", "StoryDeckHero.kt"]);
    git_in(&tree, &["commit", "-qm", "seed hero"]);

    let after_edit = "fun top() = 10\n\n\nfun bottom() = 2\n";
    std::fs::write(&hero, after_edit).unwrap();
    repos
        .core
        .edits()
        .record_formatted(&repos.core, &tree, "agent", &hero, base, after_edit);

    let after_unowned = "fun top() = 10\n\n\nfun bottom() = 20\n";
    std::fs::write(&hero, after_unowned).unwrap();

    let committed = repos
        .git_commit(serde_json::json!({ "message": "agent hunk only" }))
        .await
        .unwrap();
    let head = git_in(&tree, &["show", "HEAD:StoryDeckHero.kt"]);
    assert!(head.contains("fun top() = 10"), "{head}");
    assert!(head.contains("fun bottom() = 2"), "{head}");
    assert!(!head.contains("fun bottom() = 20"), "{head}");
    let left = committed["left"].as_array().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["by"], serde_json::json!(["no agent"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watched_shared_checkout_flushes_the_callers_bash_edit_before_grace() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let repo = sikemux_process::files::real_path(home.path()).unwrap();
    git_in(&repo, &["init", "-q", "-b", "main"]);
    git_in(&repo, &["config", "user.name", "t"]);
    git_in(&repo, &["config", "user.email", "t@t"]);
    let hero = repo.join("StoryDeckHero.kt");
    let other = repo.join("UntouchedByBash.kt");
    let base = "fun top() = 1\n\n\nfun bottom() = 2\n";
    std::fs::write(&hero, base).unwrap();
    std::fs::write(&other, "val x = 1\n").unwrap();
    git_in(&repo, &["add", "."]);
    git_in(&repo, &["commit", "-qm", "seed"]);

    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project = crate::server::workspace::add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let writer = serde_json::json!({
        "id": "writer", "title": "claude", "provider": "claude",
        "project": project.id, "cwd": repo, "permissionMode": "bypass",
    });
    core.workspaces()
        .put_agent_draft(serde_json::from_value(writer).unwrap())
        .unwrap();
    core.names().give(
        Starting {
            agent_id: "writer",
            project: repo.to_string_lossy().into_owned(),
            provider: Some("claude"),
            resume_id: None,
        },
        HashSet::from(["writer".to_owned()]),
    );

    std::fs::write(&other, "val x = 999\n").unwrap();
    std::thread::sleep(Duration::from_millis(5));
    core.edits().working("writer");
    core.edits().flush_for(&repo, "writer", Vec::new());

    let after_edit = "fun top() = 10\n\n\nfun bottom() = 2\n";
    std::fs::write(&hero, after_edit).unwrap();
    core.edits()
        .record_formatted(&core, &repo, "writer", &hero, base, after_edit);

    let start = serde_json::json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "bash-1",
        "kind": "execute",
        "status": "in_progress",
        "rawInput": { "command": "python3 -c 'edit StoryDeckHero.kt'" }
    });
    core.collisions().saw("writer", &repo, &start);
    core.edits().command_began("writer");
    let after_bash = "fun top() = 10\n\n\nfun bottom() = 20\n";
    std::fs::write(&hero, after_bash).unwrap();
    let end = serde_json::json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "bash-1",
        "kind": "execute",
        "status": "completed",
        "rawInput": { "command": "python3 -c 'edit StoryDeckHero.kt'" }
    });
    core.collisions().saw("writer", &repo, &end);

    let request = HarnessRequest {
        id: "1".into(),
        project: repo.to_string_lossy().into_owned(),
        agent_id: Some("writer".into()),
        method: "git.commit".into(),
        params: serde_json::json!({ "message": "commit edit and bash hunk together" }),
    };
    let committed = call(&core, &request).await.unwrap();
    assert_eq!(
        git_in(&repo, &["show", "HEAD:StoryDeckHero.kt"]),
        after_bash.trim_end()
    );
    assert_eq!(
        git_in(&repo, &["show", "HEAD:UntouchedByBash.kt"]),
        "val x = 1"
    );
    let left = committed["left"].as_array().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["path"], "UntouchedByBash.kt");
}

/// @Ashiro worked in child-repo worktree `acme-web.worktrees/story-in-input` under a
/// non-git polyrepo parent while its session cwd briefly moved to non-git
/// `notes/ads-studio/story-in-input`: `git_commit` with `paths` fell back to snapshotting the
/// large non-git folder ("folder exceeds 512 MB") instead of resolving the git worktree.
#[tokio::test(flavor = "multi_thread")]
async fn child_worktree_with_moved_non_git_cwd_commits_paths_without_snapshotting_large_folder() {
    let repos = TwoRepos::new().await;
    let tree = repos.folder.join("web.worktrees/feat-web");
    let ads_rel =
        "app/(app-v2)/v2/w/[workspaceSlug]/studio/ads/_components/input/AdsMessageSection.tsx";
    let test_rel = "__tests__/ads-edit-in-chat.test.tsx";
    for root in [repos.folder.join("web"), tree.clone()] {
        let ads = root.join(ads_rel);
        std::fs::create_dir_all(ads.parent().unwrap()).unwrap();
        std::fs::write(&ads, "export const Ads = () => 1;\n").unwrap();
        git_in(&root, &["add", ads_rel]);
        git_in(&root, &["commit", "-qm", "seed ads"]);
    }

    let notes = repos.folder.join("notes/ads-studio/story-in-input");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::File::create(notes.join("render.mov"))
        .unwrap()
        .set_len(512 * 1024 * 1024 + 1)
        .unwrap();
    repos
        .core
        .workspaces()
        .edit_agent("agent", |agent| agent.cwd = notes.clone())
        .unwrap();

    let ads = tree.join(ads_rel);
    let test_file = tree.join(test_rel);
    std::fs::create_dir_all(test_file.parent().unwrap()).unwrap();
    std::fs::write(&ads, "export const Ads = () => 2;\n").unwrap();
    std::fs::write(&test_file, "test('ads', () => {});\n").unwrap();

    let request = HarnessRequest {
        id: "1".into(),
        project: notes.to_string_lossy().into_owned(),
        agent_id: Some("agent".into()),
        method: "git.commit".into(),
        params: serde_json::json!({
            "message": "edit ads in chat",
            "paths": [test_rel, ads_rel],
        }),
    };
    let committed = call(&repos.core, &request).await.unwrap();
    assert!(committed.get("commit").is_some(), "{committed}");
    assert_eq!(git_in(&tree, &["status", "--porcelain"]), "");
    assert_eq!(
        git_in(&tree, &["show", &format!("HEAD:{ads_rel}")]),
        "export const Ads = () => 2;"
    );
    assert_eq!(
        git_in(&tree, &["show", &format!("HEAD:{test_rel}")]),
        "test('ads', () => {});"
    );

    let missing = repos
        .git_commit(serde_json::json!({
            "message": "missing",
            "paths": ["does-not-exist.tsx"],
        }))
        .await
        .unwrap_err();
    assert!(
        !missing.contains("512 MB") && !missing.contains("snapshot"),
        "{missing}"
    );
}

/// @Ashiro edited files via Bash/python in an isolated child-repo worktree after its cwd visited a
/// non-git folder: `git_commit` without `paths` must resolve the worktree and attribute those
/// changes to the agent rather than reporting "no agent".
#[tokio::test(flavor = "multi_thread")]
async fn child_worktree_with_moved_non_git_cwd_attributes_bash_edits_without_paths() {
    let repos = TwoRepos::new().await;
    let tree = repos.folder.join("web.worktrees/feat-web");
    let ads_rel =
        "app/(app-v2)/v2/w/[workspaceSlug]/studio/ads/_components/input/AdsMessageSection.tsx";
    let test_rel = "__tests__/ads-edit-in-chat.test.tsx";
    let ads = tree.join(ads_rel);
    std::fs::create_dir_all(ads.parent().unwrap()).unwrap();
    std::fs::write(&ads, "export const Ads = () => 1;\n").unwrap();
    git_in(&tree, &["add", ads_rel]);
    git_in(&tree, &["commit", "-qm", "seed ads"]);

    let notes = repos.folder.join("notes/ads-studio/story-in-input");
    std::fs::create_dir_all(&notes).unwrap();
    repos
        .core
        .workspaces()
        .edit_agent("agent", |agent| agent.cwd = notes.clone())
        .unwrap();

    repos.core.edits().working("agent");
    assert_eq!(
        repos.core.edits().checkout_of(&repos.core, "agent"),
        Some(tree.clone())
    );

    let test_file = tree.join(test_rel);
    std::fs::create_dir_all(test_file.parent().unwrap()).unwrap();
    std::fs::write(&ads, "export const Ads = () => 2;\n").unwrap();
    std::fs::write(&test_file, "test('ads', () => {});\n").unwrap();

    let committed = repos
        .git_commit(serde_json::json!({ "message": "commit bash edits in worktree" }))
        .await
        .unwrap();
    assert_eq!(committed["left"].as_array().unwrap().len(), 0);
    assert_eq!(git_in(&tree, &["status", "--porcelain"]), "");
    assert_eq!(
        git_in(&tree, &["show", &format!("HEAD:{ads_rel}")]),
        "export const Ads = () => 2;"
    );
    assert_eq!(
        git_in(&tree, &["show", &format!("HEAD:{test_rel}")]),
        "test('ads', () => {});"
    );
}

/// Even when an agent in a non-git polyrepo has no recorded `worktree` and its cwd moved into a
/// large non-git subfolder, `git_commit` with `paths` resolves the dirty child-repo worktree
/// without snapshotting, and `git_commit` without `paths` flushes and attributes its own Bash
/// edits in that worktree while still leaving unrelated unattributed files untouched.
#[tokio::test(flavor = "multi_thread")]
async fn polyrepo_agent_without_worktree_record_commits_and_attributes_child_worktree_bash_edits() {
    let repos = TwoRepos::new().await;
    let tree = repos.folder.join("web.worktrees/feat-web");
    let ads_rel =
        "app/(app-v2)/v2/w/[workspaceSlug]/studio/ads/_components/input/AdsMessageSection.tsx";
    let test_rel = "__tests__/ads-edit-in-chat.test.tsx";
    let untouched_rel = "Untouched.tsx";
    for root in [repos.folder.join("web"), tree.clone()] {
        let ads = root.join(ads_rel);
        std::fs::create_dir_all(ads.parent().unwrap()).unwrap();
        std::fs::write(&ads, "export const Ads = () => 1;\n").unwrap();
        std::fs::write(root.join(untouched_rel), "export const X = 1;\n").unwrap();
        git_in(&root, &["add", ads_rel, untouched_rel]);
        git_in(&root, &["commit", "-qm", "seed ads"]);
    }

    let notes = repos.folder.join("notes/ads-studio/story-in-input");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::File::create(notes.join("render.mov"))
        .unwrap()
        .set_len(512 * 1024 * 1024 + 1)
        .unwrap();
    repos
        .core
        .workspaces()
        .edit_agent("lead", |agent| agent.cwd = notes.clone())
        .unwrap();

    let ads = tree.join(ads_rel);
    let test_file = tree.join(test_rel);
    std::fs::create_dir_all(test_file.parent().unwrap()).unwrap();
    std::fs::write(&ads, "export const Ads = () => 2;\n").unwrap();
    std::fs::write(&test_file, "test('ads', () => {});\n").unwrap();

    let with_paths = repos
        .git_commit_by(
            "lead",
            serde_json::json!({
                "message": "commit worktree paths from polyrepo subfolder",
                "paths": [test_rel, ads_rel],
            }),
        )
        .await
        .unwrap();
    assert!(with_paths.get("commit").is_some(), "{with_paths}");
    assert_eq!(git_in(&tree, &["status", "--porcelain"]), "");

    std::fs::write(tree.join(untouched_rel), "export const X = 999;\n").unwrap();
    std::thread::sleep(Duration::from_millis(5));

    let after_edit = "export const Ads = () => 3;\n";
    std::fs::write(&ads, after_edit).unwrap();
    repos.core.edits().record_formatted(
        &repos.core,
        &tree,
        "lead",
        &ads,
        "export const Ads = () => 2;\n",
        after_edit,
    );

    let start = serde_json::json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "bash-poly-1",
        "kind": "execute",
        "status": "in_progress",
        "rawInput": { "command": "python3 -c 'edit ads-edit-in-chat.test.tsx'" }
    });
    repos.core.collisions().saw("lead", &notes, &start);
    std::fs::write(&test_file, "test('ads v2', () => {});\n").unwrap();
    let end = serde_json::json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "bash-poly-1",
        "kind": "execute",
        "status": "completed",
        "rawInput": { "command": "python3 -c 'edit ads-edit-in-chat.test.tsx'" }
    });
    repos.core.collisions().saw("lead", &notes, &end);

    let without_paths = repos
        .git_commit_by(
            "lead",
            serde_json::json!({ "message": "commit edit and bash file in child worktree" }),
        )
        .await
        .unwrap();
    assert_eq!(
        git_in(&tree, &["show", &format!("HEAD:{ads_rel}")]),
        "export const Ads = () => 3;"
    );
    assert_eq!(
        git_in(&tree, &["show", &format!("HEAD:{test_rel}")]),
        "test('ads v2', () => {});"
    );
    assert_eq!(
        git_in(&tree, &["show", &format!("HEAD:{untouched_rel}")]),
        "export const X = 1;"
    );
    let left = without_paths["left"].as_array().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["path"], untouched_rel);
}

#[tokio::test(flavor = "multi_thread")]
async fn trailers_stay_out_of_external_repos_respect_opt_out_and_preserve_dco_order() {
    use crate::server::chat::Origin;
    use crate::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

    let repos = TwoRepos::new().await;
    let wt = repos.folder.join("web.worktrees/feat-web");
    let _chat = repos
        .core
        .chats()
        .insert(
            &repos.core,
            ChatLaunch {
                agent_id: "agent".into(),
                provider: "claude".into(),
                cwd: wt.clone(),
                program: "/bin/false".into(),
                args: Vec::new(),
                env: Default::default(),
                mcp_servers: Vec::new(),
                resume_id: None,
                permission_mode: PermissionMode::Bypass,
                model: None,
                model_provider: None,
                effort: None,
                account: None,
                fallbacks: Vec::new(),
            },
            Origin::default(),
            None,
        )
        .unwrap();
    let external_dir = tempfile::tempdir().unwrap();
    let external = sikemux_process::files::real_path(external_dir.path()).unwrap();
    git_in(&external, &["init", "-q", "-b", "main"]);
    git_in(&external, &["config", "user.name", "Test"]);
    git_in(&external, &["config", "user.email", "test@example.com"]);
    std::fs::write(external.join("README.md"), "upstream\n").unwrap();
    git_in(&external, &["add", "README.md"]);
    git_in(&external, &["commit", "-qm", "initial"]);

    // 1. External repo outside project root: neither hook RPC nor git_commit injects trailers.
    let wt_file = wt.join("dco.txt");
    std::fs::write(&wt_file, "change\n").unwrap();
    repos
        .core
        .edits()
        .record_formatted(&repos.core, &wt, "agent", &wt_file, "", "change\n");

    let ext_file = external.join("fix.txt");
    std::fs::write(&ext_file, "patch\n").unwrap();
    repos
        .core
        .edits()
        .record_formatted(&repos.core, &external, "agent", &ext_file, "", "patch\n");
    git_in(&external, &["add", "fix.txt"]);
    let footer_req = HarnessRequest {
        id: "1".into(),
        project: external.to_string_lossy().into_owned(),
        agent_id: Some("agent".into()),
        method: "git.footer".into(),
        params: serde_json::json!({}),
    };
    let ext_answer = crate::server::edits::footer::call(&repos.core, &footer_req, None)
        .await
        .unwrap();
    assert_eq!(ext_answer["footer"], serde_json::json!([]));
    assert!(ext_answer["note"].is_null());

    let ext_committed = repos
        .git_commit(serde_json::json!({
            "message": "Upstream fix\n\nSigned-off-by: Test <test@example.com>",
            "paths": [ext_file.to_string_lossy()],
        }))
        .await
        .unwrap();
    let ext_sha = ext_committed["commit"].as_str().unwrap();
    let ext_msg = git_in(&external, &["log", "-1", "--format=%B", ext_sha]);
    assert!(
        !ext_msg.contains("Agent:") && !ext_msg.contains("Agent-Signature:"),
        "external commit must not contain agent trailers: {ext_msg}"
    );
    assert!(
        git(
            &external,
            &["notes", "--ref=refs/notes/committers", "show", ext_sha]
        )
        .is_err(),
        "external repo must not receive sikemux notes"
    );

    // 2. Project worktree commit with Signed-off-by: trailers ARE added BEFORE Signed-off-by.
    let wt_footer_req = HarnessRequest {
        id: "2".into(),
        project: wt.to_string_lossy().into_owned(),
        agent_id: Some("agent".into()),
        method: "git.footer".into(),
        params: serde_json::json!({}),
    };
    let wt_answer = crate::server::edits::footer::call(&repos.core, &wt_footer_req, None)
        .await
        .unwrap();
    assert!(
        wt_answer["footer"]
            .as_array()
            .is_some_and(|lines| lines.iter().any(|line| line
                .as_str()
                .is_some_and(|text| text.starts_with("Agent: ")))),
        "project worktree footer RPC must include Agent trailer: {wt_answer}"
    );

    let dco_committed = repos
        .git_commit(serde_json::json!({
            "message": "Internal fix\n\nSigned-off-by: Test <test@example.com>",
            "paths": [wt_file.to_string_lossy()],
        }))
        .await
        .unwrap();
    let dco_sha = dco_committed["commit"].as_str().unwrap();
    let dco_msg = git_in(&wt, &["log", "-1", "--format=%B", dco_sha]);
    let trailer_block = dco_msg.trim_end().rsplit("\n\n").next().unwrap();
    let trailer_lines: Vec<&str> = trailer_block.lines().collect();
    assert!(
        trailer_lines.iter().any(|line| line.starts_with("Agent: ")),
        "project worktree commit must include Agent trailer: {dco_msg}"
    );
    assert_eq!(
        trailer_lines.last().copied(),
        Some("Signed-off-by: Test <test@example.com>"),
        "Signed-off-by must remain the final trailer: {dco_msg}"
    );

    // 3. Project repo with git config --bool sikemux.trailers false: NO Agent trailers added.
    git_in(&wt, &["config", "--bool", "sikemux.trailers", "false"]);
    let opt_out_file = wt.join("opt_out.txt");
    std::fs::write(&opt_out_file, "quiet\n").unwrap();
    repos
        .core
        .edits()
        .record_formatted(&repos.core, &wt, "agent", &opt_out_file, "", "quiet\n");
    let opt_out_committed = repos
        .git_commit(serde_json::json!({
            "message": "Opt out commit",
            "paths": [opt_out_file.to_string_lossy()],
        }))
        .await
        .unwrap();
    let opt_out_sha = opt_out_committed["commit"].as_str().unwrap();
    let opt_out_msg = git_in(&wt, &["log", "-1", "--format=%B", opt_out_sha]);
    assert!(
        !opt_out_msg.contains("Agent:") && !opt_out_msg.contains("Agent-Signature:"),
        "sikemux.trailers=false must omit agent trailers: {opt_out_msg}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn isolated_own_worktree_commits_shell_edits_first_try_while_shared_checkout_refuses_unowned()
{
    let repos = TwoRepos::new().await;
    let tree = repos.folder.join("web.worktrees/feat-web");
    let main_repo = repos.folder.join("web");
    let project_id = repos.core.workspaces().agent("agent").unwrap().project;

    // An asleep prior agent pointing at the same worktree must not block the sole active owner.
    let asleep_draft = serde_json::json!({
        "id": "asleep-prev", "title": "claude", "provider": "claude",
        "project": project_id, "cwd": tree, "asleep": true,
        "permissionMode": "bypass",
        "worktree": {
            "repo": main_repo, "path": tree,
            "branch": "feat/web", "base": "main", "startSha": ""
        },
    });
    repos
        .core
        .workspaces()
        .put_agent_draft(serde_json::from_value(asleep_draft).unwrap())
        .unwrap();

    // Pure shell/generator edits in the isolated worktree (no edit_file/write_file records).
    std::fs::write(tree.join("a.txt"), "one\nfrom-shell\n").unwrap();
    std::fs::write(tree.join("generated.rs"), "pub const GEN: u32 = 42;\n").unwrap();
    std::fs::write(tree.join("empty.rs"), "").unwrap();

    let (traced_owners, _) =
        crate::server::edits::owners::traced_for_commit(&repos.core, &tree, "agent").unwrap();
    assert!(
        traced_owners
            .authors
            .iter()
            .any(|author| author.agent_id == "agent"),
        "sole worktree owner must be attributed in traced_for_commit: {:?}",
        traced_owners.authors
    );
    assert!(
        traced_owners.files.iter().any(|f| f.path == "a.txt")
            && traced_owners.files.iter().any(|f| f.path == "generated.rs"),
        "changed and untracked shell files must be attributed in traced_for_commit: {:?}",
        traced_owners
            .files
            .iter()
            .map(|f| &f.path)
            .collect::<Vec<_>>()
    );

    let committed = repos
        .git_commit(serde_json::json!({ "message": "commit isolated shell edits" }))
        .await
        .unwrap();
    assert!(committed.get("commit").is_some(), "{committed}");
    assert_eq!(committed["left"].as_array().unwrap().len(), 0);
    assert_eq!(git_in(&tree, &["status", "--porcelain"]), "");
    assert_eq!(git_in(&tree, &["show", "HEAD:a.txt"]), "one\nfrom-shell");
    assert_eq!(
        git_in(&tree, &["show", "HEAD:generated.rs"]),
        "pub const GEN: u32 = 42;"
    );
    assert_eq!(git_in(&tree, &["show", "HEAD:empty.rs"]), "");

    // A shared main checkout still refuses unowned shell edits.
    let shared_main_agent = serde_json::json!({
        "id": "main-worker", "title": "claude", "provider": "claude",
        "project": project_id, "cwd": main_repo, "permissionMode": "bypass",
    });
    repos
        .core
        .workspaces()
        .put_agent_draft(serde_json::from_value(shared_main_agent).unwrap())
        .unwrap();
    std::fs::write(main_repo.join("a.txt"), "one\nunowned-main\n").unwrap();
    let refused_main = repos
        .git_commit_by(
            "main-worker",
            serde_json::json!({ "message": "should refuse unowned in main" }),
        )
        .await
        .unwrap_err();
    assert!(
        refused_main.contains("None of the uncommitted lines here are yours"),
        "{refused_main}"
    );

    // Adding a second active agent to the worktree turns it into a shared checkout and refuses unowned edits.
    let second_active = serde_json::json!({
        "id": "co-worker", "title": "claude", "provider": "claude",
        "project": project_id, "cwd": tree, "permissionMode": "bypass",
    });
    repos
        .core
        .workspaces()
        .put_agent_draft(serde_json::from_value(second_active).unwrap())
        .unwrap();
    std::fs::write(tree.join("shared_unowned.txt"), "ambiguous\n").unwrap();
    let refused_shared_wt = repos
        .git_commit(serde_json::json!({ "message": "should refuse in shared worktree" }))
        .await
        .unwrap_err();
    assert!(
        refused_shared_wt.contains("None of the uncommitted lines here are yours"),
        "{refused_shared_wt}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn explicit_deleted_path_resolves_to_itself_before_suffix_match() {
    let repos = TwoRepos::new().await;
    let tree = repos.folder.join("web.worktrees/feat-web");
    let main_repo = repos.folder.join("web");

    for root in [&main_repo, &tree] {
        let orig = root.join("a/file.ts");
        std::fs::create_dir_all(orig.parent().unwrap()).unwrap();
        std::fs::write(&orig, "export const a = 1;\n").unwrap();
        git_in(root, &["add", "a/file.ts"]);
        git_in(root, &["commit", "-qm", "add a/file.ts"]);
    }

    let moved = tree.join("sub/a/file.ts");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::write(&moved, "export const a = 1;\n").unwrap();
    repos.core.edits().record_formatted(
        &repos.core,
        &tree,
        "agent",
        &moved,
        "",
        "export const a = 1;\n",
    );
    let committed_move = repos
        .git_commit(serde_json::json!({
            "message": "add sub/a/file.ts",
            "paths": ["sub/a/file.ts"],
        }))
        .await
        .unwrap();
    assert!(committed_move.get("commit").is_some(), "{committed_move}");
    assert_eq!(git_in(&tree, &["status", "--porcelain"]), "");

    std::fs::remove_file(tree.join("a/file.ts")).unwrap();
    std::fs::remove_dir(tree.join("a")).unwrap();

    let committed = repos
        .git_commit(serde_json::json!({
            "message": "remove old a/file.ts",
            "paths": ["a/file.ts"],
        }))
        .await
        .unwrap();
    let files = committed["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{committed}");
    assert_eq!(files[0]["path"], "a/file.ts");
    assert_eq!(git_in(&tree, &["status", "--porcelain"]), "");
    assert!(run(&tree, &["cat-file", "-e", "HEAD:a/file.ts"], None, None).is_err());
    assert_eq!(
        git_in(&tree, &["show", "HEAD:sub/a/file.ts"]),
        "export const a = 1;"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_host_project_worktree_adds_agent_trailer_and_pushes() {
    use crate::server::chat::Origin;
    use crate::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

    let tmp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(tmp.path()).unwrap();
    let data_dir = root.join("data");
    let remote = root.join("origin.git");
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);

    let mirror = data_dir.join("host-projects/sikemux-abcdef123456");
    std::fs::create_dir_all(&mirror).unwrap();
    git_in(&mirror, &["init", "-q", "-b", "main"]);
    git_in(&mirror, &["config", "user.name", "Test"]);
    git_in(&mirror, &["config", "user.email", "test@example.com"]);
    std::fs::write(mirror.join("lib.rs"), "pub fn ok() {}\n").unwrap();
    git_in(&mirror, &["add", "lib.rs"]);
    git_in(&mirror, &["commit", "-qm", "initial"]);
    git_in(
        &mirror,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git_in(&mirror, &["push", "-q", "-u", "origin", "main"]);

    let wt = data_dir.join("host-projects/sikemux-abcdef123456.worktrees/fix-space-blobs");
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    git_in(
        &mirror,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix/space-blobs",
            wt.to_str().unwrap(),
        ],
    );

    let external = root.join("unrelated-repo");
    std::fs::create_dir_all(&external).unwrap();
    git_in(&external, &["init", "-q", "-b", "main"]);
    git_in(&external, &["config", "user.name", "Test"]);
    git_in(&external, &["config", "user.email", "test@example.com"]);
    std::fs::write(external.join("README.md"), "ext\n").unwrap();
    git_in(&external, &["add", "README.md"]);
    git_in(&external, &["commit", "-qm", "init"]);

    // No workspace project is registered on this remote host.
    let core = Core::new(Default::default(), Some(&data_dir)).unwrap();
    assert!(core.workspaces().project_paths().is_empty());
    assert!(crate::server::edits::footer::in_managed_project(&core, &wt));
    assert!(crate::server::edits::footer::in_managed_project(
        &core, &mirror
    ));
    assert!(crate::server::edits::guard::in_project(&core, &wt).unwrap());
    assert!(!crate::server::edits::footer::in_managed_project(
        &core, &external
    ));
    assert!(!crate::server::edits::guard::in_project(&core, &external).unwrap());

    core.names().give(
        Starting {
            agent_id: "remote-worker",
            project: wt.to_string_lossy().into_owned(),
            provider: Some("claude"),
            resume_id: None,
        },
        HashSet::from(["remote-worker".to_owned()]),
    );
    let _chat = core
        .chats()
        .insert(
            &core,
            ChatLaunch {
                agent_id: "remote-worker".into(),
                provider: "claude".into(),
                cwd: wt.clone(),
                program: "/bin/false".into(),
                args: Vec::new(),
                env: Default::default(),
                mcp_servers: Vec::new(),
                resume_id: None,
                permission_mode: PermissionMode::Bypass,
                model: None,
                model_provider: None,
                effort: None,
                account: None,
                fallbacks: Vec::new(),
            },
            Origin::default(),
            None,
        )
        .unwrap();

    let file = wt.join("lib.rs");
    std::fs::write(&file, "pub fn ok() -> bool { true }\n").unwrap();
    core.edits().record_formatted(
        &core,
        &wt,
        "remote-worker",
        &file,
        "pub fn ok() {}\n",
        "pub fn ok() -> bool { true }\n",
    );

    let request = HarnessRequest {
        id: "1".into(),
        project: wt.to_string_lossy().into_owned(),
        agent_id: Some("remote-worker".into()),
        method: "git.commit".into(),
        params: serde_json::json!({
            "message": "fix space blobs on remote host",
            "push": true,
        }),
    };
    let answer = call(&core, &request).await.unwrap();
    let sha = answer["commit"]
        .as_str()
        .unwrap_or_else(|| panic!("expected commit sha: {answer}"));
    let msg = git_in(&wt, &["log", "-1", "--format=%B", sha]);
    assert!(
        msg.contains("Agent: "),
        "remote host-projects worktree commit must carry Agent trailer: {msg}"
    );
    assert!(
        answer.get("notPushed").is_none(),
        "remote host-projects worktree push must succeed: {answer}"
    );
    let pushed = answer["pushed"]["pushed"]
        .as_array()
        .unwrap_or_else(|| panic!("expected pushed array: {answer}"));
    assert_eq!(pushed.len(), 1, "{answer}");
    assert_eq!(
        git_in(&remote, &["rev-parse", "refs/heads/fix/space-blobs"]).trim(),
        sha
    );
}

/// Without a model to classify it, a push in Auto Mode was refused again after the person had
/// said yes to it, so no agent in Auto Mode could push at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_auto_mode_leaves_to_the_person_goes_once_they_approve_it() {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    let repos = TwoRepos::new().await;
    let mut agent = serde_json::to_value(repos.core.workspaces().agent("agent").unwrap()).unwrap();
    agent["permissionMode"] = "auto".into();
    let agent = serde_json::from_value(agent).unwrap();
    repos.core.workspaces().put_agent_draft(agent).unwrap();
    let asks = |params: Value| {
        let request = HarnessRequest {
            id: "1".into(),
            project: repos.folder.to_string_lossy().into_owned(),
            agent_id: Some("agent".into()),
            method: "git.commit".into(),
            params,
        };
        crate::server::harness::dispatch_for_test(&repos.core, request)
    };
    let picks = |choice: usize| {
        let open = repos.core.harness().questions.open_ids();
        assert_eq!(open.len(), 1, "one card waits on the person");
        let given = sikemux_calls::questions::AnswerParams {
            id: open.into_iter().next().unwrap(),
            choice: Some(choice),
            ..Default::default()
        };
        crate::server::questions::answer(&repos.core, given)
    };
    let head = || repos.git("api.worktrees/feat-api", &["rev-parse", "HEAD"]);
    let on_remote = || {
        repos.git(
            "api.git",
            &[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/heads/feat/api",
            ],
        )
    };

    let file = repos.adds("agent", "new.txt", "one");
    let push = serde_json::json!({ "push": true, "paths": [file] });
    let told = asks(push.clone()).await.unwrap();
    assert!(told.to_string().contains("Sent to the person"), "{told}");
    asks(push.clone()).await.unwrap();
    assert_eq!(on_remote(), "", "nothing goes before the person decides");
    picks(1).await.unwrap();
    assert_eq!(on_remote(), "", "a refused push stays here");

    asks(push.clone()).await.unwrap();
    repos.adds("agent", "new.txt", "two");
    picks(0).await.unwrap();
    assert_eq!(on_remote(), "", "a commit the card did not show stays here");

    asks(push).await.unwrap();
    picks(0).await.unwrap();
    assert_eq!(on_remote(), head());

    let web = repos.folder.join("web.worktrees/feat-web");
    std::fs::write(web.join("b.txt"), "b\n").unwrap();
    let both = serde_json::json!({ "message": "Add b", "push": true });
    let told = asks(both).await.unwrap();
    assert!(told["done"]["commit"].is_string(), "{told}");
    picks(0).await.unwrap();
    assert_eq!(
        repos.git("web.git", &["rev-parse", "feat/web"]),
        git_in(&web, &["rev-parse", "HEAD"]).trim()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn secondary_attached_repo_worktree_commits_with_marker_syncs_and_pushes() {
    use crate::server::chat::Origin;
    use crate::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

    let tmp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(tmp.path()).unwrap();
    let data_dir = root.join("data");

    let init_with_remote = |name: &str| {
        let remote = root.join(format!("{name}.git"));
        git_in(
            &root,
            &["init", "-q", "--bare", "-b", "main", &format!("{name}.git")],
        );
        let repo = root.join(name);
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "-q", "-b", "main"]);
        git_in(&repo, &["config", "user.name", "Test"]);
        git_in(&repo, &["config", "user.email", "test@example.com"]);
        std::fs::write(repo.join("base.txt"), "base\n").unwrap();
        git_in(&repo, &["add", "base.txt"]);
        git_in(&repo, &["commit", "-qm", "initial"]);
        git_in(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git_in(&repo, &["push", "-q", "-u", "origin", "main"]);
        (repo, remote)
    };

    let (primary, _primary_remote) = init_with_remote("sikemux");
    let (secondary, secondary_remote) = init_with_remote("sikemux-ee");
    let (outside, _outside_remote) = init_with_remote("outside");

    let nested = secondary.join("marketing");
    std::fs::create_dir_all(&nested).unwrap();
    git_in(&nested, &["init", "-q", "-b", "main"]);
    git_in(&nested, &["config", "user.name", "Test"]);
    git_in(&nested, &["config", "user.email", "test@example.com"]);
    std::fs::write(nested.join("README.md"), "nested\n").unwrap();
    git_in(&nested, &["add", "README.md"]);
    git_in(&nested, &["commit", "-qm", "nested init"]);

    let wt_push = root.join("sikemux-ee.worktrees/feat-ee-push");
    let wt_sync = root.join("sikemux-ee.worktrees/feat-ee-sync");
    std::fs::create_dir_all(wt_push.parent().unwrap()).unwrap();
    git_in(
        &secondary,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/ee-push",
            wt_push.to_str().unwrap(),
        ],
    );
    git_in(
        &secondary,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/ee-sync",
            wt_sync.to_str().unwrap(),
        ],
    );

    let core = Core::new(Default::default(), Some(&data_dir)).unwrap();
    let host_secret = iroh::SecretKey::generate();
    let host_public = host_secret.public();
    core.remote().inner.lock().unwrap().secret = Some(host_secret);
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(primary.clone()))
            .await
            .unwrap();
    core.workspaces()
        .attach_project_repo(
            &project.id,
            secondary.clone(),
            Some("sikemux-ee".into()),
            false,
        )
        .unwrap();

    // Attached secondary repo and its worktrees are managed; nested & external repos stay unmanaged.
    assert!(crate::server::edits::footer::in_managed_project(
        &core, &primary
    ));
    assert!(crate::server::edits::footer::in_managed_project(
        &core, &secondary
    ));
    assert!(crate::server::edits::footer::in_managed_project(
        &core, &wt_push
    ));
    assert!(crate::server::edits::guard::in_project(&core, &secondary).unwrap());
    assert!(crate::server::edits::guard::in_project(&core, &wt_push).unwrap());
    assert!(!crate::server::edits::footer::in_managed_project(
        &core, &nested
    ));
    assert!(!crate::server::edits::guard::in_project(&core, &nested).unwrap());
    assert!(!crate::server::edits::footer::in_managed_project(
        &core, &outside
    ));
    assert!(!crate::server::edits::guard::in_project(&core, &outside).unwrap());

    let open = || {
        ["lead", "ulquiorra", "ginyu", "ginyu2", "stray"]
            .into_iter()
            .map(str::to_owned)
            .collect::<HashSet<_>>()
    };
    for id in ["lead", "stray"] {
        core.names().give(
            Starting {
                agent_id: id,
                project: primary.to_string_lossy().into_owned(),
                provider: Some("claude"),
                resume_id: None,
            },
            open(),
        );
    }
    for id in ["ulquiorra", "ginyu", "ginyu2"] {
        core.names()
            .hire(
                Worker {
                    agent_id: id,
                    lead: "lead",
                    project: None,
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                open(),
            )
            .unwrap();
    }

    let register_agent = |id: &str, cwd: &Path, wt: Option<(&Path, &str)>| {
        let mut draft = serde_json::json!({
            "id": id,
            "title": "claude",
            "provider": "claude",
            "project": project.id,
            "cwd": cwd,
            "permissionMode": "bypass",
        });
        if let Some((wt_path, branch)) = wt {
            draft["worktree"] = serde_json::json!({
                "repo": secondary,
                "path": wt_path,
                "branch": branch,
                "base": "main",
                "startSha": "",
            });
        }
        core.workspaces()
            .put_agent_draft(serde_json::from_value(draft).unwrap())
            .unwrap();
        core.chats()
            .insert(
                &core,
                ChatLaunch {
                    agent_id: id.into(),
                    provider: "claude".into(),
                    cwd: cwd.to_path_buf(),
                    program: "/bin/false".into(),
                    args: Vec::new(),
                    env: Default::default(),
                    mcp_servers: Vec::new(),
                    resume_id: None,
                    permission_mode: PermissionMode::Bypass,
                    model: None,
                    model_provider: None,
                    effort: None,
                    account: None,
                    fallbacks: Vec::new(),
                },
                Origin::default(),
                None,
            )
            .unwrap()
    };

    let _lead_chat = register_agent("lead", &primary, None);
    let _stray_chat = register_agent("stray", &primary, None);
    let _ulq_chat = register_agent("ulquiorra", &wt_push, Some((&wt_push, "feat/ee-push")));
    let _ginyu_chat = register_agent("ginyu", &wt_sync, Some((&wt_sync, "feat/ee-sync")));

    let run_commit = |agent_id: &str, params: Value| {
        let core = core.clone();
        let project = primary.to_string_lossy().into_owned();
        let agent_id = agent_id.to_owned();
        async move {
            call(
                &core,
                &HarnessRequest {
                    id: "1".into(),
                    project,
                    agent_id: Some(agent_id),
                    method: "git.commit".into(),
                    params,
                },
            )
            .await
        }
    };

    // 1. Secondary-repo worktree commit + push attaches Agent trailer and pushes cleanly.
    let push_file = wt_push.join("export.ts");
    std::fs::write(&push_file, "export const v = 1;\n").unwrap();
    core.edits().record_formatted(
        &core,
        &wt_push,
        "ulquiorra",
        &push_file,
        "",
        "export const v = 1;\n",
    );
    let pushed = run_commit(
        "ulquiorra",
        serde_json::json!({
            "message": "feat(migration): harden export CLI",
            "push": true,
        }),
    )
    .await
    .unwrap();
    let push_sha = pushed["commit"].as_str().unwrap();
    let push_msg = git_in(&wt_push, &["log", "-1", "--format=%B", push_sha]);
    assert!(
        push_msg.contains("Agent: ") && push_msg.contains("Agent-Signature: "),
        "secondary-repo commit must include signed Agent trailer: {push_msg}"
    );
    assert!(
        pushed.get("notPushed").is_none(),
        "secondary-repo push must succeed: {pushed}"
    );
    assert_eq!(
        git_in(&secondary_remote, &["rev-parse", "refs/heads/feat/ee-push"]).trim(),
        push_sha
    );

    // 2. Secondary-repo worktree commit -> sync rebase onto advanced origin/main -> push.
    let sync_file = wt_sync.join("console.tsx");
    std::fs::write(&sync_file, "export const Console = () => null;\n").unwrap();
    core.edits().record_formatted(
        &core,
        &wt_sync,
        "ginyu",
        &sync_file,
        "",
        "export const Console = () => null;\n",
    );
    let pre_sync = run_commit(
        "ginyu",
        serde_json::json!({
            "message": "feat(web): add Staff Console",
        }),
    )
    .await
    .unwrap();
    let pre_sync_sha = pre_sync["commit"].as_str().unwrap().to_owned();

    // Advance secondary origin/main so sync must replay ginyu's commit onto a new parent.
    std::fs::write(secondary.join("upstream.txt"), "upstream 1\n").unwrap();
    git_in(&secondary, &["add", "upstream.txt"]);
    git_in(&secondary, &["commit", "-qm", "upstream 1"]);
    git_in(&secondary, &["push", "-q", "origin", "main"]);
    let new_main = git_in(&secondary, &["rev-parse", "HEAD"]).trim().to_owned();

    let synced = run_commit("ginyu", serde_json::json!({ "sync": true }))
        .await
        .unwrap();
    assert!(synced.get("synced").is_some(), "{synced}");
    let post_sync_sha = git_in(&wt_sync, &["rev-parse", "HEAD"]).trim().to_owned();
    assert_ne!(post_sync_sha, pre_sync_sha, "sync must rebase commit");
    assert_eq!(
        git_in(&wt_sync, &["rev-parse", "HEAD^"]).trim(),
        new_main,
        "rebased commit parent must be new main"
    );
    let post_sync_msg = git_in(&wt_sync, &["log", "-1", "--format=%B", &post_sync_sha]);
    assert!(
        post_sync_msg.contains("Agent: ") && post_sync_msg.contains("Agent-Signature: "),
        "rebased secondary-repo commit must keep signed Agent trailer: {post_sync_msg}"
    );
    let (rebased_tree, rebased_parents, rebased_raw_msg) =
        crate::server::edits::footer::read_commit(&wt_sync, &post_sync_sha).unwrap();
    let rebased_commit = Commit {
        tree: &rebased_tree,
        parents: &rebased_parents,
    };
    let verified_sig = trailers::verify(&rebased_raw_msg, &rebased_commit, &[host_public])
        .expect("rebased secondary-repo commit must have a valid re-signed host signature");
    assert_eq!(verified_sig.0, host_public);
    assert!(
        verified_sig.1.iter().any(|agent| agent.chat == "ginyu"),
        "re-signed trailer must name ginyu: {:?}",
        verified_sig.1
    );

    // Cross-agent safety guard: unrelated agent still cannot push ginyu's rebased commit.
    let stray_err = run_commit(
        "stray",
        serde_json::json!({
            "push": true,
            "paths": [sync_file.to_string_lossy()],
        }),
    )
    .await
    .unwrap_err();
    assert!(
        stray_err.contains("Not yours:") && !stray_err.contains("(no agent)"),
        "unrelated agent must be refused with named owner, not (no agent): {stray_err}"
    );

    // Worker can push its own synced branch even via force: true before the branch exists on origin.
    let ginyu_pushed = run_commit(
        "ginyu",
        serde_json::json!({
            "force": true,
            "push": true,
        }),
    )
    .await
    .unwrap();
    assert!(
        ginyu_pushed.get("notPushed").is_none(),
        "ginyu push after sync must succeed: {ginyu_pushed}"
    );
    assert_eq!(
        git_in(&secondary_remote, &["rev-parse", "refs/heads/feat/ee-sync"]).trim(),
        post_sync_sha
    );

    // 3. Lead can push a follow-up synced commit by its worker, including with sikemux.trailers=false
    //    (where ownership travels in signed refs/notes/committers across sync rebases).
    git_in(
        &secondary,
        &["config", "--bool", "sikemux.trailers", "false"],
    );
    let note_file = wt_sync.join("console-v2.tsx");
    std::fs::write(&note_file, "export const ConsoleV2 = () => null;\n").unwrap();
    core.edits().record_formatted(
        &core,
        &wt_sync,
        "ginyu",
        &note_file,
        "",
        "export const ConsoleV2 = () => null;\n",
    );
    let unattributed_commit = run_commit(
        "ginyu",
        serde_json::json!({
            "message": "feat(web): add Staff Console v2",
        }),
    )
    .await
    .unwrap();
    let unattr_sha = unattributed_commit["commit"].as_str().unwrap().to_owned();
    let unattr_msg = git_in(&wt_sync, &["log", "-1", "--format=%B", &unattr_sha]);
    assert!(
        !unattr_msg.contains("Agent:"),
        "sikemux.trailers=false must omit trailers: {unattr_msg}"
    );
    assert!(
        git(
            &wt_sync,
            &["notes", "--ref=refs/notes/committers", "show", &unattr_sha]
        )
        .is_ok(),
        "sikemux.trailers=false in attached secondary repo must record signed committer note"
    );

    std::fs::write(secondary.join("upstream2.txt"), "upstream 2\n").unwrap();
    git_in(&secondary, &["add", "upstream2.txt"]);
    git_in(&secondary, &["commit", "-qm", "upstream 2"]);
    git_in(&secondary, &["push", "-q", "origin", "main"]);

    run_commit("ginyu", serde_json::json!({ "sync": true }))
        .await
        .unwrap();
    let rebased_unattr = git_in(&wt_sync, &["rev-parse", "HEAD"]).trim().to_owned();
    assert_ne!(rebased_unattr, unattr_sha);
    assert!(
        git(
            &wt_sync,
            &[
                "notes",
                "--ref=refs/notes/committers",
                "show",
                &rebased_unattr
            ]
        )
        .is_ok(),
        "sync rebase must carry signed committer note onto rebased commit"
    );

    // Lead can push a non-divergent follow-up unattributed commit on a new branch cleanly.
    let wt_lead = root.join("sikemux-ee.worktrees/feat-ee-lead");
    git_in(
        &secondary,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/ee-lead",
            wt_lead.to_str().unwrap(),
        ],
    );
    let _ginyu2_chat = register_agent("ginyu2", &wt_lead, Some((&wt_lead, "feat/ee-lead")));
    let lead_file = wt_lead.join("lead-push.tsx");
    std::fs::write(&lead_file, "export const LeadPush = () => null;\n").unwrap();
    core.edits().record_formatted(
        &core,
        &wt_lead,
        "ginyu2",
        &lead_file,
        "",
        "export const LeadPush = () => null;\n",
    );
    run_commit(
        "ginyu2",
        serde_json::json!({
            "message": "feat(web): lead pushable unattributed commit",
        }),
    )
    .await
    .unwrap();
    std::fs::write(secondary.join("upstream3.txt"), "upstream 3\n").unwrap();
    git_in(&secondary, &["add", "upstream3.txt"]);
    git_in(&secondary, &["commit", "-qm", "upstream 3"]);
    git_in(&secondary, &["push", "-q", "origin", "main"]);
    run_commit("ginyu2", serde_json::json!({ "sync": true }))
        .await
        .unwrap();
    let rebased_lead = git_in(&wt_lead, &["rev-parse", "HEAD"]).trim().to_owned();

    // Unrelated agent is still blocked on the unattributed synced commit.
    let stray_unattr = run_commit(
        "stray",
        serde_json::json!({
            "push": true,
            "paths": [lead_file.to_string_lossy()],
        }),
    )
    .await
    .unwrap_err();
    assert!(
        stray_unattr.contains("Not yours:") && !stray_unattr.contains("(no agent)"),
        "unrelated agent must still be refused on synced unattributed commit: {stray_unattr}"
    );

    // Lead can push its worker's synced unattributed commit.
    let lead_pushed = run_commit(
        "lead",
        serde_json::json!({
            "push": true,
            "paths": [lead_file.to_string_lossy()],
        }),
    )
    .await
    .unwrap();
    assert!(
        lead_pushed.get("notPushed").is_none(),
        "lead push of worker's synced unattributed commit must succeed: {lead_pushed}"
    );
    assert_eq!(
        git_in(&secondary_remote, &["rev-parse", "refs/heads/feat/ee-lead"]).trim(),
        rebased_lead
    );

    // 4. footer::known() falls back to workspace agent provider when no live chat or terminal exists.
    core.workspaces()
        .put_agent_draft(
            serde_json::from_value(serde_json::json!({
                "id": "dormant",
                "title": "antigravity",
                "provider": "antigravity",
                "project": project.id,
                "cwd": secondary,
                "permissionMode": "bypass",
            }))
            .unwrap(),
        )
        .unwrap();
    core.workspaces()
        .put_agent_draft(
            serde_json::from_value(serde_json::json!({
                "id": "providerless",
                "title": "unknown",
                "provider": "",
                "project": project.id,
                "cwd": secondary,
                "permissionMode": "bypass",
            }))
            .unwrap(),
        )
        .unwrap();
    assert!(core.chats().get("dormant").is_none());
    let dormant = crate::server::edits::footer::known(&core, &secondary, "dormant")
        .expect("workspace agent provider fallback must resolve agent without live chat");
    assert_eq!(dormant.cli, "antigravity");
    assert_eq!(dormant.chat, "dormant");
    assert!(
        crate::server::edits::footer::known(&core, &secondary, "providerless").is_none(),
        "empty workspace provider must not produce a known agent"
    );
}
