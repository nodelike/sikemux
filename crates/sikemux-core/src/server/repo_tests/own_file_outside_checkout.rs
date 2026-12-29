use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

use serde_json::json;
use sikemux_process::clock::epoch_ms;
use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

use crate::git::Git;
use crate::server::chat::Origin;
use crate::server::chat_state::ChatParts;
use crate::server::collisions::Written;
use crate::server::names::Starting;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, ServerCore};

fn git_init(dir: &Path) {
    Git::quick(dir).trimmed(&["init", "-q"]).unwrap();
}

/// A chat of `agent_id` at work in `dir`.
fn chat_in(core: &Arc<Core>, agent_id: &str, dir: &Path) -> impl Sized {
    let launch = ChatLaunch {
        agent_id: agent_id.into(),
        provider: "claude".into(),
        cwd: dir.to_path_buf(),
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
    };
    core.chats()
        .insert(core, launch, Origin::default(), None)
        .unwrap()
}

/// @Rolo, in a checkout of its own, ran `sed -i` on a mockup it had written in the main
/// checkout, kept there only because docs/research is ignored. The core left @Rolo out for
/// working elsewhere and told it @Kaede, busy with a command of its own, changed its lines.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_editing_its_own_file_outside_its_checkout_is_its_writer() {
    let core = Core::new(Default::default(), None).unwrap();
    let main = tempfile::tempdir().unwrap();
    let own = tempfile::tempdir().unwrap();
    git_init(main.path());
    git_init(own.path());
    let main_top = sikemux_process::files::real_path(main.path()).unwrap();
    let project = main_top.to_string_lossy().into_owned();
    for agent_id in ["rolo", "kaede"] {
        let starting = Starting {
            agent_id,
            project: project.clone(),
            provider: None,
            resume_id: None,
        };
        core.names().give(starting, HashSet::new());
    }
    let _chat = chat_in(&core, "rolo", own.path());
    let place = main_top.join("dir_b.py");
    std::fs::write(&place, "a\nb\n").unwrap();
    let read = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "read-1",
        "kind": "read", "status": "completed", "locations": [{ "path": place }] });
    core.collisions().saw("rolo", own.path(), &read);
    let run = |agent: &str, command: &str| {
        let update = json!({ "sessionUpdate": "tool_call", "toolCallId": "run-1",
            "kind": "execute", "status": "in_progress", "rawInput": { "command": command } });
        core.collisions().saw(agent, own.path(), &update);
    };
    run(
        "rolo",
        &format!("cd {project} && sed -i '' 's/a/c/' dir_b.py"),
    );
    run("kaede", "cargo test");
    std::fs::write(&place, "c\nb\n").unwrap();
    let written = Written {
        at: epoch_ms(),
        exact: false,
    };

    let (shells, terminals) = core
        .collisions()
        .writers(&core, &[], &project, &place, written);
    assert_eq!(shells, BTreeSet::from(["rolo".to_owned()]));
    assert!(terminals.is_empty());
}

/// @Tsuruno ran `sed -i` on `app/src/ui/mod.rs` in its own checkout while @Okita, in another, ran
/// a command naming its own `hosts/mod.rs`. The lines became shared between the two, so
/// @Tsuruno's commit left them out and did not build.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_naming_its_own_file_of_the_same_name_is_not_a_writer_elsewhere() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = sikemux_process::files::real_path(dir.path())
        .unwrap()
        .join("sikemux");
    let copies = project.with_extension("worktrees");
    let project = project.to_string_lossy().into_owned();
    let agents = ["tsuruno", "okita"];
    let mut chats = Vec::new();
    for agent_id in agents {
        let own = copies.join(format!("feat-{agent_id}"));
        std::fs::create_dir_all(&own).unwrap();
        git_init(&own);
        let starting = Starting {
            agent_id,
            project: project.clone(),
            provider: None,
            resume_id: None,
        };
        core.names().give(starting, HashSet::new());
        chats.push(chat_in(&core, agent_id, &own));
    }
    let run = |agent: &str, command: &str| {
        let own = copies.join(format!("feat-{agent}"));
        let command = format!("cd {} && {command}", own.display());
        let update = json!({ "sessionUpdate": "tool_call", "toolCallId": "run-1",
            "kind": "execute", "status": "in_progress", "rawInput": { "command": command } });
        core.collisions().saw(agent, &own, &update);
    };
    run("tsuruno", "sed -i '' 's/a/b/' app/src/ui/mod.rs");
    run(
        "okita",
        "cargo check; cat crates/sikemux-core/src/server/hosts/mod.rs",
    );
    let place = copies.join("feat-tsuruno/app/src/ui/mod.rs");
    let written = Written {
        at: epoch_ms(),
        exact: false,
    };

    let (shells, _) = core
        .collisions()
        .writers(&core, &[], &project, &place, written);
    assert_eq!(shells, BTreeSet::from(["tsuruno".to_owned()]));
}

