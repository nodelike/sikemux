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
        for id in ["lead", "second", "third"] {
            let entry = serde_json::json!({
                "id": id, "title": "claude", "provider": "claude",
                "project": project.id, "cwd": folder, "permissionMode": "bypass",
            });
            let entry = serde_json::from_value(entry).unwrap();
            core.workspaces().put_agent_draft(entry).unwrap();
        }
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
    core.servers().primary().remote.inner.lock().unwrap().secret = Some(host_secret);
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

#[tokio::test(flavor = "multi_thread")]
async fn closed_and_disconnected_remote_worker_lineage_enables_lead_and_same_lead_replacement_push()
{
    use crate::server::chat::Origin;
    use crate::server::chat_state::ChatParts;
    use crate::server::hosts::team::{Foreign, Role};
    use crate::server::remote::StoredLink;
    use sikemux_wire::protocol::{AgentStatus, ChatLaunch, PermissionMode};

    let tmp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(tmp.path()).unwrap();
    let lead_data = root.join("lead-data");
    let throne_data = root.join("throne-data");
    let studio_root = root.join("studio");
    let ai_remote = root.join("ai-service.git");
    let ai_repo = studio_root.join("ai-service");
    std::fs::create_dir_all(&ai_repo).unwrap();

    git_in(
        &root,
        &["init", "-q", "--bare", "-b", "main", "ai-service.git"],
    );
    git_in(&ai_repo, &["init", "-q", "-b", "main"]);
    git_in(&ai_repo, &["config", "user.name", "t"]);
    git_in(&ai_repo, &["config", "user.email", "t@t"]);
    std::fs::write(ai_repo.join("README.md"), "base\n").unwrap();
    git_in(&ai_repo, &["add", "README.md"]);
    git_in(&ai_repo, &["commit", "-qm", "init"]);
    git_in(
        &ai_repo,
        &["remote", "add", "origin", ai_remote.to_str().unwrap()],
    );
    git_in(&ai_repo, &["push", "-q", "-u", "origin", "main"]);

    let wt_feature = root.join("ai-service.worktrees/feat-ciq-1591");
    git_in(
        &ai_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/ciq-1591-email-header-storyboard",
            wt_feature.to_str().unwrap(),
        ],
    );

    let wt_disconnected = root.join("ai-service.worktrees/feat-ciq-1596");
    git_in(
        &ai_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/ciq-1596-ai-intent-parity",
            wt_disconnected.to_str().unwrap(),
        ],
    );

    let wt_main_guard = root.join("ai-service.worktrees/main-sibling-guard");
    git_in(
        &ai_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/other-checks",
            wt_main_guard.to_str().unwrap(),
        ],
    );

    // Helper: create a signed agent commit in `dir` as `author_name`/`author_id` signed by `signer`.
    let make_agent_commit = |dir: &Path,
                             file: &str,
                             body: &str,
                             subject: &str,
                             name: &str,
                             id: &str,
                             key: &iroh::SecretKey| {
        std::fs::write(dir.join(file), body).unwrap();
        git_in(dir, &["add", file]);
        let tree = git_in(dir, &["write-tree"]).trim().to_owned();
        let parent = git_in(dir, &["rev-parse", "HEAD"]).trim().to_owned();
        let agent = trailers::Agent {
            name: name.into(),
            cli: "claude".into(),
            cli_version: None,
            model: None,
            sikemux: None,
            session: None,
            chat: id.into(),
        };
        let parents = vec![parent.clone()];
        let footer = trailers::footer(
            &[agent],
            &Commit {
                tree: &tree,
                parents: &parents,
            },
            Some(key),
        );
        let msg = trailers::append(subject, &footer);
        let commit_sha = String::from_utf8(
            run(
                dir,
                &["commit-tree", &tree, "-p", &parent, "-F", "-"],
                None,
                Some(msg.as_bytes()),
            )
            .unwrap(),
        )
        .unwrap()
        .trim()
        .to_owned();
        let branch = git_in(dir, &["symbolic-ref", "-q", "HEAD"])
            .trim()
            .to_owned();
        git_in(dir, &["update-ref", &branch, &commit_sha]);
        commit_sha
    };

    let temple_key = iroh::SecretKey::generate();
    let temple_id = temple_key.public().to_string();
    let throne_key = iroh::SecretKey::generate();
    let lead_key = iroh::SecretKey::generate();

    // --- 1. Lead host setup ---
    let lead_core = Core::new(Default::default(), Some(&lead_data)).unwrap();
    lead_core
        .servers()
        .primary()
        .remote
        .inner
        .lock()
        .unwrap()
        .secret = Some(lead_key.clone());
    lead_core
        .servers()
        .primary()
        .remote
        .inner
        .lock()
        .unwrap()
        .stored
        .links
        .push(StoredLink {
            id: temple_id.clone(),
            name: "temple".into(),
            platform: "linux".into(),
            kind: None,
            linked_at: 1,
            last_seen: Some(1),
            addresses: Vec::new(),
        });
    let lead_project = crate::server::workspace::add_project(
        &lead_core,
        AddProjectParams::at(studio_root.clone()),
    )
    .await
    .unwrap();
    lead_core
        .workspaces()
        .attach_project_repo(
            &lead_project.id,
            ai_repo.clone(),
            Some("ai-service".into()),
            true,
        )
        .unwrap();

    let chief_id = "agent-chief1";
    let other_lead_id = "agent-otherlead";
    let yugi_id = "agent-yugi1";
    let kikoru_id = "agent-kikoru1";
    let aoyama_id = "agent-aoyama1";
    let active_sib_id = "agent-activesib";
    let other_worker_id = "agent-otherworker";
    let stray_id = "agent-stray1";

    let open_all = HashSet::from(
        [
            chief_id,
            other_lead_id,
            aoyama_id,
            active_sib_id,
            other_worker_id,
            stray_id,
        ]
        .map(str::to_owned),
    );
    for id in [chief_id, other_lead_id, stray_id] {
        lead_core.names().give(
            Starting {
                agent_id: id,
                project: studio_root.to_string_lossy().into_owned(),
                provider: Some("antigravity"),
                resume_id: None,
            },
            open_all.clone(),
        );
    }
    lead_core
        .names()
        .name_chief(chief_id, &studio_root.to_string_lossy());
    for (id, lead) in [
        (yugi_id, chief_id),
        (kikoru_id, chief_id),
        (aoyama_id, chief_id),
        (active_sib_id, chief_id),
        (other_worker_id, other_lead_id),
    ] {
        lead_core
            .names()
            .hire(
                Worker {
                    agent_id: id,
                    lead,
                    project: None,
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                open_all.clone(),
            )
            .unwrap();
    }
    lead_core.names().set_name(yugi_id, "Yugi");
    lead_core.names().set_name(kikoru_id, "Kikoru");
    lead_core.names().set_name(aoyama_id, "Aoyama");
    lead_core.names().set_name(active_sib_id, "ActiveSib");
    lead_core.names().set_name(other_worker_id, "OtherWorker");

    // Register remote workers Yugi and Kikoru on temple.
    for (id, name) in [(yugi_id, "Yugi"), (kikoru_id, "Kikoru")] {
        lead_core.hosts().team.add(Foreign {
            agent_id: id.into(),
            host: temple_id.clone(),
            name: name.into(),
            cli: "claude".into(),
            project: studio_root.to_string_lossy().into_owned(),
            parent: Some(chief_id.into()),
            role: Role::Worker,
            status: AgentStatus::Working,
            said: None,
            active_at: Some(1),
            last_heard: Some(1),
            repo: Some(ai_repo.clone()),
            landed: None,
            landed_head: None,
            branch: None,
            remote_only: false,
            pending: None,
            permission_mode: None,
        });
    }
    crate::server::hosts::route::pin(&lead_core);
    lead_core.names().settle(open_all.clone());

    // Yugi commits on feat/ciq-1591-email-header-storyboard (signed by temple), then closes.
    let yugi_sha = make_agent_commit(
        &wt_feature,
        "storyboard.py",
        "v1\n",
        "feat: email header storyboard",
        "Yugi",
        yugi_id,
        &temple_key,
    );
    lead_core.hosts().team.close(yugi_id);
    crate::server::hosts::route::pin(&lead_core);
    lead_core.names().settle(open_all.clone());

    // Kikoru commits on feat/ciq-1596-ai-intent-parity (signed by temple), then temple disconnects/unlinks.
    let kikoru_sha = make_agent_commit(
        &wt_disconnected,
        "intent.py",
        "v1\n",
        "feat: ai intent parity",
        "Kikoru",
        kikoru_id,
        &temple_key,
    );
    lead_core.hosts().team.remove_host(&temple_id);
    crate::server::hosts::route::pin(&lead_core);
    lead_core.names().settle(open_all.clone());

    // Verify closed & disconnected remote workers NEVER lose attribution to `(no agent)`.
    let yugi_verified =
        crate::server::edits::footer::verified(&lead_core, &wt_feature, &yugi_sha).unwrap();
    assert_eq!(yugi_verified.len(), 1, "{yugi_verified:?}");
    assert_eq!(yugi_verified[0].chat, yugi_id);
    assert_eq!(
        (lead_core.repo_above().agent_leads)(&lead_core, yugi_id),
        vec![chief_id.to_owned()]
    );
    assert!(!(lead_core.repo_above().agent_is_active)(
        &lead_core, yugi_id
    ));

    let kikoru_verified =
        crate::server::edits::footer::verified(&lead_core, &wt_disconnected, &kikoru_sha).unwrap();
    assert_eq!(kikoru_verified.len(), 1, "{kikoru_verified:?}");
    assert_eq!(kikoru_verified[0].chat, kikoru_id);
    assert_eq!(
        (lead_core.repo_above().agent_leads)(&lead_core, kikoru_id),
        vec![chief_id.to_owned()]
    );
    assert!(!(lead_core.repo_above().agent_is_active)(
        &lead_core, kikoru_id
    ));

    // Register local chats on lead host so `open_agents()` sees active_sib as open.
    let register_chat = |core: &Arc<Core>, project_id: &str, id: &str, cwd: &Path| {
        core.workspaces()
            .put_agent_draft(
                serde_json::from_value(serde_json::json!({
                    "id": id,
                    "title": "claude",
                    "provider": "claude",
                    "project": project_id,
                    "cwd": cwd,
                    "permissionMode": "bypass",
                }))
                .unwrap(),
            )
            .unwrap();
        core.chats()
            .insert(
                core,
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
    let _chief_chat = register_chat(&lead_core, &lead_project.id, chief_id, &studio_root);
    let _active_sib_chat =
        register_chat(&lead_core, &lead_project.id, active_sib_id, &wt_main_guard);
    let _other_worker_chat = register_chat(
        &lead_core,
        &lead_project.id,
        other_worker_id,
        &wt_main_guard,
    );
    let _stray_chat = register_chat(&lead_core, &lead_project.id, stray_id, &wt_main_guard);

    // Lead (@Chief) can push disconnected worker Kikoru's branch cleanly!
    let lead_push_kikoru = call(
        &lead_core,
        &HarnessRequest {
            id: "1".into(),
            project: studio_root.to_string_lossy().into_owned(),
            agent_id: Some(chief_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "push": true,
                "paths": [wt_disconnected.to_string_lossy()],
            }),
        },
    )
    .await
    .unwrap();
    assert!(
        lead_push_kikoru.get("notPushed").is_none(),
        "lead push of disconnected worker branch must succeed: {lead_push_kikoru}"
    );
    assert_eq!(
        git_in(
            &ai_remote,
            &["rev-parse", "refs/heads/feat/ciq-1596-ai-intent-parity"]
        )
        .trim(),
        kikoru_sha
    );

    // --- 2. Remote replacement worker host (`throne`) with propagated lineage ---
    let lineage_payload = crate::server::hosts::spawn::collect_lead_lineage(&lead_core, chief_id);
    assert!(
        lineage_payload.iter().any(|e| e.agent_id == yugi_id
            && e.lead.as_deref() == Some(chief_id)
            && !e.active_elsewhere),
        "propagated lineage must include closed Yugi as inactive: {lineage_payload:?}"
    );
    assert!(
        lineage_payload
            .iter()
            .any(|e| e.agent_id == active_sib_id && e.lead.as_deref() == Some(chief_id) && e.active_elsewhere),
        "propagated lineage must mark open sibling ActiveSib as active_elsewhere: {lineage_payload:?}"
    );

    let throne_core = Core::new(Default::default(), Some(&throne_data)).unwrap();
    throne_core
        .servers()
        .primary()
        .remote
        .inner
        .lock()
        .unwrap()
        .secret = Some(throne_key.clone());
    // Note: throne intentionally does NOT have temple's link key (hub-and-spoke topology) to prove
    // propagated lineage works even without a direct temple<->throne link; AND we test linked-host
    // signature verification separately below.
    let throne_project =
        crate::server::workspace::add_project(&throne_core, AddProjectParams::at(ai_repo.clone()))
            .await
            .unwrap();
    // Adopt @Chief and @Aoyama on throne, and apply lead_lineage from SpawnParams.
    throne_core.names().adopt(
        crate::server::names::Adopted {
            agent_id: chief_id,
            name: "Chief",
            project: ai_repo.to_string_lossy().into_owned(),
            parent: None,
            provider: "antigravity",
            reports: true,
            task: None,
        },
        HashSet::new(),
    );
    throne_core.names().adopt(
        crate::server::names::Adopted {
            agent_id: aoyama_id,
            name: "Aoyama",
            project: ai_repo.to_string_lossy().into_owned(),
            parent: Some(chief_id),
            provider: "claude",
            reports: true,
            task: None,
        },
        HashSet::from([aoyama_id.to_owned()]),
    );
    crate::server::hosts::spawn::apply_lead_lineage(&throne_core, chief_id, lineage_payload);
    let _aoyama_chat = register_chat(&throne_core, &throne_project.id, aoyama_id, &wt_feature);

    // Aoyama adds follow-up audit fix commit on top of Yugi's commit on feat/ciq-1591.
    let aoyama_sha = make_agent_commit(
        &wt_feature,
        "storyboard.py",
        "v2-fixed\n",
        "fix: audit findings on email header storyboard",
        "Aoyama",
        aoyama_id,
        &throne_key,
    );

    // Same-lead replacement worker @Aoyama pushes feat/ciq-1591 cleanly!
    let aoyama_push = call(
        &throne_core,
        &HarnessRequest {
            id: "2".into(),
            project: ai_repo.to_string_lossy().into_owned(),
            agent_id: Some(aoyama_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "push": true,
                "paths": [wt_feature.to_string_lossy()],
            }),
        },
    )
    .await
    .unwrap();
    assert!(
        aoyama_push.get("notPushed").is_none(),
        "same-lead replacement worker push must succeed: {aoyama_push}"
    );
    assert_eq!(
        git_in(
            &ai_remote,
            &[
                "rev-parse",
                "refs/heads/feat/ciq-1591-email-header-storyboard"
            ]
        )
        .trim(),
        aoyama_sha
    );

    // --- 3. Security invariants: active sibling, unrelated agent, different-lead, and human commits MUST STAY BLOCKED ---
    let check_blocked = |branch_name: &str, setup_commit: &dyn Fn(&Path)| {
        let wt = root.join(format!("ai-service.worktrees/{branch_name}"));
        git_in(
            &ai_repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch_name,
                wt.to_str().unwrap(),
            ],
        );
        setup_commit(&wt);
        // Aoyama builds on top of the blocked commit (same file so replay cannot drop it).
        make_agent_commit(
            &wt,
            "guarded.py",
            "line1\nline2-aoyama\n",
            "feat: aoyama follow-up",
            "Aoyama",
            aoyama_id,
            &throne_key,
        );
        wt
    };

    // 3a. Active sibling (open elsewhere) MUST be blocked.
    let wt_active = check_blocked("feat-block-active-sib", &|wt| {
        make_agent_commit(
            wt,
            "guarded.py",
            "line1\n",
            "wip: active sibling commit",
            "ActiveSib",
            active_sib_id,
            &lead_key,
        );
    });
    let err_active = call(
        &throne_core,
        &HarnessRequest {
            id: "3a".into(),
            project: ai_repo.to_string_lossy().into_owned(),
            agent_id: Some(aoyama_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({ "push": true, "paths": [wt_active.to_string_lossy()] }),
        },
    )
    .await
    .unwrap_err();
    assert!(
        err_active.contains("ActiveSib") && !err_active.contains("(no agent)"),
        "active sibling commit must be blocked with named agent: {err_active}"
    );

    // 3b. Different-lead worker MUST be blocked (and when signed by linked host, shows agent name, not `(no agent)`).
    throne_core
        .servers()
        .primary()
        .remote
        .inner
        .lock()
        .unwrap()
        .stored
        .links
        .push(StoredLink {
            id: lead_key.public().to_string(),
            name: "lead-host".into(),
            platform: "macos".into(),
            kind: None,
            linked_at: 1,
            last_seen: Some(1),
            addresses: Vec::new(),
        });
    let wt_other_lead = check_blocked("feat-block-other-lead", &|wt| {
        make_agent_commit(
            wt,
            "guarded.py",
            "line1\n",
            "feat: other lead worker commit",
            "OtherWorker",
            other_worker_id,
            &lead_key,
        );
    });
    let err_other_lead = call(
        &throne_core,
        &HarnessRequest {
            id: "3b".into(),
            project: ai_repo.to_string_lossy().into_owned(),
            agent_id: Some(aoyama_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({ "push": true, "paths": [wt_other_lead.to_string_lossy()] }),
        },
    )
    .await
    .unwrap_err();
    assert!(
        err_other_lead.contains("OtherWorker") && !err_other_lead.contains("(no agent)"),
        "different-lead worker must be blocked with named owner: {err_other_lead}"
    );

    // 3c. Unattributed human commit MUST be blocked.
    let wt_human = check_blocked("feat-block-human", &|wt| {
        std::fs::write(wt.join("guarded.py"), "line1\n").unwrap();
        git_in(wt, &["add", "guarded.py"]);
        git_in(wt, &["commit", "-qm", "human commit without trailer"]);
    });
    let err_human = call(
        &throne_core,
        &HarnessRequest {
            id: "3c".into(),
            project: ai_repo.to_string_lossy().into_owned(),
            agent_id: Some(aoyama_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({ "push": true, "paths": [wt_human.to_string_lossy()] }),
        },
    )
    .await
    .unwrap_err();
    assert!(
        err_human.contains("(no agent)"),
        "human unattributed commit must remain blocked: {err_human}"
    );

    // 3d. Shared branch (`main`) MUST NOT allow a replacement worker to push a closed sibling's commit.
    git_in(&ai_repo, &["checkout", "-q", "-b", "temp-holder"]);
    let wt_shared_main = root.join("ai-service.worktrees/shared-main-guard");
    git_in(
        &ai_repo,
        &[
            "worktree",
            "add",
            "-q",
            wt_shared_main.to_str().unwrap(),
            "main",
        ],
    );
    make_agent_commit(
        &wt_shared_main,
        "shared-guard.py",
        "v1-yugi\n",
        "feat: closed sibling commit on main",
        "Yugi",
        yugi_id,
        &temple_key,
    );
    make_agent_commit(
        &wt_shared_main,
        "shared-guard.py",
        "v1-yugi\nv2-aoyama\n",
        "feat: aoyama follow-up on main",
        "Aoyama",
        aoyama_id,
        &throne_key,
    );
    let err_main = call(
        &throne_core,
        &HarnessRequest {
            id: "3d".into(),
            project: ai_repo.to_string_lossy().into_owned(),
            agent_id: Some(aoyama_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({ "push": true, "paths": [wt_shared_main.to_string_lossy()] }),
        },
    )
    .await
    .unwrap_err();
    assert!(
        err_main.contains("Yugi") && !err_main.contains("(no agent)"),
        "closed sibling commit on shared branch main must stay blocked for replacement worker: {err_main}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn multi_repo_chief_git_commit_offered_and_repo_targeted_paths() {
    use crate::server::chat::Origin;
    use crate::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

    let tmp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(tmp.path()).unwrap();
    let data_dir = root.join("data");
    let studio_dir = root.join("studio");
    let non_git_dir = root.join("non-git-workspace");
    let outside_dir = root.join("outside-repo");
    std::fs::create_dir_all(&studio_dir).unwrap();
    std::fs::create_dir_all(&non_git_dir).unwrap();
    std::fs::create_dir_all(&outside_dir).unwrap();

    let init_repo_with_remote = |name: &str, dir: &Path| -> PathBuf {
        let bare = root.join(format!("{name}.git"));
        std::fs::create_dir_all(dir).unwrap();
        git_in(
            &root,
            &["init", "-q", "--bare", "-b", "main", &format!("{name}.git")],
        );
        git_in(dir, &["init", "-q", "-b", "main"]);
        git_in(dir, &["config", "user.name", "t"]);
        git_in(dir, &["config", "user.email", "t@t"]);
        std::fs::write(dir.join("seed.txt"), "seed\n").unwrap();
        git_in(dir, &["add", "seed.txt"]);
        git_in(dir, &["commit", "-qm", "init"]);
        git_in(dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git_in(dir, &["push", "-q", "-u", "origin", "main"]);
        bare
    };

    let ai_repo = studio_dir.join("ai-service");
    let web_repo = studio_dir.join("web");
    let ai_remote = init_repo_with_remote("ai-service", &ai_repo);
    let web_remote = init_repo_with_remote("web", &web_repo);
    let _outside_remote = init_repo_with_remote("outside", &outside_dir);

    let ai_worker_wt = root.join("ai-service.worktrees/feat-worker-branch");
    git_in(
        &ai_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/worker-branch",
            ai_worker_wt.to_str().unwrap(),
        ],
    );

    let core = Core::new(Default::default(), Some(&data_dir)).unwrap();
    let host_key = iroh::SecretKey::generate();
    core.servers().primary().remote.inner.lock().unwrap().secret = Some(host_key);

    // 1. 0-repo non-git workspace must NOT be offered git tools (Rule #134).
    let non_git_project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(non_git_dir.clone()))
            .await
            .unwrap();
    core.workspaces()
        .put_agent_draft(
            serde_json::from_value(serde_json::json!({
                "id": "agent-nongit-chief",
                "title": "antigravity",
                "provider": "antigravity",
                "project": non_git_project.id,
                "cwd": non_git_dir,
                "permissionMode": "bypass",
            }))
            .unwrap(),
        )
        .unwrap();
    assert!(
        !crate::server::launching::project_has_git(&core, &non_git_dir),
        "0-repo non-git workspace must not be offered git tools"
    );

    // 2. Multi-repo Studio project (non-git root dir + 2 attached repos) MUST be offered git tools.
    let studio_project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(studio_dir.clone()))
            .await
            .unwrap();
    core.workspaces()
        .attach_project_repo(
            &studio_project.id,
            ai_repo.clone(),
            Some("ai-service".into()),
            true,
        )
        .unwrap();
    core.workspaces()
        .attach_project_repo(
            &studio_project.id,
            web_repo.clone(),
            Some("web".into()),
            false,
        )
        .unwrap();

    let chief_id = "agent-studio-chief";
    let worker_id = "agent-studio-worker";
    let open = HashSet::from([chief_id.to_owned(), worker_id.to_owned()]);
    core.names().give(
        Starting {
            agent_id: chief_id,
            project: studio_dir.to_string_lossy().into_owned(),
            provider: Some("antigravity"),
            resume_id: None,
        },
        open.clone(),
    );
    core.names()
        .name_chief(chief_id, &studio_dir.to_string_lossy());
    core.names()
        .hire(
            Worker {
                agent_id: worker_id,
                lead: chief_id,
                project: None,
                provider: "claude",
                session: None,
                reports: true,
                task: None,
            },
            open,
        )
        .unwrap();

    let register = |id: &str, cwd: &Path, wt: Option<(&Path, &Path, &str)>| {
        let mut draft = serde_json::json!({
            "id": id,
            "title": "claude",
            "provider": "claude",
            "project": studio_project.id,
            "cwd": cwd,
            "permissionMode": "bypass",
        });
        if let Some((repo, path, branch)) = wt {
            draft["worktree"] = serde_json::json!({
                "repo": repo,
                "path": path,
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
    let _chief_chat = register(chief_id, &studio_dir, None);
    let _worker_chat = register(
        worker_id,
        &ai_worker_wt,
        Some((&ai_repo, &ai_worker_wt, "feat/worker-branch")),
    );

    assert!(
        crate::server::launching::project_has_git(&core, &studio_dir),
        "multi-repo Studio project with attached repos must be offered git tools"
    );

    // Worker commits in its ai-service worktree; Chief pushes via worker worktree path.
    let worker_file = ai_worker_wt.join("feature.py");
    std::fs::write(&worker_file, "print('hi')\n").unwrap();
    core.edits().record_formatted(
        &core,
        &ai_worker_wt,
        worker_id,
        &worker_file,
        "",
        "print('hi')\n",
    );
    let committed = call(
        &core,
        &HarnessRequest {
            id: "c1".into(),
            project: studio_dir.to_string_lossy().into_owned(),
            agent_id: Some(worker_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({ "message": "feat: worker change" }),
        },
    )
    .await
    .unwrap();
    let worker_sha = committed["commit"].as_str().unwrap().to_owned();

    let chief_push_wt = call(
        &core,
        &HarnessRequest {
            id: "p1".into(),
            project: studio_dir.to_string_lossy().into_owned(),
            agent_id: Some(chief_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "push": true,
                "paths": [ai_worker_wt.to_string_lossy()],
            }),
        },
    )
    .await
    .unwrap();
    assert!(
        chief_push_wt.get("notPushed").is_none(),
        "multi-repo @Chief pushing worker worktree must succeed: {chief_push_wt}"
    );
    assert_eq!(
        git_in(&ai_remote, &["rev-parse", "refs/heads/feat/worker-branch"]).trim(),
        worker_sha
    );

    // Chief commits & pushes in attached `web` repo using repo alias `paths: ["web/page.tsx"]` and `paths: ["web"]`.
    let web_file = web_repo.join("page.tsx");
    std::fs::write(
        &web_file,
        "export default function Page() { return null; }\n",
    )
    .unwrap();
    core.edits().record_formatted(
        &core,
        &web_repo,
        chief_id,
        &web_file,
        "",
        "export default function Page() { return null; }\n",
    );
    let web_committed = call(
        &core,
        &HarnessRequest {
            id: "c2".into(),
            project: studio_dir.to_string_lossy().into_owned(),
            agent_id: Some(chief_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "message": "feat(web): add page",
                "paths": ["web/page.tsx"],
            }),
        },
    )
    .await
    .unwrap();
    let web_sha = web_committed["commit"].as_str().unwrap().to_owned();
    let web_pushed = call(
        &core,
        &HarnessRequest {
            id: "p2".into(),
            project: studio_dir.to_string_lossy().into_owned(),
            agent_id: Some(chief_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "push": true,
                "paths": ["web"],
            }),
        },
    )
    .await
    .unwrap();
    assert!(
        web_pushed.get("notPushed").is_none(),
        "multi-repo @Chief pushing attached repo by alias must succeed: {web_pushed}"
    );
    assert_eq!(
        git_in(&web_remote, &["rev-parse", "refs/heads/main"]).trim(),
        web_sha
    );

    // Out-of-project path MUST be rejected for multi-repo @Chief!
    let outside_err = call(
        &core,
        &HarnessRequest {
            id: "p3".into(),
            project: studio_dir.to_string_lossy().into_owned(),
            agent_id: Some(chief_id.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "push": true,
                "paths": [outside_dir.to_string_lossy()],
            }),
        },
    )
    .await
    .unwrap_err();
    assert!(
        outside_err.contains("outside project")
            && outside_err.contains("ai-service")
            && outside_err.contains("web"),
        "out-of-project path must be rejected naming attached repos: {outside_err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn apply_lead_lineage_blocks_lead_hijack_and_local_overwrite_exploits() {
    use crate::server::hosts::team::{Foreign, Role};
    use crate::server::names::LineageEntry;
    use sikemux_wire::protocol::AgentStatus;

    let temp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(temp.path()).unwrap();
    let core = Core::new(Default::default(), None).unwrap();

    let victim_chief = "agent-0000000000000000000000000000v001";
    let victim_closed_lineage = "agent-0000000000000000000000000000v002";
    let victim_top_session = "agent-0000000000000000000000000000v003";
    let victim_foreign = "agent-0000000000000000000000000000v004";
    let evil_lead = "agent-0000000000000000000000000000e001";
    let evil_worker = "agent-0000000000000000000000000000e002";
    let evil_legit_sib = "agent-0000000000000000000000000000e003";
    let dup_target = "agent-0000000000000000000000000000d001";

    let open = |ids: &[&str]| ids.iter().map(|s| (*s).to_owned()).collect::<HashSet<_>>();
    core.names().give(
        Starting {
            agent_id: victim_chief,
            project: root.to_string_lossy().into_owned(),
            provider: Some("claude"),
            resume_id: None,
        },
        open(&[victim_chief]),
    );
    // Victim closed worker without saved session -> stored in closed_lineage.
    core.names()
        .hire(
            Worker {
                agent_id: victim_closed_lineage,
                lead: victim_chief,
                project: None,
                provider: "claude",
                session: None,
                reports: true,
                task: None,
            },
            open(&[victim_chief, victim_closed_lineage]),
        )
        .unwrap();
    core.names()
        .settle(open(&[victim_chief, victim_closed_lineage]));
    core.names().settle(open(&[victim_chief]));
    assert_eq!(
        core.names().leads_of(victim_closed_lineage),
        vec![victim_chief.to_owned()]
    );

    // Victim top-level local agent with saved session -> stored in closed_sessions with lead: None.
    core.names().give(
        Starting {
            agent_id: victim_top_session,
            project: root.to_string_lossy().into_owned(),
            provider: Some("claude"),
            resume_id: Some("sess-top-victim"),
        },
        open(&[victim_chief, victim_top_session]),
    );
    core.names()
        .settle(open(&[victim_chief, victim_top_session]));
    core.names().settle(open(&[victim_chief]));
    assert!(core.names().leads_of(victim_top_session).is_empty());

    // Active foreign worker on another peer host.
    core.hosts().team.add(Foreign {
        agent_id: victim_foreign.into(),
        host: "peer-other".into(),
        name: "VictimForeign".into(),
        cli: "claude".into(),
        project: root.to_string_lossy().into_owned(),
        parent: Some(victim_chief.into()),
        role: Role::Worker,
        status: AgentStatus::Working,
        said: None,
        active_at: Some(1),
        last_heard: Some(1),
        repo: None,
        landed: None,
        landed_head: None,
        branch: None,
        remote_only: false,
        pending: None,
        permission_mode: None,
    });

    // Simulate remote peer calling hosts/spawn with evil_lead (in book.agents with parent: None,
    // NOT in open_agents()) and an adopted worker evil_worker under evil_lead.
    core.names().give(
        Starting {
            agent_id: evil_lead,
            project: root.to_string_lossy().into_owned(),
            provider: Some("claude"),
            resume_id: None,
        },
        open(&[victim_chief, evil_lead]),
    );
    core.names()
        .hire(
            Worker {
                agent_id: evil_worker,
                lead: evil_lead,
                project: None,
                provider: "claude",
                session: None,
                reports: true,
                task: None,
            },
            open(&[victim_chief, evil_lead, evil_worker]),
        )
        .unwrap();

    // Attack payload attempting Exploit A (hijack evil_lead -> victim_chief), Exploit B
    // (reparent closed_lineage, top-level closed_sessions, foreign worker), duplicate agent_id
    // shadowing, plus one legitimate sibling under evil_lead.
    crate::server::hosts::spawn::apply_lead_lineage(
        &core,
        evil_lead,
        vec![
            // Exploit A: claim evil_lead is led by victim_chief
            LineageEntry {
                agent_id: evil_lead.into(),
                name: Some("EvilLead".into()),
                lead: Some(victim_chief.into()),
                project: Some(root.to_string_lossy().into_owned()),
                active_elsewhere: false,
            },
            // Exploit B1: overwrite victim_closed_lineage -> evil_lead
            LineageEntry {
                agent_id: victim_closed_lineage.into(),
                name: Some("Hijacked".into()),
                lead: Some(evil_lead.into()),
                project: Some(root.to_string_lossy().into_owned()),
                active_elsewhere: false,
            },
            // Exploit B2: attach lead to top-level closed_sessions victim
            LineageEntry {
                agent_id: victim_top_session.into(),
                name: Some("HijackedTop".into()),
                lead: Some(evil_lead.into()),
                project: Some(root.to_string_lossy().into_owned()),
                active_elsewhere: false,
            },
            // Exploit B3: overwrite foreign worker tracked in hosts().team
            LineageEntry {
                agent_id: victim_foreign.into(),
                name: Some("HijackedForeign".into()),
                lead: Some(evil_lead.into()),
                project: Some(root.to_string_lossy().into_owned()),
                active_elsewhere: false,
            },
            // Duplicate agent_id: first points at victim_chief (invalid), second at evil_lead
            LineageEntry {
                agent_id: dup_target.into(),
                name: Some("Dup1".into()),
                lead: Some(victim_chief.into()),
                project: Some(root.to_string_lossy().into_owned()),
                active_elsewhere: false,
            },
            LineageEntry {
                agent_id: dup_target.into(),
                name: Some("Dup2".into()),
                lead: Some(evil_lead.into()),
                project: Some(root.to_string_lossy().into_owned()),
                active_elsewhere: false,
            },
            // Legitimate sibling under evil_lead
            LineageEntry {
                agent_id: evil_legit_sib.into(),
                name: Some("LegitSib".into()),
                lead: Some(evil_lead.into()),
                project: Some(root.to_string_lossy().into_owned()),
                active_elsewhere: true,
            },
        ],
    );

    // Exploit A blocked: evil_lead has NO lead, and evil_worker's leads contain only evil_lead.
    assert!(core.names().leads_of(evil_lead).is_empty());
    assert!(
        (core.repo_above().agent_leads)(&core, evil_lead).is_empty(),
        "evil_lead must never gain victim_chief as lead"
    );
    assert_eq!(
        (core.repo_above().agent_leads)(&core, evil_worker),
        vec![evil_lead.to_owned()]
    );

    // Exploit B blocked: none of the victim records were reparented or hijacked.
    assert_eq!(
        core.names().leads_of(victim_closed_lineage),
        vec![victim_chief.to_owned()]
    );
    assert!(core.names().leads_of(victim_top_session).is_empty());
    assert_eq!(
        (core.repo_above().agent_leads)(&core, victim_foreign),
        vec![victim_chief.to_owned()]
    );
    assert!(!core.names().knows_agent(dup_target));

    // Legitimate sibling WAS recorded and can transition active_elsewhere true -> false.
    assert_eq!(
        core.names().leads_of(evil_legit_sib),
        vec![evil_lead.to_owned()]
    );
    assert!(core.names().is_active_elsewhere(evil_legit_sib));
    crate::server::hosts::spawn::apply_lead_lineage(
        &core,
        evil_lead,
        vec![LineageEntry {
            agent_id: evil_legit_sib.into(),
            name: Some("LegitSib".into()),
            lead: Some(evil_lead.into()),
            project: Some(root.to_string_lossy().into_owned()),
            active_elsewhere: false,
        }],
    );
    assert!(!core.names().is_active_elsewhere(evil_legit_sib));
}

#[tokio::test(flavor = "multi_thread")]
async fn multi_repo_target_blocks_cross_project_and_cross_lead_worktrees_and_empty_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(temp.path()).unwrap();
    let proj_a_dir = root.join("project-a");
    let proj_b_dir = root.join("project-b");
    let ai_dir = root.join("ai-service");
    let web_dir = root.join("web");
    let outside_dir = root.join("outside-repo");
    for d in [&proj_a_dir, &proj_b_dir, &ai_dir, &web_dir, &outside_dir] {
        std::fs::create_dir_all(d).unwrap();
    }
    for dir in [&ai_dir, &web_dir, &outside_dir] {
        git_in(dir, &["init", "-q", "-b", "main"]);
        git_in(dir, &["config", "user.name", "t"]);
        git_in(dir, &["config", "user.email", "t@t"]);
        std::fs::write(dir.join("README.md"), "init\n").unwrap();
        git_in(dir, &["add", "README.md"]);
        git_in(dir, &["commit", "-qm", "init"]);
    }
    let wt_proj_b = root.join("ai.wt-proj-b");
    let wt_lead_b = root.join("ai.wt-lead-b");
    git_in(
        &ai_dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/proj-b",
            &wt_proj_b.to_string_lossy(),
        ],
    );
    git_in(
        &ai_dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/lead-b",
            &wt_lead_b.to_string_lossy(),
        ],
    );

    let core = Core::new(Default::default(), None).unwrap();
    let proj_a =
        crate::server::workspace::add_project(&core, AddProjectParams::at(proj_a_dir.clone()))
            .await
            .unwrap();
    core.workspaces()
        .attach_project_repo(&proj_a.id, ai_dir.clone(), Some("ai-service".into()), true)
        .unwrap();
    core.workspaces()
        .attach_project_repo(&proj_a.id, web_dir.clone(), Some("web".into()), false)
        .unwrap();

    let proj_b =
        crate::server::workspace::add_project(&core, AddProjectParams::at(proj_b_dir.clone()))
            .await
            .unwrap();
    core.workspaces()
        .attach_project_repo(&proj_b.id, ai_dir.clone(), Some("ai-service".into()), true)
        .unwrap();

    let chief_a = "agent-0000000000000000000000000000a001";
    let worker_a = "agent-0000000000000000000000000000a002";
    let lead_b = "agent-0000000000000000000000000000b001";
    let worker_b = "agent-0000000000000000000000000000b002";
    let agent_proj_b = "agent-0000000000000000000000000000c001";
    let stray_cwd_agent = "agent-0000000000000000000000000000a003";

    let open = HashSet::from(
        [
            chief_a,
            worker_a,
            lead_b,
            worker_b,
            agent_proj_b,
            stray_cwd_agent,
        ]
        .map(str::to_owned),
    );
    for (id, proj) in [
        (chief_a, &proj_a_dir),
        (lead_b, &proj_a_dir),
        (agent_proj_b, &proj_b_dir),
    ] {
        core.names().give(
            Starting {
                agent_id: id,
                project: proj.to_string_lossy().into_owned(),
                provider: Some("claude"),
                resume_id: None,
            },
            open.clone(),
        );
    }
    for (id, lead) in [
        (worker_a, chief_a),
        (stray_cwd_agent, chief_a),
        (worker_b, lead_b),
    ] {
        core.names()
            .hire(
                Worker {
                    agent_id: id,
                    lead,
                    project: None,
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                open.clone(),
            )
            .unwrap();
    }

    let put = |id: &str, project_id: &str, cwd: &Path, wt: Option<&Path>| {
        let mut draft = serde_json::json!({
            "id": id,
            "title": "claude",
            "provider": "claude",
            "project": project_id,
            "cwd": cwd,
            "permissionMode": "bypass",
        });
        if let Some(wt) = wt {
            draft["worktree"] = serde_json::json!({
                "repo": ai_dir,
                "path": wt,
                "branch": "feat/wt",
                "base": "main",
                "startSha": "",
            });
        }
        core.workspaces()
            .put_agent_draft(serde_json::from_value(draft).unwrap())
            .unwrap();
    };
    put(chief_a, &proj_a.id, &proj_a_dir, None);
    put(worker_a, &proj_a.id, &proj_a_dir, None);
    put(lead_b, &proj_a.id, &proj_a_dir, None);
    put(worker_b, &proj_a.id, &wt_lead_b, Some(&wt_lead_b));
    put(agent_proj_b, &proj_b.id, &wt_proj_b, Some(&wt_proj_b));
    put(stray_cwd_agent, &proj_a.id, &outside_dir, None);

    // 1. Cross-project worktree escape via shared --git-common-dir MUST be rejected.
    let err_cross_proj = checkout_for(
        &core,
        chief_a,
        &proj_a_dir,
        &[wt_proj_b.join("README.md").to_string_lossy().into_owned()],
    )
    .unwrap_err();
    assert!(
        err_cross_proj.contains("another project"),
        "expected cross-project rejection, got: {err_cross_proj}"
    );

    // 2. Cross-lead worktree escape inside the same multi-repo project MUST be rejected.
    let err_cross_lead = checkout_for(
        &core,
        worker_a,
        &proj_a_dir,
        &[wt_lead_b.join("README.md").to_string_lossy().into_owned()],
    )
    .unwrap_err();
    assert!(
        err_cross_lead.contains("Not yours:") && err_cross_lead.contains("another lead"),
        "expected cross-lead rejection, got: {err_cross_lead}"
    );

    // 3. Lead B itself CAN still target its own worker's worktree!
    let (resolved_b, _) = checkout_for(
        &core,
        lead_b,
        &proj_a_dir,
        &[wt_lead_b.join("README.md").to_string_lossy().into_owned()],
    )
    .unwrap();
    assert_eq!(resolved_b, wt_lead_b);

    // 4. Empty `paths` bypass when cwd is outside the multi-repo project MUST be rejected.
    let err_empty_paths = checkout_for(&core, stray_cwd_agent, &proj_a_dir, &[]).unwrap_err();
    assert!(
        err_empty_paths.contains("outside project"),
        "empty paths with out-of-project cwd must be rejected: {err_empty_paths}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_is_active_and_stop_worker_treat_starting_closed_and_stopped_workers_as_inactive() {
    use crate::server::hosts::team::{Foreign, Role};
    use sikemux_wire::protocol::AgentStatus;

    let temp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(temp.path()).unwrap();
    let core = Core::new(Default::default(), None).unwrap();

    let chief = "agent-0000000000000000000000000000p101";
    let fresh_closed = "agent-0000000000000000000000000000p102";
    let stopped_remote = "agent-0000000000000000000000000000p103";

    core.names().give(
        Starting {
            agent_id: chief,
            project: root.to_string_lossy().into_owned(),
            provider: Some("claude"),
            resume_id: None,
        },
        HashSet::from([chief.to_owned()]),
    );
    // Hire fresh_closed (seen == false, within STARTING_MS) without opening it in workspaces.
    core.names()
        .hire(
            Worker {
                agent_id: fresh_closed,
                lead: chief,
                project: None,
                provider: "claude",
                session: None,
                reports: true,
                task: None,
            },
            HashSet::from([chief.to_owned()]),
        )
        .unwrap();
    // Settle keeps it in book.agents during STARTING_MS grace, yet agent_is_active MUST be false!
    core.names().settle(HashSet::from([chief.to_owned()]));
    assert!(core.names().get(fresh_closed).is_some());
    assert!(
        !(core.repo_above().agent_is_active)(&core, fresh_closed),
        "closed local worker still in STARTING_MS grace must not be misclassified as active"
    );

    // Remote worker stopped via hosts::route::stop_worker must preserve closed lineage & inactive state.
    core.hosts().team.add(Foreign {
        agent_id: stopped_remote.into(),
        host: "host-temple".into(),
        name: "StoppedWorker".into(),
        cli: "claude".into(),
        project: root.to_string_lossy().into_owned(),
        parent: Some(chief.into()),
        role: Role::Worker,
        status: AgentStatus::Working,
        said: None,
        active_at: Some(1),
        last_heard: Some(1),
        repo: None,
        landed: None,
        landed_head: None,
        branch: None,
        remote_only: false,
        pending: None,
        permission_mode: None,
    });
    crate::server::hosts::route::pin(&core);
    crate::server::hosts::route::stop_worker(&core, stopped_remote);
    assert!(core.hosts().team.get(stopped_remote).is_none());
    assert!(core.names().knows_agent(stopped_remote));
    assert_eq!(
        (core.repo_above().agent_leads)(&core, stopped_remote),
        vec![chief.to_owned()]
    );
    assert!(!(core.repo_above().agent_is_active)(&core, stopped_remote));
}

#[tokio::test(flavor = "multi_thread")]
async fn closed_sibling_push_respects_active_intermediate_sub_lead() {
    let temp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(temp.path()).unwrap();
    let repo = root.join("repo");
    let remote = root.join("repo.git");
    std::fs::create_dir_all(&repo).unwrap();
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "repo.git"]);
    git_in(&repo, &["init", "-q", "-b", "main"]);
    git_in(&repo, &["config", "user.name", "t"]);
    git_in(&repo, &["config", "user.email", "t@t"]);
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    git_in(&repo, &["add", "base.txt"]);
    git_in(&repo, &["commit", "-qm", "init"]);
    git_in(
        &repo,
        &["remote", "add", "origin", &remote.to_string_lossy()],
    );
    git_in(&repo, &["push", "-q", "-u", "origin", "main"]);

    let wt_a = root.join("repo.wt-a");
    let wt_b = root.join("repo.wt-b");
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/sublead-a",
            &wt_a.to_string_lossy(),
        ],
    );
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/sublead-b",
            &wt_b.to_string_lossy(),
        ],
    );

    let core = Core::new(Default::default(), None).unwrap();
    let project = crate::server::workspace::add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();

    let chief = "agent-0000000000000000000000000000s001";
    let sub_lead_a = "agent-0000000000000000000000000000s002";
    let sub_lead_b = "agent-0000000000000000000000000000s003";
    let worker_a = "agent-0000000000000000000000000000s004";
    let worker_a2 = "agent-0000000000000000000000000000s005";
    let worker_b = "agent-0000000000000000000000000000s006";

    let open = |ids: &[&str]| ids.iter().map(|s| (*s).to_owned()).collect::<HashSet<_>>();
    core.names().give(
        Starting {
            agent_id: chief,
            project: repo.to_string_lossy().into_owned(),
            provider: Some("claude"),
            resume_id: None,
        },
        open(&[chief]),
    );
    for (id, lead) in [
        (sub_lead_a, chief),
        (sub_lead_b, chief),
        (worker_a, sub_lead_a),
        (worker_a2, sub_lead_a),
        (worker_b, sub_lead_b),
    ] {
        core.names()
            .hire(
                Worker {
                    agent_id: id,
                    lead,
                    project: None,
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                open(&[chief, sub_lead_a, sub_lead_b, worker_a, worker_a2, worker_b]),
            )
            .unwrap();
    }
    // Close worker_a while sub_lead_a stays active.
    core.names().settle(open(&[
        chief, sub_lead_a, sub_lead_b, worker_a, worker_a2, worker_b,
    ]));
    core.names()
        .settle(open(&[chief, sub_lead_a, sub_lead_b, worker_a2, worker_b]));

    let put = |id: &str, cwd: &Path| {
        core.workspaces()
            .put_agent_draft(
                serde_json::from_value(serde_json::json!({
                    "id": id,
                    "title": "claude",
                    "provider": "claude",
                    "project": project.id,
                    "cwd": cwd,
                    "permissionMode": "bypass",
                }))
                .unwrap(),
            )
            .unwrap();
    };
    put(chief, &repo);
    put(sub_lead_a, &repo);
    put(sub_lead_b, &repo);
    put(worker_a2, &wt_a);
    put(worker_b, &wt_a);

    let add_signed_commit = |dir: &Path, file: &str, author_id: &str, author_name: &str| {
        std::fs::write(dir.join(file), format!("{author_name}\n")).unwrap();
        git_in(dir, &["add", file]);
        let tree = git_in(dir, &["write-tree"]).trim().to_owned();
        let parent = git_in(dir, &["rev-parse", "HEAD"]).trim().to_owned();
        let made = Commit {
            tree: &tree,
            parents: std::slice::from_ref(&parent),
        };
        let agent = trailers::Agent {
            name: author_name.into(),
            cli: "claude".into(),
            cli_version: None,
            model: None,
            sikemux: None,
            session: None,
            chat: author_id.into(),
        };
        let footer = trailers::footer(&[agent], &made, None);
        let msg = trailers::append(&format!("feat: {file}"), &footer);
        let sha = String::from_utf8(
            run(
                dir,
                &["commit-tree", &tree, "-p", &parent, "-F", "-"],
                None,
                Some(msg.as_bytes()),
            )
            .unwrap(),
        )
        .unwrap()
        .trim()
        .to_owned();
        git_in(dir, &["update-ref", "HEAD", &sha]);
        sha
    };

    let sha_a = add_signed_commit(&wt_a, "a.txt", worker_a, "WorkerA");
    let sha_b_branch = add_signed_commit(&wt_b, "b.txt", worker_a, "WorkerA");

    // 1. SubLeadA is ACTIVE -> WorkerB (under SubLeadB) MUST NOT push WorkerA's closed commit!
    let err = call(
        &core,
        &HarnessRequest {
            id: "1".into(),
            project: repo.to_string_lossy().into_owned(),
            agent_id: Some(worker_b.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "push": true,
                "paths": [wt_a.join("a.txt").to_string_lossy()],
            }),
        },
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("Nothing was pushed") || err.contains("still here") || err.contains("WorkerA"),
        "WorkerB under SubLeadB must be blocked while SubLeadA is active: {err}"
    );

    // 2. WorkerA2 (direct sibling under active SubLeadA) CAN push WorkerA's closed commit!
    let ok_direct_sib = call(
        &core,
        &HarnessRequest {
            id: "2".into(),
            project: repo.to_string_lossy().into_owned(),
            agent_id: Some(worker_a2.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "push": true,
                "paths": [wt_a.join("a.txt").to_string_lossy()],
            }),
        },
    )
    .await
    .unwrap();
    assert!(ok_direct_sib.get("notPushed").is_none(), "{ok_direct_sib}");
    assert_eq!(
        git_in(&remote, &["rev-parse", "refs/heads/feat/sublead-a"]).trim(),
        sha_a
    );

    // 3. Once SubLeadA ALSO closes, WorkerB (sharing @Chief) CAN push WorkerA's commit on wt_b!
    crate::server::workspace::close_agent(&core, sub_lead_a.into()).unwrap();
    assert!(!(core.repo_above().agent_is_active)(&core, sub_lead_a));

    let ok_after_sublead_close = call(
        &core,
        &HarnessRequest {
            id: "3".into(),
            project: repo.to_string_lossy().into_owned(),
            agent_id: Some(worker_b.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "push": true,
                "paths": [wt_b.join("b.txt").to_string_lossy()],
            }),
        },
    )
    .await
    .unwrap();
    assert!(
        ok_after_sublead_close.get("notPushed").is_none(),
        "{ok_after_sublead_close}"
    );
    assert_eq!(
        git_in(&remote, &["rev-parse", "refs/heads/feat/sublead-b"]).trim(),
        sha_b_branch
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn multi_repo_chief_resolves_attached_repo_alias_when_project_root_is_git_repo() {
    let temp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(temp.path()).unwrap();
    let main_repo = root.join("sikemux");
    let ee_repo = root.join("sikemux-ee");
    let docs_repo = root.join("docs-attached");
    let ee_remote = root.join("sikemux-ee.git");
    for d in [&main_repo, &ee_repo, &docs_repo] {
        std::fs::create_dir_all(d).unwrap();
        git_in(d, &["init", "-q", "-b", "main"]);
        git_in(d, &["config", "user.name", "t"]);
        git_in(d, &["config", "user.email", "t@t"]);
        std::fs::write(d.join("README.md"), "init\n").unwrap();
        git_in(d, &["add", "README.md"]);
        git_in(d, &["commit", "-qm", "init"]);
    }
    git_in(
        &root,
        &["init", "-q", "--bare", "-b", "main", "sikemux-ee.git"],
    );
    git_in(
        &ee_repo,
        &["remote", "add", "origin", &ee_remote.to_string_lossy()],
    );
    git_in(&ee_repo, &["push", "-q", "-u", "origin", "main"]);

    // Give main_repo a real `docs/` subdirectory to ensure alias matching never hijacks it.
    std::fs::create_dir_all(main_repo.join("docs")).unwrap();
    std::fs::write(main_repo.join("docs/guide.md"), "root docs\n").unwrap();

    let core = Core::new(Default::default(), None).unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(main_repo.clone()))
            .await
            .unwrap();
    core.workspaces()
        .attach_project_repo(&project.id, main_repo.clone(), Some("sikemux".into()), true)
        .unwrap();
    core.workspaces()
        .attach_project_repo(
            &project.id,
            ee_repo.clone(),
            Some("sikemux-ee".into()),
            false,
        )
        .unwrap();
    core.workspaces()
        .attach_project_repo(&project.id, docs_repo.clone(), Some("docs".into()), false)
        .unwrap();

    let chief = "agent-0000000000000000000000000000g001";
    core.names().name_chief(chief, &main_repo.to_string_lossy());
    core.workspaces()
        .put_agent_draft(
            serde_json::from_value(serde_json::json!({
                "id": chief,
                "title": "antigravity",
                "provider": "antigravity",
                "project": project.id,
                "cwd": main_repo,
                "permissionMode": "bypass",
            }))
            .unwrap(),
        )
        .unwrap();

    // 1. Attached repo alias resolves cleanly even when project root is itself a git repo!
    std::fs::write(ee_repo.join("feature.rs"), "pub fn ee() {}\n").unwrap();
    let committed = call(
        &core,
        &HarnessRequest {
            id: "1".into(),
            project: main_repo.to_string_lossy().into_owned(),
            agent_id: Some(chief.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "message": "feat(ee): add feature",
                "paths": ["sikemux-ee/feature.rs"],
            }),
        },
    )
    .await
    .unwrap();
    let ee_sha = committed["commit"].as_str().unwrap().to_owned();
    let pushed = call(
        &core,
        &HarnessRequest {
            id: "2".into(),
            project: main_repo.to_string_lossy().into_owned(),
            agent_id: Some(chief.into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "push": true,
                "paths": ["sikemux-ee"],
            }),
        },
    )
    .await
    .unwrap();
    assert!(pushed.get("notPushed").is_none(), "{pushed}");
    assert_eq!(
        git_in(&ee_remote, &["rev-parse", "refs/heads/main"]).trim(),
        ee_sha
    );

    // 2. Real subdirectory `docs/guide.md` in main_repo commits to main_repo (not docs_repo).
    let (docs_top, _) = checkout_for(&core, chief, &main_repo, &["docs/guide.md".into()]).unwrap();
    assert_eq!(docs_top, main_repo);
}

