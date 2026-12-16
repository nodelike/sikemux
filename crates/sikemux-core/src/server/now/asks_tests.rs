use super::*;
use crate::server::turn_state::Work;
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::server::ServerCore;

fn git(dir: &Path, args: &[&str]) {
    let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
    all.extend(args);
    Git::quick(dir).trimmed(&all).expect("git");
}

fn open(core: &Core, id: &str, project: &str, cwd: &Path) {
    let agent = json!({
        "id": id,
        "provider": "claude",
        "project": project,
        "cwd": cwd,
        "title": id,
        "permissionMode": "auto",
    });
    (core
        .workspaces()
        .put_agent_draft(agent.as_object().cloned().expect("an object")))
    .expect("the agent");
    core.inbox().started(id);
}

fn works_at(core: &Core, agent: &str, project: &str, head: &str, own: Option<&str>) {
    let work = Work {
        changes: WorkAt::Landed,
        head: Some(head.to_owned()),
        head_at: None,
        project: project.to_owned(),
        can_try: false,
        own: own
            .map(|own| format!("{own} its change"))
            .into_iter()
            .collect(),
        shared: 0,
    };
    core.inbox().keep_work(agent, work);
    let fix = Fix {
        commit: own.unwrap_or(head).to_owned(),
        own: own.is_some(),
        at: FixAt::Landed,
        release: None,
    };
    core.now().fixes.locked().insert(agent.to_owned(), fix);
    work_read(core, agent);
}

fn ask(core: &Core, folder: &str, id: u64) -> Option<Asked> {
    let state = core.boards().state.locked();
    state.of(folder)?.card(id).ok()?.asked().cloned()
}

/// The Tasks view of 19 Nov: the person's question "No more fables right?" to @Chief and to
/// @Lille finished with @Kaori's and @Lille's unrelated lands, and @Shenhua's pacman fix with
/// main's head that @Toshiro landed.
#[tokio::test(flavor = "multi_thread")]
async fn only_work_handed_on_is_a_task_and_only_its_own_commit_lands_it() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(
        dir.path(),
        &["commit", "-q", "--allow-empty", "-m", "start"],
    );
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let folder = project.path.to_string_lossy().into_owned();
    for agent in ["chief", "kaori", "lille", "shenhua"] {
        open(&core, agent, &project.id, dir.path());
    }
    let main_head = "c858c2431a1b2c3d4e5f60718293a4b5c6d7e8f9";
    works_at(&core, "lille", &folder, main_head, None);
    works_at(&core, "shenhua", &folder, main_head, None);

    let to_chief = asked(&core, "chief", "No more fables right bruv?", &[], None).unwrap();
    handed(&core, "chief", &["kaori".into()], &[], None, false, true);
    turn_ended(&core, "chief");
    works_at(&core, "kaori", &folder, "1ee1fea2a", Some("1ee1fea2a"));
    assert!(ask(&core, &folder, to_chief).is_none(), "#712");

    let to_lille = asked(&core, "lille", "No more fables right?", &[], None).unwrap();
    turn_ended(&core, "lille");
    works_at(&core, "lille", &folder, "08f18e971", Some("08f18e971"));
    assert!(ask(&core, &folder, to_lille).is_none(), "#711");

    let pacman = asked(
        &core,
        "chief",
        "Restart fails after a pacman update",
        &[],
        None,
    )
    .unwrap();
    let title = Some("Fix restart after pacman update");
    handed(&core, "chief", &["shenhua".into()], &[], title, true, true);
    turn_ended(&core, "chief");
    works_at(
        &core,
        "shenhua",
        &folder,
        "0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e",
        None,
    );
    assert_eq!(ask(&core, &folder, pacman).unwrap().commit, None, "#713");

    works_at(&core, "shenhua", &folder, "5ae7c0ffe", Some("5ae7c0ffe"));
    works_at(&core, "shenhua", &folder, "7b1d2e3f4", Some("7b1d2e3f4"));
    let landed = ask(&core, &folder, pacman).unwrap();
    assert_eq!(landed.commit.as_deref(), Some("5ae7c0ffe"));
    assert_eq!(landed.name.as_deref(), title);
}

#[test]
fn a_commit_of_a_repository_inside_the_project_folder_is_found() {
    let folder = tempfile::tempdir().expect("tempdir");
    let web = folder.path().join("web");
    std::fs::create_dir(&web).expect("repository folder");
    Git::quick(&web).trimmed(&["init", "-q"]).expect("init");
    Git::quick(&web)
        .trimmed(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "c",
        ])
        .expect("commit");
    let head = Git::quick(&web)
        .trimmed(&["rev-parse", "HEAD"])
        .expect("head");

    assert_eq!(
        commit_in(folder.path(), head.get(..9).expect("short id")),
        Some(head)
    );
    assert_eq!(commit_in(folder.path(), "0000000"), None);
}