/// @Aizawa in the main checkout ran a shell command in sibling worktree
/// `marketingiq-web.worktrees/chore-ciq-1625-...` naming `scripts/with-host-lock.mjs`.
/// Because `reaches()` stopped at the shared `marketingiq-web.worktrees` parent instead of the
/// target worktree's own checkout root, @Naoto's edits in
/// `marketingiq-web.worktrees/chore-ciq-1617-.../scripts/with-host-lock.mjs` were misattributed
/// to @Aizawa and refused by `git_commit`.
#[tokio::test(flavor = "multi_thread")]
async fn main_checkout_and_polyrepo_commands_in_sibling_worktree_do_not_bleed_across_worktrees() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let polyrepo = sikemux_process::files::real_path(dir.path()).unwrap();
    let main = polyrepo.join("marketingiq-web");
    std::fs::create_dir_all(main.join("scripts")).unwrap();
    git_init(&main);
    let git = |cwd: &Path, args: &[&str]| {
        Git::quick(cwd).trimmed(args).unwrap();
    };
    git(&main, &["config", "user.name", "Test"]);
    git(&main, &["config", "user.email", "test@example.com"]);
    std::fs::write(
        main.join("scripts/with-host-lock.mjs"),
        "const base = 1;\nconst heavyHeld = Boolean(env.HEAVY);\nchildEnv.MIQ_HOST_LOCK_HELD_HEAVY = '1';\nexport { base, heavyHeld };\n",
    )
    .unwrap();
    git(&main, &["add", "scripts/with-host-lock.mjs"]);
    git(&main, &["commit", "-q", "-m", "initial"]);

    let worktrees = polyrepo.join("marketingiq-web.worktrees");
    let wt_naoto = worktrees.join("chore-ciq-1617-local-tooling-and-lock");
    let wt_aizawa = worktrees.join("chore-ciq-1625-design-system-wave-0b-gates");
    std::fs::create_dir_all(&worktrees).unwrap();
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "chore/ciq-1617",
            wt_naoto.to_str().unwrap(),
        ],
    );
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "chore/ciq-1625",
            wt_aizawa.to_str().unwrap(),
        ],
    );

    let project = main.to_string_lossy().into_owned();
    for agent_id in ["naoto", "aizawa", "poly"] {
        let starting = Starting {
            agent_id,
            project: project.clone(),
            provider: None,
            resume_id: None,
        };
        core.names().give(starting, HashSet::new());
    }

    use sikemux_remote::server::workspace::AddProjectParamsExt;
    let ws_project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(polyrepo.clone()),
    )
    .await
    .unwrap();
    let draft: serde_json::Map<String, serde_json::Value> = serde_json::from_value(json!({
        "id": "naoto",
        "provider": "antigravity",
        "project": ws_project.id,
        "cwd": wt_naoto,
        "title": "naoto",
        "permissionMode": "bypass",
    }))
    .unwrap();
    core.workspaces().put_agent_draft(draft).unwrap();
    core.workspaces()
        .edit_agent("naoto", |agent| {
            agent.worktree = Some(crate::server::worktree::AgentWorktree {
                repo: main.clone(),
                path: wt_naoto.clone(),
                branch: "chore/ciq-1617".to_owned(),
                base: Some("main".to_owned()),
                start_sha: String::new(),
                name: "ciq_1617".to_owned(),
                first_port: None,
            });
        })
        .unwrap();

    let _naoto_chat = chat_in(&core, "naoto", &wt_naoto);
    let _aizawa_chat = chat_in(&core, "aizawa", &main);
    let _poly_chat = chat_in(&core, "poly", &polyrepo);

    let run = |agent: &str, cwd: &Path, id: &str, command: &str| {
        let update = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": command }
        });
        core.collisions().saw(agent, cwd, &update);
    };
    run(
        "aizawa",
        &main,
        "aizawa-cmd",
        &format!(
            "WT={} && cd \"$WT\" && node scripts/with-host-lock.mjs --check",
            wt_aizawa.display()
        ),
    );
    run(
        "poly",
        &polyrepo,
        "poly-sibling",
        "cd marketingiq-web.worktrees/chore-ciq-1625-design-system-wave-0b-gates && node scripts/with-host-lock.mjs --check",
    );

    let naoto_file = wt_naoto.join("scripts/with-host-lock.mjs");
    // @Naoto deletes `childEnv.MIQ_HOST_LOCK_HELD_HEAVY = '1';` and simplifies `heavyHeld`.
    std::fs::write(
        &naoto_file,
        "const base = 1;\nconst heavyHeld = false;\nexport { base, heavyHeld };\n",
    )
    .unwrap();
    let written = Written {
        at: epoch_ms(),
        exact: false,
    };

    // Neither @Aizawa (main checkout) nor @Poly (polyrepo root) may be blamed for @Naoto's file.
    let (shells, terminals) = core
        .collisions()
        .writers(&core, &[], &project, &naoto_file, written);
    assert!(
        shells.is_empty() && terminals.is_empty(),
        "sibling worktree commands must not attribute writers to another worktree: shells={shells:?}, terminals={terminals:?}"
    );

    // Committing @Naoto's edit + deletion in its isolated own worktree succeeds cleanly.
    let committed = crate::server::edits::commit::commit(
        &core,
        &wt_naoto,
        "naoto",
        "simplify heavy lock check",
        &["scripts/with-host-lock.mjs".to_owned()],
    );
    assert!(
        committed.is_ok(),
        "isolated own-worktree commit should take all of @Naoto's hunks including deletions: {:?}",
        committed.err().map(String::from)
    );
    let diff_after = Git::quick(&wt_naoto)
        .trimmed(&["status", "--porcelain"])
        .unwrap();
    assert!(
        diff_after.is_empty(),
        "all modified and deleted hunks must be committed cleanly: {diff_after}"
    );

    // Conversely, a polyrepo-root command that explicitly names @Naoto's worktree root AND the
    // file IS attributed as a writer of that file.
    run(
        "poly",
        &polyrepo,
        "poly-target",
        "cd marketingiq-web.worktrees/chore-ciq-1617-local-tooling-and-lock && sed -i '' 's/base = 1/base = 2/' scripts/with-host-lock.mjs",
    );
    let (shells, _) = core.collisions().writers(
        &core,
        &[],
        &project,
        &naoto_file,
        Written {
            at: epoch_ms(),
            exact: false,
        },
    );
    assert_eq!(shells, BTreeSet::from(["poly".to_owned()]));
}