#[tokio::test]
async fn viewer_org_project_refuses_all_git_commit_mutations_while_contributor_and_personal_allow()
{
    use sikemux_view::org_catalog::{GitPermission, OrgProjectLink, OrgSyncState, ProjectRole};

    let tmp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(tmp.path()).unwrap();

    let init_repo = |name: &str| {
        let repo = root.join(name);
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "-q", "-b", "main"]);
        git_in(&repo, &["config", "user.name", "t"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        std::fs::write(repo.join("README.md"), format!("{name}\n")).unwrap();
        git_in(&repo, &["add", "README.md"]);
        git_in(&repo, &["commit", "-qm", "init"]);
        repo
    };

    let viewer_dir = init_repo("viewer-org");
    let explicit_ro_dir = init_repo("explicit-ro-org");
    let revoked_dir = init_repo("revoked-org");
    let contrib_dir = init_repo("contrib-org");
    let personal_dir = init_repo("personal-local");

    let core = Core::new(Default::default(), None).unwrap();
    let viewer_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(viewer_dir.clone()))
            .await
            .unwrap();
    let explicit_ro_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(explicit_ro_dir.clone()))
            .await
            .unwrap();
    let revoked_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(revoked_dir.clone()))
            .await
            .unwrap();
    let contrib_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(contrib_dir.clone()))
            .await
            .unwrap();
    let personal_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(personal_dir.clone()))
            .await
            .unwrap();

    let mk_link =
        |slug: &str, role: ProjectRole, can_write: bool, state: OrgSyncState| OrgProjectLink {
            org_id: "org-swishx".into(),
            org_name: Some("SwishX".into()),
            org_logo: None,
            org_project_id: format!("op-{slug}"),
            slug: slug.into(),
            role,
            can_write,
            can_manage: false,
            can_approve_production: false,
            git_permission: if can_write {
                GitPermission::Write
            } else {
                GitPermission::Read
            },
            org_sync_state: state,
            execution_policy: None,
            access_source: None,
            via_break_glass: false,
            vault_epoch: None,
            last_synced_at: None,
            discoverable: false,
            paused: false,
            pending_server_move: None,
        };

    core.workspaces()
        .mutate_projects(|projects, _, _| {
            for p in projects.iter_mut() {
                if p.id == viewer_proj.id {
                    p.org_project = Some(mk_link(
                        "viewer-org",
                        ProjectRole::Viewer,
                        false,
                        OrgSyncState::Active,
                    ));
                } else if p.id == explicit_ro_proj.id {
                    p.org_project = Some(mk_link(
                        "explicit-ro-org",
                        ProjectRole::Contributor,
                        false,
                        OrgSyncState::Active,
                    ));
                } else if p.id == revoked_proj.id {
                    p.org_project = Some(mk_link(
                        "revoked-org",
                        ProjectRole::Contributor,
                        false,
                        OrgSyncState::Revoked,
                    ));
                } else if p.id == contrib_proj.id {
                    p.org_project = Some(mk_link(
                        "contrib-org",
                        ProjectRole::Contributor,
                        true,
                        OrgSyncState::Active,
                    ));
                }
            }
            Ok(())
        })
        .unwrap();

    for (agent_id, proj_id, dir) in [
        ("agent-viewer", &viewer_proj.id, &viewer_dir),
        ("agent-ro", &explicit_ro_proj.id, &explicit_ro_dir),
        ("agent-revoked", &revoked_proj.id, &revoked_dir),
        ("agent-contrib", &contrib_proj.id, &contrib_dir),
        ("agent-personal", &personal_proj.id, &personal_dir),
    ] {
        core.names().name_chief(agent_id, &dir.to_string_lossy());
        core.workspaces()
            .put_agent_draft(
                serde_json::from_value(serde_json::json!({
                    "id": agent_id,
                    "title": "antigravity",
                    "provider": "antigravity",
                    "project": proj_id,
                    "cwd": dir,
                    "permissionMode": "workspace-write",
                }))
                .unwrap(),
            )
            .unwrap();
        std::fs::write(dir.join("note.txt"), "hello\n").unwrap();
    }

    // 1. Viewer role refuses every mutating action (commit, sync, push, land, force).
    for params in [
        serde_json::json!({ "message": "feat: attempt commit" }),
        serde_json::json!({ "sync": true }),
        serde_json::json!({ "push": true }),
        serde_json::json!({ "land": true }),
        serde_json::json!({ "push": true, "force": true }),
    ] {
        let err = call(
            &core,
            &HarnessRequest {
                id: "v".into(),
                project: viewer_dir.to_string_lossy().into_owned(),
                agent_id: Some("agent-viewer".into()),
                method: "git.commit".into(),
                params: params.clone(),
            },
        )
        .await
        .expect_err(&format!("viewer must be refused for {params}"));
        assert!(err.contains("read-only"), "{err}");
        assert!(err.contains("viewer"), "{err}");
        assert!(
            err.contains(sikemux_base::cli::tool_hints::WORK_CREATE_TEAMMATE),
            "{err}"
        );
        assert!(err.contains("work_request"), "{err}");
    }

    // 2. Explicit `!can_write` and revoked org projects are also refused.
    for (agent_id, dir) in [
        ("agent-ro", &explicit_ro_dir),
        ("agent-revoked", &revoked_dir),
    ] {
        let err = call(
            &core,
            &HarnessRequest {
                id: "ro".into(),
                project: dir.to_string_lossy().into_owned(),
                agent_id: Some(agent_id.into()),
                method: "git.commit".into(),
                params: serde_json::json!({ "message": "feat: attempt" }),
            },
        )
        .await
        .expect_err("non-writable org project must be refused");
        assert!(err.contains("read-only"), "{err}");
        assert!(err.contains("work_request"), "{err}");
    }

    // 3. Mismatched `agent.project` (contributor) vs `agent.cwd` (viewer) is still refused.
    core.workspaces()
        .put_agent_draft(
            serde_json::from_value(serde_json::json!({
                "id": "agent-mismatched",
                "title": "antigravity",
                "provider": "antigravity",
                "project": contrib_proj.id,
                "cwd": viewer_dir,
                "permissionMode": "workspace-write",
            }))
            .unwrap(),
        )
        .unwrap();
    let err = call(
        &core,
        &HarnessRequest {
            id: "mismatch".into(),
            project: contrib_dir.to_string_lossy().into_owned(),
            agent_id: Some("agent-mismatched".into()),
            method: "git.commit".into(),
            params: serde_json::json!({
                "message": "feat: mismatched cwd attempt",
                "paths": ["note.txt"],
            }),
        },
    )
    .await
    .expect_err("mismatched contributor project + viewer cwd must be refused");
    assert!(err.contains("read-only") && err.contains("viewer"), "{err}");

    // 4. Active Contributor org project and personal (non-org) project commit normally.
    for (agent_id, dir) in [
        ("agent-contrib", &contrib_dir),
        ("agent-personal", &personal_dir),
    ] {
        let ok = call(
            &core,
            &HarnessRequest {
                id: "ok".into(),
                project: dir.to_string_lossy().into_owned(),
                agent_id: Some(agent_id.into()),
                method: "git.commit".into(),
                params: serde_json::json!({
                    "message": "feat: allowed commit",
                    "paths": ["note.txt"],
                }),
            },
        )
        .await
        .expect("contributor and personal projects must commit cleanly");
        assert!(ok["commit"].as_str().is_some(), "{ok}");
    }
}