/// A polyrepo-root agent (`checkout_of == None`) with a sibling-worktree command naming the same
/// file in the same grace window must have that sibling command stripped so `writers_with_named`
/// cannot misclassify it as `naming` and drop the worktree's real writer. Meanwhile an execute
/// call with `command == None` by a polyrepo agent that `saw` the file must not be dropped by
/// vacuous truth.
#[tokio::test(flavor = "multi_thread")]
async fn polyrepo_other_checkout_commands_are_stripped_and_commandless_seen_exec_kept() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let polyrepo = sikemux_process::files::real_path(dir.path()).unwrap();
    let main = polyrepo.join("marketingiq-web");
    std::fs::create_dir_all(main.join("scripts")).unwrap();
    git_init(&main);
    let git = |cwd: &Path, args: &[&str]| {
        Git::quick(cwd).trimmed(args).unwrap();
    };
    git(&main, &["config", "user.name", "Test"]);
    git(&main, &["config", "user.email", "test@example.com"]);
    std::fs::write(main.join("scripts/with-host-lock.mjs"), "const a = 1;\n").unwrap();
    git(&main, &["add", "scripts/with-host-lock.mjs"]);
    git(&main, &["commit", "-q", "-m", "initial"]);

    let worktrees = polyrepo.join("marketingiq-web.worktrees");
    let wt_naoto = worktrees.join("chore-ciq-1617");
    let wt_aizawa = worktrees.join("chore-ciq-1625");
    std::fs::create_dir_all(&worktrees).unwrap();
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "chore/ciq-1617",
            wt_naoto.to_str().unwrap(),
        ],
    );
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "chore/ciq-1625",
            wt_aizawa.to_str().unwrap(),
        ],
    );

    let project = main.to_string_lossy().into_owned();
    for agent_id in ["naoto", "poly", "poly-cmdless"] {
        let starting = Starting {
            agent_id,
            project: project.clone(),
            provider: None,
            resume_id: None,
        };
        core.names().give(starting, HashSet::new());
    }

    use sikemux_remote::server::workspace::AddProjectParamsExt;
    let ws_project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(polyrepo.clone()),
    )
    .await
    .unwrap();
    let draft: serde_json::Map<String, serde_json::Value> = serde_json::from_value(json!({
        "id": "naoto",
        "provider": "antigravity",
        "project": ws_project.id,
        "cwd": wt_naoto,
        "title": "naoto",
        "permissionMode": "bypass",
    }))
    .unwrap();
    core.workspaces().put_agent_draft(draft).unwrap();
    core.workspaces()
        .edit_agent("naoto", |agent| {
            agent.worktree = Some(crate::server::worktree::AgentWorktree {
                repo: main.clone(),
                path: wt_naoto.clone(),
                branch: "chore/ciq-1617".to_owned(),
                base: Some("main".to_owned()),
                start_sha: String::new(),
                name: "ciq_1617".to_owned(),
                first_port: None,
            });
        })
        .unwrap();

    let _naoto_chat = chat_in(&core, "naoto", &wt_naoto);
    let _poly_chat = chat_in(&core, "poly", &polyrepo);
    let _poly_cmdless_chat = chat_in(&core, "poly-cmdless", &polyrepo);

    let naoto_file = wt_naoto.join("scripts/with-host-lock.mjs");

    // `poly` read `naoto_file`, ran a sibling-worktree command naming `with-host-lock.mjs`,
    // AND ran an unrelated local command (`npm test`). `naoto` ran `npm test` in its worktree.
    let read = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "poly-read",
        "kind": "read",
        "status": "completed",
        "locations": [{ "path": naoto_file }]
    });
    core.collisions().saw("poly", &polyrepo, &read);
    core.collisions().saw(
        "poly",
        &polyrepo,
        &json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "poly-sibling",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": {
                "command": "cd marketingiq-web.worktrees/chore-ciq-1625 && node scripts/with-host-lock.mjs"
            }
        }),
    );
    core.collisions().saw(
        "poly",
        &polyrepo,
        &json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "poly-local",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "npm test" }
        }),
    );
    core.collisions().saw(
        "naoto",
        &wt_naoto,
        &json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "naoto-local",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "command": "npm test" }
        }),
    );

    // `poly-cmdless` read `naoto_file` and ran an execute call with no command text.
    core.collisions().saw("poly-cmdless", &polyrepo, &read);
    core.collisions().saw(
        "poly-cmdless",
        &polyrepo,
        &json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "cmdless-exec",
            "kind": "execute",
            "status": "in_progress"
        }),
    );

    let written = Written {
        at: epoch_ms(),
        exact: false,
    };
    assert!(
        !core
            .collisions()
            .command_named(&core, &[], &project, "poly", &naoto_file, written),
        "stripped sibling-worktree command must not classify poly as naming naoto_file"
    );
    let (shells, _) = core
        .collisions()
        .writers(&core, &[], &project, &naoto_file, written);
    assert_eq!(
        shells,
        BTreeSet::from([
            "naoto".to_owned(),
            "poly".to_owned(),
            "poly-cmdless".to_owned(),
        ]),
        "naoto must remain attributed alongside poly and commandless seen exec"
    );
}
