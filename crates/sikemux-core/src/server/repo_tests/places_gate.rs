#![allow(unused_imports)]

use crate::server::changed::ChangedCore;
use crate::server::changed::{Topic, What};
use crate::server::connection::blocking;
use crate::server::places::judge::{Goes, Judged};
use crate::server::places::place::{Place, GITHUB_RELEASES};
use crate::server::{Core, CoreResult};
use crate::ship::Ship;
use serde::{Deserialize, Serialize};
use sikemux_calls::places::{AddPlaceParams, PlaceLevelParams, PlacesParams, SeenParams};
use sikemux_process::clock::epoch_ms;
use sikemux_view::calls::CallKind;
use sikemux_view::memory::Learned;
use sikemux_view::places::{Places, Seen};

use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::ServerCore;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sikemux_view::calls::{CallResult, CallState, CallWhy, PersonCall};
use sikemux_view::inbox::ShipKind;
use sikemux_view::places::{Level, Recognise};
use sikemux_view::slice::Verdict;

use crate::server::access::Peer;
use crate::server::part::Part;
use crate::server::places::place::new_place;
use crate::server::places::push::tests::git;
use crate::server::places::*;
use crate::server::ship::{self, Deploy, HoldParams};
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::ship::Target;

/// A clone on branch `work` with one change against main, as an agent's checkout.
fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin.git");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(
        dir.path(),
        &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
    );
    git(&work, &["init", "-b", "main"]);
    std::fs::write(work.join("app.txt"), "one\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-m", "first"]);
    git(
        &work,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&work, &["push", "-u", "origin", "main"]);
    git(&work, &["remote", "set-head", "origin", "main"]);
    git(&work, &["checkout", "-b", "work"]);
    std::fs::write(work.join("app.txt"), "two\n").unwrap();
    git(&work, &["commit", "-am", "two"]);
    dir
}

fn vercel_place() -> Place {
    let fact = Recognise::VercelTarget { production: true };
    new_place("acme.dev on Vercel", true, vec![fact], None)
}

fn database_place() -> Place {
    let fact = Recognise::Database {
        name: "main".into(),
    };
    new_place("The main database", true, vec![fact], None)
}

/// A core whose agent `agent` works in `project`, which keeps `places`, confirmed.
fn core_at(data: Option<&Path>, project: &str, places: Vec<Place>) -> Arc<Core> {
    let core = Core::new(Default::default(), data).unwrap();
    let adopted = crate::server::names::Adopted {
        agent_id: "agent",
        name: "Ada",
        project: project.to_owned(),
        parent: None,
        provider: "claude",
        reports: false,
        task: None,
    };
    core.names().adopt(adopted, ["agent".to_owned()].into());
    change(&core, project, |kept| {
        kept.places = places;
        kept.confirmed = Some(1);
        Ok(())
    })
    .unwrap();
    core
}

fn deploy(what: &str) -> Ship {
    Ship {
        kind: ShipKind::Deploy,
        what: what.to_owned(),
        target: Some(Target::Vercel { production: true }),
    }
}

fn write(sql: &str) -> Ship {
    Ship {
        kind: ShipKind::ProductionWrite,
        what: format!("db_query {sql}"),
        target: Some(Target::Database {
            name: "main".into(),
        }),
    }
}

/// A release workflow run by pushed tags that tells its nightly tags apart from the rest.
const TAG_RELEASES: &str = r#"name: Release
on:
  push:
    tags: ["v*"]
jobs:
  publish:
    runs-on: ubuntu-latest
    steps:
      - run: gh release create "$GITHUB_REF_NAME" --prerelease
        if: ${{ contains(github.ref_name, '-nightly.') }}
      - run: gh release create "$GITHUB_REF_NAME" --latest
        if: ${{ !contains(github.ref_name, '-nightly.') }}
"#;

fn run(core: &Core, ship: Ship, cwd: &Path) -> Result<Option<Deploy>, String> {
    ship::check(core, "agent", ship, cwd)
}

fn open_calls(core: &Core) -> Vec<PersonCall> {
    (crate::server::person_calls::shown(core).into_iter())
        .filter(|call| call.state == CallState::Open)
        .collect()
}

async fn answer(core: &Arc<Core>, id: &str, option: &str) {
    let seen = sikemux_view::calls::CallParams { id: id.to_owned() };
    let _ = crate::server::person_calls::seen(core, &Peer::App, seen);
    let hold = HoldParams {
        hold: id.to_owned(),
    };
    crate::server::person_calls::answer_hold(core, &Peer::App, hold, option)
        .await
        .unwrap();
}

fn work_of(dir: &tempfile::TempDir) -> (PathBuf, String) {
    let work = dir.path().join("work");
    (work.clone(), work.to_string_lossy().into_owned())
}

/// The person approved one statement on a production database, and every later write ran.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_covers_any_other_action_once_exactly_as_asked() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let core = core_at(None, &project, vec![database_place()]);
    assert!(run(&core, write("UPDATE users SET a=1 WHERE id=5"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "allow").await;
    assert!(run(&core, write("DROP TABLE users"), &cwd).is_err());
    assert!(run(&core, write("UPDATE users SET a=1 WHERE id=5"), &cwd).is_ok());
    assert!(run(&core, write("UPDATE users SET a=1 WHERE id=5"), &cwd).is_err());
}

/// An agent changed a production server over SSH on 2026-11-25, and the gate neither held
/// it nor listed it.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_over_ssh_is_listed_until_its_host_is_production() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let line = "ssh -o BatchMode=yes citadel 'rm -f /srv/production/web.env; \
                systemctl disable --now web.timer'";
    let change = || {
        let mut ships =
            crate::ship::of_command(line, &[], crate::ship::Looks::Every, &cwd, &|_| None);
        assert_eq!(ships.len(), 1);
        ships.remove(0)
    };
    let core = core_at(None, &project, Vec::new());
    assert!(run(&core, change(), &cwd).is_ok());
    let seen: Vec<String> = (core.places().of(&project).unplaced.iter())
        .map(|unplaced| unplaced.seen.what.clone())
        .collect();
    assert_eq!(seen, ["citadel on SSH"]);

    let citadel = |level| {
        let mut place = judge::stage_place(crate::ship::SSH, "citadel", None);
        place.shown.production = true;
        place.shown.level = level;
        place
    };
    let held = core_at(None, &project, vec![citadel(Level::Mine)]);
    assert!(run(&held, change(), &cwd).is_err());
    assert_eq!(open_calls(&held).len(), 1);

    let trusted = core_at(None, &project, vec![citadel(Level::Yours)]);
    assert!(run(&trusted, change(), &cwd).is_ok());
    assert!(open_calls(&trusted).is_empty());
}

/// Work changed while its call waited, and every tap was refused with nobody told.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_whose_work_changed_is_withdrawn_and_the_next_try_asks_again() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let core = core_at(None, &project, vec![vercel_place()]);
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let first = open_calls(&core).remove(0);
    std::fs::write(cwd.join("new.txt"), "x").unwrap();
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let open = open_calls(&core);
    assert_eq!(open.len(), 1);
    assert_ne!(open[0].id, first.id);
    let withdrawn = (crate::server::person_calls::shown(&core).into_iter())
        .find(|call| call.id == first.id)
        .unwrap();
    assert_eq!(
        withdrawn.outcome.map(|outcome| outcome.result),
        Some(CallResult::Withdrawn)
    );
    answer(&core, &open[0].id, "refuse").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_agent_waits_on_no_more_calls_than_sikemux_keeps() {
    let core = core_at(None, "/tmp/sikemux-gate-cap", vec![database_place()]);
    for at in 0..40 {
        let _ = run(
            &core,
            write(&format!("UPDATE t SET a={at}")),
            Path::new("/nowhere"),
        );
    }
    assert!(open_calls(&core).len() <= 16, "{}", open_calls(&core).len());
}

/// Each command of a deploy at "tell me" raised a call of its own, born shipped.
#[tokio::test(flavor = "multi_thread")]
async fn tell_me_tells_once_per_deploy_when_it_ends() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let mut place = vercel_place();
    place.shown.level = Level::TellMe;
    let core = core_at(None, &project, vec![place]);
    let first = run(&core, deploy("vercel --prod"), &cwd).unwrap().unwrap();
    let second = run(&core, deploy("vercel deploy --prod"), &cwd)
        .unwrap()
        .unwrap();
    assert!(crate::server::person_calls::shown(&core).is_empty());
    ship::ended(core.clone(), first, Some(Verdict::Failed)).await;
    ship::ended(core.clone(), second, Some(Verdict::Passed)).await;
    let told = crate::server::person_calls::shown(&core);
    assert_eq!(told.len(), 1);
    assert_eq!(
        told[0].outcome.as_ref().map(|outcome| outcome.result),
        Some(CallResult::Shipped)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yes_from_before_a_restart_passes_nothing() {
    let dir = repo();
    let data = tempfile::tempdir().unwrap();
    let (cwd, project) = work_of(&dir);
    let core = core_at(Some(data.path()), &project, vec![vercel_place()]);
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "allow").await;
    drop(core);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let again = core_at(Some(data.path()), &project, vec![vercel_place()]);
    assert!(run(&again, deploy("vercel --prod"), &cwd).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yes_covers_neither_another_place_nor_another_project() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let core = core_at(None, &project, vec![vercel_place(), database_place()]);
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "allow").await;
    assert!(run(&core, write("UPDATE t SET a=1"), &cwd).is_err());
    let elsewhere = core_at(None, "/tmp/sikemux-gate-elsewhere", vec![vercel_place()]);
    let calls = crate::server::person_calls::shown(&core);
    assert!(calls.iter().all(|call| call.project == project));
    assert!(run(&elsewhere, deploy("vercel --prod"), &cwd).is_err());
}

/// `cd ~ && kubectl --context staging apply` escaped a context the person counted.
#[test]
fn places_are_the_agents_project_not_the_commands_folder() {
    let counted = new_place(
        "Kubernetes context staging",
        true,
        vec![Recognise::KubeContext {
            name: "staging".into(),
        }],
        None,
    );
    let core = core_at(None, "/tmp/sikemux-gate-project", vec![counted]);
    let ship = Ship {
        kind: ShipKind::Deploy,
        what: "kubectl --context staging apply -f x".into(),
        target: Some(Target::KubeContext {
            name: "staging".into(),
        }),
    };
    assert!(run(&core, ship, Path::new("/tmp")).is_err());
}

/// One `terraform apply` with no workspace kept a place for the bare word, which then held a
/// dev workspace and, moved to yours, freed a production one.
#[test]
fn a_target_with_no_name_keeps_no_place() {
    let core = core_at(None, "/tmp/sikemux-gate-unnamed", Vec::new());
    let bare = Ship {
        kind: ShipKind::Deploy,
        what: "terraform apply".into(),
        target: None,
    };
    assert!(run(&core, bare, Path::new("/nowhere")).is_ok());
    assert!(core
        .places()
        .of("/tmp/sikemux-gate-unnamed")
        .places
        .is_empty());
    let dev = Ship {
        kind: ShipKind::Deploy,
        what: "terraform apply".into(),
        target: Some(Target::TerraformWorkspace { name: "dev".into() }),
    };
    assert_eq!(
        run(&core, dev, Path::new("/nowhere")).map(|deploy| deploy.is_some()),
        Ok(false)
    );
}

/// An agent writing to more sites than the list holds pushed out what the person hadn't seen.
#[test]
fn the_seen_list_never_drops_what_the_person_has_not_looked_at() {
    let project = "/tmp/sikemux-gate-seen";
    let core = core_at(None, project, Vec::new());
    for at in 0..70 {
        let ship = Ship {
            kind: ShipKind::Publish,
            what: format!("curl -d x https://site{at}.example.com"),
            target: Some(Target::Site {
                origin: format!("https://site{at}.example.com"),
            }),
        };
        assert!(run(&core, ship, Path::new("/nowhere")).is_ok());
    }
    let read = of(&core, project);
    assert_eq!(read.seen.len(), 64);
    assert_eq!(read.seen[0].what, "site0.example.com");
    assert_eq!(read.more_seen, 6);
}

/// A deploy's yes ended at each command that exited well, so three `kubectl apply` in a row
/// were three cards.
#[tokio::test(flavor = "multi_thread")]
async fn a_deploys_yes_covers_every_command_of_it_until_the_turn_ends() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let core = core_at(None, &project, vec![vercel_place()]);
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "allow").await;
    core.ship().turn_started("agent");
    for what in [
        "vercel --prod",
        "vercel deploy --prod --yes",
        "vercel --prod",
    ] {
        let went = run(&core, deploy(what), &cwd).unwrap().unwrap();
        ship::ended(core.clone(), went, Some(Verdict::Passed)).await;
    }
    let unseen = run(&core, deploy("vercel --prod"), &cwd).unwrap().unwrap();
    ship::ended(core.clone(), unseen, None).await;
    assert!(run(&core, deploy("vercel --prod"), &cwd).unwrap().is_some());
    core.ship().turn_ended("agent");
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
}

/// A no ended with the turn, and the agent's retry in its next turn raised a new card.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_holds_until_the_work_changes_or_the_person_speaks() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let core = core_at(None, &project, vec![vercel_place()]);
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "refuse").await;
    core.ship().turn_started("agent");
    core.ship().turn_ended("agent");
    let said = run(&core, deploy("vercel deploy --prod"), &cwd)
        .err()
        .unwrap_or_default();
    assert!(said.starts_with("Not yet"), "{said}");
    assert!(open_calls(&core).is_empty());
    std::thread::sleep(std::time::Duration::from_millis(2));
    core.ship().person_spoke("agent");
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    assert_eq!(open_calls(&core).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deploy_at_tell_me_nobody_saw_end_may_have_shipped() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let mut place = vercel_place();
    place.shown.level = Level::TellMe;
    let core = core_at(None, &project, vec![place]);
    let went = run(&core, deploy("vercel --prod"), &cwd).unwrap().unwrap();
    ship::ended(core.clone(), went, None).await;
    let told = crate::server::person_calls::shown(&core);
    assert_eq!(
        told[0].outcome.as_ref().map(|outcome| outcome.result),
        Some(CallResult::MayHaveRun)
    );
}

/// A tool call's deploy was covered by its target, so a yes to promote one build promoted
/// another.
#[test]
fn a_tool_call_is_covered_once_exactly() {
    let place = vercel_place();
    let promote = |id: &str| Ship {
        kind: ShipKind::Deploy,
        what: format!("vercel_promote {{\"id\":\"{id}\"}}"),
        target: Some(Target::Vercel { production: true }),
    };
    let (one, once) = ship::key_of(&place, &promote("dpl_A"), Some("work"), None, true);
    let (other, _) = ship::key_of(&place, &promote("dpl_B"), Some("work"), None, true);
    assert!(once);
    assert_ne!(one, other);
    let (command, once) = ship::key_of(&place, &deploy("vercel --prod"), Some("work"), None, false);
    assert!(!once);
    assert_eq!(
        command,
        ship::key_of(
            &place,
            &deploy("vercel deploy --prod"),
            Some("work"),
            None,
            false
        )
        .0
    );
}

/// An unplaced workflow is listed once however often it runs, while one that cannot be read asks.
#[test]
fn an_unread_workflow_is_listed_once_however_often_it_runs() {
    let project = "/tmp/sikemux-gate-workflow";
    let core = core_at(None, project, Vec::new());
    for _ in 0..3 {
        let ship = Ship {
            kind: ShipKind::Deploy,
            what: "gh workflow run preview.yml".into(),
            target: Some(Target::Workflow {
                file: "preview.yml".into(),
                environments: vec!["staging".into()],
                inputs: Vec::new(),
                rerun: None,
                unread: false,
            }),
        };
        assert!(run(&core, ship, Path::new("/nowhere")).is_ok());
    }
    let read = of(&core, project);
    assert_eq!(read.seen.len(), 1);
    assert_eq!(read.seen[0].times, 3);
    assert!(crate::server::person_calls::shown(&core).is_empty());

    let unreadable = crate::ship::of_command(
        "gh workflow run 4211 --repo acme/infra",
        &[],
        crate::ship::Looks::Every,
        Path::new("/nowhere"),
        &|_| None,
    );
    assert!(run(&core, unreadable[0].clone(), Path::new("/nowhere")).is_err());
}

/// Nightly tags went to the release workflow with no way to stop being asked each night.
#[tokio::test(flavor = "multi_thread")]
async fn a_nightly_asks_once_and_the_person_can_stop_it_asking() {
    let release = TAG_RELEASES;
    let dir = repo();
    let (cwd, _) = work_of(&dir);
    std::fs::create_dir_all(dir.path().join(".github/workflows")).unwrap();
    std::fs::write(dir.path().join(".github/workflows/release.yml"), release).unwrap();
    let found = crate::server::places::found::in_files(dir.path());
    let names: Vec<&str> = found.iter().map(|place| place.name()).collect();
    assert!(names.contains(&"Nightly releases on GitHub"), "{names:?}");
    assert!(names.contains(&"Stable releases on GitHub"), "{names:?}");
    let project = "/tmp/sikemux-gate-nightly";
    let core = core_at(None, project, found);
    let tag = |name: &str| Ship {
        kind: ShipKind::Publish,
        what: format!("git push origin {name}"),
        target: Some(Target::Tag { name: name.into() }),
    };
    assert!(run(&core, tag("v0.6.2-nightly.1"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    assert_eq!(
        call.place.as_ref().map(|place| place.name.as_str()),
        Some("Nightly releases on GitHub")
    );
    assert!(call
        .options
        .iter()
        .any(|option| option.id == ship::FROM_NOW_ON));
    answer(&core, &call.id, ship::FROM_NOW_ON).await;
    let went = run(&core, tag("v0.6.2-nightly.2"), &cwd).unwrap();
    assert!(went.is_some());
    assert!(run(&core, tag("v0.6.2"), &cwd).is_err());
    let stable = open_calls(&core).remove(0);
    assert_eq!(
        stable.place.as_ref().map(|place| place.name.as_str()),
        Some("Stable releases on GitHub")
    );
    assert!(!stable
        .options
        .iter()
        .any(|option| option.id == ship::FROM_NOW_ON));
}

/// Agents started nightlies by hand that the Nightly workflow starts hourly, and each one asked
/// the person as a release.
#[test]
fn a_release_the_projects_schedule_starts_is_refused_by_hand_without_asking() {
    let release = r#"name: Release
on:
  push:
    tags: ["v*"]
  workflow_dispatch:
    inputs:
      sha:
        required: true
jobs:
  publish:
    environment: release
    runs-on: ubuntu-latest
    steps:
      - run: gh release create "$version"
"#;
    let nightly = r#"name: Nightly
on:
  schedule:
    - cron: "7 * * * *"
  workflow_run:
    workflows: [CI]
    types: [completed]
jobs:
  start:
    runs-on: ubuntu-latest
    steps:
      - run: gh workflow run release.yml --ref main -f "sha=$newest"
"#;
    let dir = tempfile::tempdir().unwrap();
    let workflows = dir.path().join(".github/workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(workflows.join("release.yml"), release).unwrap();
    std::fs::write(workflows.join("nightly.yml"), nightly).unwrap();
    let project = dir.path().to_string_lossy().into_owned();
    let core = core_at(None, &project, found::in_files(dir.path()));
    let by_hand = Ship {
        kind: ShipKind::Deploy,
        what: "gh workflow run release.yml -f sha=14ef39ced".into(),
        target: Some(Target::Workflow {
            file: "release.yml".into(),
            environments: vec!["release".into()],
            inputs: vec!["sha=14ef39ced".into()],
            rerun: None,
            unread: false,
        }),
    };
    let refused = run(&core, by_hand, dir.path()).err().unwrap_or_default();
    assert!(refused.contains("nightly.yml"), "{refused}");
    assert!(open_calls(&core).is_empty());
    let stable = Ship {
        kind: ShipKind::Publish,
        what: "git push origin v0.6.4".into(),
        target: Some(Target::Package {
            registry: GITHUB_RELEASES.into(),
        }),
    };
    assert!(run(&core, stable, dir.path()).is_err());
    assert_eq!(open_calls(&core).len(), 1);
}

/// A clean, pushed default branch fingerprinted the same at every commit.
#[test]
fn each_commit_of_a_clean_default_branch_is_new_work() {
    let dir = repo();
    let work = dir.path().join("work");
    git(&work, &["checkout", "main"]);
    let first = work::of(&work).unwrap();
    std::fs::write(work.join("app.txt"), "three\n").unwrap();
    git(&work, &["commit", "-qam", "three"]);
    git(&work, &["push", "-q", "origin", "main"]);
    assert_ne!(work::of(&work).unwrap(), first);
    let empty = tempfile::tempdir().unwrap();
    git(empty.path(), &["init", "-b", "main"]);
    assert_eq!(work::of(empty.path()), None);
}

/// A joiner whose turn ended first used up the yes for the asker, and one nobody held after a
/// restart never ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_deploys_yes_ends_with_the_last_turn_of_those_on_its_call() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let core = core_at(None, &project, vec![vercel_place()]);
    let other = crate::server::names::Adopted {
        agent_id: "other",
        name: "Bo",
        project: project.clone(),
        parent: None,
        provider: "claude",
        reports: false,
        task: None,
    };
    core.names()
        .adopt(other, ["agent".to_owned(), "other".to_owned()].into());
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    assert!(ship::check(&core, "other", deploy("vercel --prod"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "allow").await;
    core.ship().turn_started("agent");
    core.ship().turn_started("other");
    core.ship().turn_ended("other");
    assert!(run(&core, deploy("vercel --prod"), &cwd).unwrap().is_some());
    core.ship().turn_ended("agent");
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
}

/// "From now on just tell me" still asked while the list was unconfirmed.
#[tokio::test(flavor = "multi_thread")]
async fn from_now_on_counts_as_the_person_confirming_that_place() {
    let release = TAG_RELEASES;
    let dir = repo();
    let (cwd, _) = work_of(&dir);
    std::fs::create_dir_all(dir.path().join(".github/workflows")).unwrap();
    std::fs::write(dir.path().join(".github/workflows/release.yml"), release).unwrap();
    let project = "/tmp/sikemux-gate-unconfirmed";
    let core = core_at(
        None,
        project,
        crate::server::places::found::in_files(dir.path()),
    );
    change(&core, project, |kept| {
        kept.confirmed = None;
        Ok(())
    })
    .unwrap();
    let tag = |name: &str| Ship {
        kind: ShipKind::Publish,
        what: format!("git push origin {name}"),
        target: Some(Target::Tag { name: name.into() }),
    };
    assert!(run(&core, tag("v0.6.2-nightly.1"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, ship::FROM_NOW_ON).await;
    assert!(run(&core, tag("v0.6.2-nightly.2"), &cwd).is_ok());
    assert!(run(&core, tag("v0.6.2"), &cwd).is_err());
}

/// The person said no to `git push origin v0.6.3`; the release was recut and the same push
/// was refused with no new call, and a later yes at Releases on GitHub never reached it.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_to_a_tag_ends_when_the_tag_moves_or_the_place_gets_a_yes() {
    let dir = repo();
    let (cwd, _) = work_of(&dir);
    let cwd = sikemux_process::files::real_path(cwd).unwrap();
    let project = cwd.to_string_lossy().into_owned();
    let found = {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".github/workflows")).unwrap();
        std::fs::write(
            root.path().join(".github/workflows/release.yml"),
            TAG_RELEASES,
        )
        .unwrap();
        crate::server::places::found::in_files(root.path())
    };
    let core = core_at(None, &project, found);
    let push = |what: &str| Ship {
        kind: ShipKind::Push,
        what: what.into(),
        target: None,
    };
    let refused = |said: Result<Option<Deploy>, String>| {
        said.err().is_some_and(|said| said.starts_with("Not yet"))
    };
    git(&cwd, &["tag", "v0.6.3"]);
    assert!(run(&core, push("git push origin v0.6.3"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "refuse").await;
    assert!(refused(run(&core, push("git push origin v0.6.3"), &cwd)));
    assert!(open_calls(&core).is_empty());

    std::fs::write(cwd.join("app.txt"), "three\n").unwrap();
    git(&cwd, &["commit", "-qam", "three"]);
    git(&cwd, &["tag", "-f", "v0.6.3"]);
    assert!(!refused(run(&core, push("git push origin v0.6.3"), &cwd)));
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "refuse").await;
    assert!(refused(run(&core, push("git push origin v0.6.3"), &cwd)));

    std::thread::sleep(std::time::Duration::from_millis(2));
    git(&cwd, &["tag", "v0.6.3-again"]);
    assert!(run(&core, push("git push origin v0.6.3-again"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "allow").await;
    assert!(!refused(run(&core, push("git push origin v0.6.3"), &cwd)));
    assert_eq!(open_calls(&core).len(), 1);
}

/// `git push origin main marker` with no release pattern for `marker` went past the person's
/// landing rule.
#[tokio::test(flavor = "multi_thread")]
async fn a_tag_pushed_with_the_branch_still_meets_the_landing_rule() {
    let dir = repo();
    let (cwd, _) = work_of(&dir);
    let cwd = sikemux_process::files::real_path(cwd).unwrap();
    let project = cwd.to_string_lossy().into_owned();
    git(&cwd, &["tag", "marker"]);
    let release = TAG_RELEASES;
    let found = {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".github/workflows")).unwrap();
        std::fs::write(root.path().join(".github/workflows/release.yml"), release).unwrap();
        crate::server::places::found::in_files(root.path())
    };
    let core = core_at(None, &project, found);
    let params = crate::server::board::BoardSettingsParams {
        project: project.clone(),
        landing: Some(crate::server::board::Landing::Person),
        ..Default::default()
    };
    crate::server::board::person_settings(&core, params)
        .await
        .unwrap();
    let push = Ship {
        kind: ShipKind::Push,
        what: "git push origin main marker".into(),
        target: None,
    };
    let said = run(&core, push, &cwd);
    assert!(
        said.as_ref().is_err_and(|said| said.starts_with("Held")),
        "{:?}",
        said.map(|deploy| deploy.is_some())
    );
}

/// An agent pushed its clone of another project's list with `git -C`, and was asked whether
/// to change its own project's stable releases, with its own project's latest commit shown.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_from_another_repository_reaches_none_of_the_projects_places() {
    let (ours, theirs) = (repo(), repo());
    let (cwd, _) = work_of(&ours);
    let project = sikemux_process::files::real_path(&cwd).unwrap();
    let project = project.to_string_lossy().into_owned();
    let release = TAG_RELEASES;
    let found = {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".github/workflows")).unwrap();
        std::fs::write(root.path().join(".github/workflows/release.yml"), release).unwrap();
        crate::server::places::found::in_files(root.path())
    };
    let core = core_at(None, &project, found);
    let clone = theirs.path().join("work");
    let push = Ship {
        kind: ShipKind::Push,
        what: format!("git -C {} push -c x=y origin --tags", clone.display()),
        target: None,
    };
    assert!(run(&core, push, &cwd).is_ok_and(|deploy| deploy.is_none()));
    assert!(open_calls(&core).is_empty());
}

/// An agent in Sikemux's project ran `git -C ~/projects/personal/sikemux-front push origin main`,
/// which deploys sikemux.com on Vercel, and it went with nobody asked; so did a plain
/// `git push origin main` from an agent working in sikemux-front itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_that_deploys_another_repositorys_vercel_is_held() {
    let (ours, theirs) = (repo(), repo());
    let (cwd, project) = work_of(&ours);
    let core = core_at(None, &project, Vec::new());
    let site = theirs.path().join("work");
    std::fs::write(
        site.join("vercel.json"),
        r#"{"git": {"deploymentEnabled": {"*": false, "main": true}}}"#,
    )
    .unwrap();
    let push = |what: &str| Ship {
        kind: ShipKind::Push,
        what: format!("git -C {} push origin {what}", site.display()),
        target: None,
    };
    assert!(run(&core, push("work"), &cwd).is_ok_and(|deploy| deploy.is_none()));
    assert!(open_calls(&core).is_empty());
    assert!(run(&core, push("main"), &cwd).is_err());
    assert_eq!(open_calls(&core).len(), 1);
    let (site, project) = work_of(&theirs);
    let found = crate::server::places::found::in_files(&site);
    let core = core_at(None, &project, found);
    let push = Ship {
        kind: ShipKind::Push,
        what: "git push origin main".to_owned(),
        target: None,
    };
    assert!(run(&core, push, &site).is_err());
    assert_eq!(open_calls(&core).len(), 1);
}

/// An agent in Sikemux's project ran `cd ~/projects/personal/sikemux-front && git push origin
/// main` on 2026-11-24, which deploys sikemux.com, and nobody was asked: the home folder was
/// itself a project, so the push was read as the home folder's, which has no Vercel config.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_that_deploys_a_repository_inside_a_folder_project_is_held() {
    let (ours, home) = (repo(), repo());
    let (cwd, project) = work_of(&ours);
    let site = home.path().join("work");
    std::fs::write(site.join("vercel.json"), "{}").unwrap();
    let push = || Ship {
        kind: ShipKind::Push,
        what: "git push origin main".to_owned(),
        target: None,
    };
    let from_elsewhere = core_at(None, &project, Vec::new());
    from_elsewhere
        .workspaces()
        .project_for(home.path())
        .unwrap();
    assert!(run(&from_elsewhere, push(), &site).is_err());
    let raised = open_calls(&from_elsewhere);
    assert_eq!(raised.len(), 1);
    assert_eq!(
        Path::new(&raised[0].project),
        sikemux_process::files::real_path(&site).unwrap()
    );
    assert!(run(&from_elsewhere, push(), &cwd).is_ok_and(|deploy| deploy.is_none()));
    let folder = home.path().to_string_lossy().into_owned();
    let from_the_folder = core_at(None, &folder, Vec::new());
    assert!(run(&from_the_folder, push(), &site).is_err());
    assert_eq!(open_calls(&from_the_folder).len(), 1);
}

/// `gh pr merge` went freely into a branch whose push deploys on Vercel, though the same push
/// was held.
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_that_deploys_on_vercel_is_held_as_its_push_is() {
    let (ours, theirs) = (repo(), repo());
    let (cwd, project) = work_of(&ours);
    let (site, _) = work_of(&theirs);
    std::fs::write(site.join("vercel.json"), "{}").unwrap();
    let core = core_at(None, &project, Vec::new());
    let merge = |what: &str| Ship {
        kind: ShipKind::Merge,
        what: what.to_owned(),
        target: None,
    };
    assert!(run(&core, merge("gh pr merge 5 --squash"), &cwd).is_ok_and(|went| went.is_none()));
    let elsewhere = merge("gh pr merge 5 -R acme/other");
    assert!(run(&core, elsewhere, &site).is_ok_and(|went| went.is_none()));
    assert!(open_calls(&core).is_empty());
    assert!(run(&core, merge("gh pr merge 5 --squash"), &site).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "allow").await;
    assert!(run(&core, merge("gh pr merge 6 --squash"), &site).is_err());
    assert!(run(&core, merge("gh pr merge 5 --squash"), &site).is_ok());
}

/// An agent pushed a scratch clone to its local bare remote with
/// `S=…; cd $S/r/w && /usr/bin/git push …` and was asked whether to change Sikemux's releases
/// on GitHub, shown the push without its `cd`.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_after_a_change_of_folder_is_judged_where_it_runs() {
    let (ours, theirs) = (repo(), repo());
    let (cwd, project) = work_of(&ours);
    let found = {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".github/workflows")).unwrap();
        std::fs::write(
            root.path().join(".github/workflows/release.yml"),
            TAG_RELEASES,
        )
        .unwrap();
        crate::server::places::found::in_files(root.path())
    };
    let core = core_at(None, &project, found);
    // A shell takes a Windows path's backslashes for escapes, so the lines spell it with slashes.
    let scratch = (theirs.path().to_string_lossy()).replace(std::path::MAIN_SEPARATOR, "/");
    let work = Path::new(&scratch).join("work");
    let ships =
        |line: &str| crate::ship::of_command(line, &[], crate::ship::Looks::Every, &cwd, &|_| None);
    let elsewhere = [
        format!("S={scratch}; cd $S/work && /usr/bin/git push --quiet origin HEAD:refs/heads/main"),
        format!("cd {scratch} && cd work && git push origin --tags"),
        format!("pushd {scratch}/work && git push origin --tags && popd"),
        format!("(cd {scratch}/work && git push origin --tags)"),
        format!("env -C {scratch}/work git push origin --tags"),
        format!("bash -c 'cd {scratch}/work && git push origin --tags'"),
    ];
    for line in &elsewhere {
        let found = ships(line);
        assert_eq!(found.len(), 1, "{line}");
        assert!(
            (found[0].what.split_whitespace()).any(|word| Path::new(word) == work),
            "{line}: {}",
            found[0].what
        );
        let ship = found.into_iter().next().unwrap();
        assert!(
            run(&core, ship, &cwd).is_ok_and(|deploy| deploy.is_none()),
            "{line}"
        );
    }
    assert!(open_calls(&core).is_empty());
    let here_again = format!("(cd {scratch}/work) && git push origin --tags");
    let ship = ships(&here_again).into_iter().next().unwrap();
    assert!(run(&core, ship, &cwd).is_err(), "{here_again}");
}

/// One stray untracked file in a clean, pushed checkout of main gave every commit the same
/// fingerprint.
#[test]
fn a_stray_file_beside_a_clean_default_branch_still_tells_commits_apart() {
    let dir = repo();
    let work = dir.path().join("work");
    git(&work, &["checkout", "main"]);
    std::fs::write(work.join("notes.txt"), "scratch").unwrap();
    let first = work::of(&work).unwrap();
    std::fs::write(work.join("app.txt"), "three\n").unwrap();
    git(&work, &["commit", "-qam", "three"]);
    git(&work, &["push", "-q", "origin", "main"]);
    assert_ne!(work::of(&work).unwrap(), first);
}

/// An asker that closed never took the turn that ends its yes, so the yes stayed open.
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_askers_turn_counts_as_ended() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let core = core_at(None, &project, vec![vercel_place()]);
    assert!(ship::check(&core, "gone", deploy("vercel --prod"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "allow").await;
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
}

/// On 2026-11-25 two agents could not take back the calls the gate had raised for commands
/// they no longer needed, so a late yes would still have let them run.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_takes_back_the_call_raised_for_its_own_change() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let core = core_at(None, &project, vec![vercel_place()]);
    let folder = AddProjectParams::at(cwd.clone());
    let opened = (crate::server::workspace::add_project(&core, folder).await).unwrap();
    let adopted = crate::server::names::Adopted {
        agent_id: "other",
        name: "Bo",
        project: project.clone(),
        parent: None,
        provider: "claude",
        reports: false,
        task: None,
    };
    core.names().adopt(adopted, ["other".to_owned()].into());
    for id in ["agent", "other"] {
        let draft = serde_json::json!({
            "id": id, "title": "claude", "provider": "claude",
            "project": opened.id, "cwd": cwd, "permissionMode": "bypass",
        });
        let draft = serde_json::from_value(draft).unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
    }
    let other = |core: &Core| ship::check(core, "other", deploy("vercel --prod"), &cwd);
    let of = |id: &str| {
        (crate::server::person_calls::shown(&core).into_iter())
            .find(|call| call.id == id)
            .unwrap()
    };
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    assert!(ship::take_back(&core, "other", &call.id).is_none());
    assert_eq!(ship::take_back(&core, "agent", &call.id), Some(Ok(())));
    let outcome = of(&call.id).outcome.unwrap();
    assert_eq!(outcome.result, CallResult::Withdrawn);
    assert_eq!(outcome.why, Some(CallWhy::TakenBack));
    let late = HoldParams {
        hold: call.id.clone(),
    };
    assert!(
        crate::server::person_calls::answer_hold(&core, &Peer::App, late, "allow")
            .await
            .is_err()
    );
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());

    let call = open_calls(&core).remove(0);
    assert!(other(&core).is_err());
    assert_eq!(ship::take_back(&core, "agent", &call.id), Some(Ok(())));
    assert_eq!(of(&call.id).state, CallState::Open);
    assert!(ship::take_back(&core, "agent", &call.id).is_none());
    answer(&core, &call.id, "allow").await;
    assert!(ship::take_back(&core, "other", &call.id).is_some_and(|taken| taken.is_err()));
}

/// The person was asked for the same site's change twice in an hour, with no way to say it
/// need not wait again.
#[tokio::test(flavor = "multi_thread")]
async fn just_tell_me_covers_plain_pushes_and_nothing_else() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    std::fs::write(cwd.join("vercel.json"), "{}").unwrap();
    let core = core_at(None, &project, found::in_files(&cwd));
    let push = |what: &str| Ship {
        kind: ShipKind::Push,
        what: what.to_owned(),
        target: None,
    };
    let offered = |call: &PersonCall| (call.options.iter()).any(|o| o.id == ship::FROM_NOW_ON);
    let others = [
        push("git push --force origin HEAD:main"),
        push("git push origin +HEAD:main"),
        push("git push origin :main"),
        push("git push --no-verify origin HEAD:main"),
        push("git -c push.default=current push origin HEAD:main"),
        push("GIT_CONFIG_COUNT=… git push origin HEAD:main"),
        Ship {
            kind: ShipKind::Merge,
            what: "gh pr merge 5 --admin".to_owned(),
            target: None,
        },
        deploy("vercel --prod"),
        deploy("vercel promote dpl_A"),
    ];
    for other in &others {
        let ran = run(&core, other.clone(), &cwd);
        assert!(ran.is_err(), "{}", other.what);
        assert!(!open_calls(&core).iter().any(&offered), "{}", other.what);
    }
    std::fs::write(cwd.join("app.txt"), "more\n").unwrap();
    git(&cwd, &["commit", "-am", "more"]);
    assert!(run(&core, push("git push origin HEAD:main"), &cwd).is_err());
    let call = open_calls(&core).into_iter().find(&offered).unwrap();
    answer(&core, &call.id, ship::FROM_NOW_ON).await;
    std::fs::write(cwd.join("app.txt"), "three\n").unwrap();
    git(&cwd, &["commit", "-am", "three"]);
    for other in &others {
        assert!(
            run(&core, other.clone(), &cwd).is_err(),
            "{} ran",
            other.what
        );
    }
    let held = |what: &str| assert!(run(&core, push(what), &cwd).is_err(), "{what} ran");
    for what in [
        "git push origin HEAD:production",
        "git push origin HEAD:refs/heads/release/0.7",
        "git push origin main",
        "git push origin main:main",
    ] {
        held(what);
    }
    for (key, value, what) in [
        ("remote.origin.push", "+HEAD:main", "git push origin"),
        ("remote.origin.push", "+work:main", "git push origin work"),
        ("remote.origin.mirror", "true", "git push origin HEAD:main"),
        ("push.followTags", "true", "git push origin HEAD:main"),
        ("push.default", "matching", "git push origin"),
        ("push.default", "upstream", "git push origin work"),
    ] {
        git(&cwd, &["config", "branch.work.remote", "origin"]);
        git(&cwd, &["config", "branch.work.merge", "refs/heads/main"]);
        git(&cwd, &["config", key, value]);
        held(what);
        git(&cwd, &["config", "--unset-all", key]);
    }
    let origin = dir.path().join("origin.git");
    let other = dir.path().join("other.git");
    git(
        dir.path(),
        &["clone", "--bare", origin.to_str().unwrap(), "other.git"],
    );
    git(
        &cwd,
        &["remote", "set-url", "origin", other.to_str().unwrap()],
    );
    held("git push origin HEAD:main");
    git(
        &cwd,
        &["remote", "set-url", "origin", origin.to_str().unwrap()],
    );
    let went = run(&core, push("git push origin HEAD:main"), &cwd).unwrap();
    assert!(went.is_some());
}

/// Every plain push to the branch Vercel deploys from asked, on a confirmed list too: its ask
/// offered "from now on just tell me" and never "always allow deploys there".
#[tokio::test(flavor = "multi_thread")]
async fn a_push_that_deploys_offers_to_always_allow_deploys_at_its_place() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    std::fs::write(cwd.join("vercel.json"), "{}").unwrap();
    let core = core_at(None, &project, found::in_files(&cwd));
    let push = |what: &str| Ship {
        kind: ShipKind::Push,
        what: what.to_owned(),
        target: None,
    };
    let offered = |call: &PersonCall| (call.options.iter()).any(|o| o.id == ship::ALWAYS);
    assert!(run(&core, push("git push origin HEAD:main"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    assert!(offered(&call));
    answer(&core, &call.id, ship::ALWAYS).await;
    std::fs::write(cwd.join("app.txt"), "three\n").unwrap();
    git(&cwd, &["commit", "-am", "three"]);
    let went = run(&core, push("git push origin HEAD:main"), &cwd).unwrap();
    assert!(went.is_some());
    for other in [
        push("git push --force origin HEAD:main"),
        push("git push origin :main"),
        Ship {
            kind: ShipKind::Merge,
            what: "gh pr merge 5 --admin".to_owned(),
            target: None,
        },
        deploy("vercel env add SECRET production"),
    ] {
        assert!(
            run(&core, other.clone(), &cwd).is_err(),
            "{} ran",
            other.what
        );
        assert!(!open_calls(&core).iter().any(&offered), "{}", other.what);
    }
}

/// On 2026-11-29 one commit's push to its project's own main waited on seven calls in a row,
/// a new one each try. Each named one other project's Vercel place, which the push never
/// touched, and offered to stop asking there: a deploy on Vercel names no project, so every
/// project's Vercel place asks about it.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_other_projects_ask_about_waits_on_one_call_naming_them_all() {
    let (ours, site, blog, docs) = (repo(), repo(), repo(), repo());
    let (cwd, project) = work_of(&ours);
    let named = |dir: &tempfile::TempDir, name: &str| {
        let work = dir.path().join("work");
        let config = format!(r#"{{"name": "{name}"}}"#);
        std::fs::write(work.join("vercel.json"), config).unwrap();
        let link = format!(r#"{{"projectName": "{name}"}}"#);
        std::fs::create_dir_all(work.join(".vercel")).unwrap();
        std::fs::write(work.join(".vercel/project.json"), link).unwrap();
        work
    };
    named(&ours, "shop");
    git(&cwd, &["add", "vercel.json", ".vercel"]);
    git(&cwd, &["commit", "-m", "deploys on Vercel"]);
    let core = core_at(None, &project, found::in_files(&cwd));
    for (dir, name) in [(&site, "site"), (&blog, "blog")] {
        core.workspaces().project_for(&named(dir, name)).unwrap();
    }
    let first = core.workspaces().project_paths().remove(0);
    change(&core, &first.to_string_lossy(), |kept| {
        kept.places.push(vercel_place());
        Ok(())
    })
    .unwrap();
    let push = |what: &str| Ship {
        kind: ShipKind::Push,
        what: what.to_owned(),
        target: None,
    };
    let main = || push("git push origin HEAD:main");
    let offers = |call: &PersonCall| -> Vec<String> {
        (call.options.iter())
            .map(|option| option.id.clone())
            .collect()
    };
    let new_call = |before: &[PersonCall]| {
        (open_calls(&core).into_iter())
            .find(|call| !before.iter().any(|known| known.id == call.id))
            .unwrap()
    };
    let refused = |said: Result<Option<Deploy>, String>| {
        said.err().is_some_and(|said| said.starts_with("Not yet"))
    };

    assert!(run(&core, main(), &cwd).is_err());
    let own = open_calls(&core).remove(0);
    assert!(own.question.contains("shop on Vercel"), "{}", own.question);
    assert!(!own.question.contains("site on Vercel"), "{}", own.question);
    assert_eq!(
        offers(&own),
        ["allow", ship::FROM_NOW_ON, ship::ALWAYS, "refuse"]
    );
    answer(&core, &own.id, ship::ALWAYS).await;

    assert!(run(&core, main(), &cwd).is_err());
    let asked = open_calls(&core);
    assert_eq!(asked.len(), 1);
    let question = &asked[0].question;
    for place in ["site on Vercel", "acme.dev on Vercel", "blog on Vercel"] {
        assert!(question.contains(place), "{place} is not in: {question}");
    }
    assert!(!question.contains("shop on Vercel"), "{question}");
    assert_eq!(offers(&asked[0]), ["allow", "refuse"]);
    let said = asked[0].options[0].detail.clone().unwrap_or_default();
    let claims = "says it is linked to the Vercel project shop.";
    assert!(said.contains(claims), "{said}");
    answer(&core, &asked[0].id, "allow").await;
    core.ship().turn_started("agent");

    let tree = ours.path().join("tree");
    git(
        &cwd,
        &[
            "worktree",
            "add",
            "--detach",
            tree.to_str().unwrap(),
            "HEAD",
        ],
    );
    let ran = run(&core, deploy("vercel --prod"), &cwd);
    assert!(ran.is_err(), "the yes ran another command");
    let ran = run(&core, main(), &tree);
    assert!(ran.is_err(), "the yes ran the push from another folder");
    let went = run(&core, main(), &cwd).unwrap().unwrap();
    ship::ended(core.clone(), went, None).await;
    let retried = run(&core, main(), &cwd);
    assert!(retried.is_ok_and(|deploy| deploy.is_some()));
    for other in core.workspaces().project_paths() {
        let (places, _) = current(&core, &other.to_string_lossy());
        let untouched =
            |place: &Place| place.shown.level == Level::Mine && place.shown.said_by.is_none();
        assert!(places.iter().all(untouched), "{}", other.display());
    }
    core.ship().turn_ended("agent");
    assert!(
        run(&core, main(), &cwd).is_err(),
        "the yes outlived its turn"
    );

    let before = open_calls(&core);
    core.workspaces()
        .project_for(&named(&docs, "docs"))
        .unwrap();
    assert!(run(&core, main(), &cwd).is_err());
    let wider = new_call(&before);
    assert!(
        wider.question.contains("docs on Vercel"),
        "{}",
        wider.question
    );
    answer(&core, &wider.id, "refuse").await;
    let said = run(&core, main(), &cwd).err().unwrap_or_default();
    assert!(said.starts_with("Not yet"), "{said}");
    for place in ["site on Vercel", "blog on Vercel", "docs on Vercel"] {
        assert!(said.contains(place), "{place} is not in: {said}");
    }
    let respelled = run(&core, push("git push origin work:main"), &cwd);
    assert!(refused(respelled), "a no ended with another spelling");
    assert!(refused(run(&core, main(), &tree)), "a no ended elsewhere");
}

/// The call for a tag that two other projects' release places asked about named one of them,
/// though its yes let the tag go past both.
#[tokio::test(flavor = "multi_thread")]
async fn a_tag_other_projects_ask_about_names_each_of_their_places() {
    let dir = repo();
    let (cwd, _) = work_of(&dir);
    let releasing = |root: &Path| {
        std::fs::create_dir_all(root.join(".github/workflows")).unwrap();
        std::fs::write(root.join(".github/workflows/release.yml"), TAG_RELEASES).unwrap();
    };
    releasing(dir.path());
    let found = found::in_files(dir.path());
    let core = core_at(None, "/tmp/sikemux-gate-own-tags", found);
    let others = tempfile::tempdir().unwrap();
    for name in ["site", "blog"] {
        let root = others.path().join(name);
        releasing(&root);
        core.workspaces().project_for(&root).unwrap();
    }
    let tag = |name: &str| Ship {
        kind: ShipKind::Publish,
        what: format!("git push origin {name}"),
        target: Some(Target::Tag { name: name.into() }),
    };
    let offers = |call: &PersonCall| -> Vec<String> {
        (call.options.iter())
            .map(|option| option.id.clone())
            .collect()
    };

    assert!(run(&core, tag("v0.6.2-nightly.1"), &cwd).is_err());
    let own = open_calls(&core).remove(0);
    assert!(!own.question.contains(" in site"), "{}", own.question);
    answer(&core, &own.id, ship::FROM_NOW_ON).await;

    assert!(run(&core, tag("v0.6.2-nightly.2"), &cwd).is_err());
    let asked = open_calls(&core);
    assert_eq!(asked.len(), 1);
    let question = &asked[0].question;
    assert!(
        question.starts_with("Publish v0.6.2-nightly.2 to "),
        "{question}"
    );
    for place in [
        "Nightly releases on GitHub in site",
        "Nightly releases on GitHub in blog",
    ] {
        assert!(question.contains(place), "{place} is not in: {question}");
    }
    assert_eq!(offers(&asked[0]), ["allow", "refuse"]);
    answer(&core, &asked[0].id, "allow").await;
    let went = run(&core, tag("v0.6.2-nightly.2"), &cwd);
    assert!(went.is_ok_and(|deploy| deploy.is_some()));
    assert!(run(&core, tag("v0.6.2-nightly.2"), &cwd).is_err());
}

/// On a list nobody had confirmed no ask offered "always allow deploys there", and nothing in
/// the ask said that confirming the list brings it: the person was asked 44 times at one place.
#[tokio::test(flavor = "multi_thread")]
async fn always_allow_is_offered_on_an_unconfirmed_list_for_its_place_alone() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    std::fs::write(cwd.join("vercel.json"), "{}").unwrap();
    let mut places = found::in_files(&cwd);
    places.push(database_place());
    let core = core_at(None, &project, places);
    change(&core, &project, |kept| {
        kept.confirmed = None;
        Ok(())
    })
    .unwrap();
    let push = |what: &str| Ship {
        kind: ShipKind::Push,
        what: what.to_owned(),
        target: None,
    };
    let offered = |call: &PersonCall| (call.options.iter()).any(|o| o.id == ship::ALWAYS);
    assert!(run(&core, push("git push origin HEAD:main"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    assert!(offered(&call));
    answer(&core, &call.id, ship::ALWAYS).await;
    std::fs::write(cwd.join("app.txt"), "three\n").unwrap();
    git(&cwd, &["commit", "-am", "three"]);
    let went = run(&core, push("git push origin HEAD:main"), &cwd).unwrap();
    assert!(went.is_some());
    for other in [
        push("git push --force origin HEAD:main"),
        deploy("vercel env add SECRET production"),
        write("delete from users"),
    ] {
        assert!(
            run(&core, other.clone(), &cwd).is_err(),
            "{} ran",
            other.what
        );
        assert!(!open_calls(&core).iter().any(&offered), "{}", other.what);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yes_to_a_push_covers_that_push() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    std::fs::write(cwd.join("vercel.json"), "{}").unwrap();
    let core = core_at(None, &project, found::in_files(&cwd));
    let push = |what: &str| Ship {
        kind: ShipKind::Push,
        what: what.to_owned(),
        target: None,
    };
    let run = |ship: Ship| run(&core, ship, &cwd);
    git(&cwd, &["branch", "other"]);
    assert!(run(push("git push origin HEAD:main")).is_err());
    let call = open_calls(&core).remove(0);
    answer(&core, &call.id, "allow").await;
    for other in [
        push("git push origin other:production"),
        deploy("vercel rollback dpl_A"),
        deploy("vercel promote dpl_A"),
        deploy("vercel --prod"),
    ] {
        let what = other.what.clone();
        assert!(run(other).is_err(), "{what} ran");
    }
    assert!(run(push("git push origin HEAD:main")).is_ok());

    let forced = "git push --force origin other:main";
    let before: Vec<String> = (open_calls(&core).into_iter())
        .map(|call| call.id)
        .collect();
    assert!(run(push(forced)).is_err());
    let call = (open_calls(&core).into_iter())
        .find(|call| !before.contains(&call.id))
        .unwrap();
    answer(&core, &call.id, "allow").await;
    std::fs::write(cwd.join("app.txt"), "four\n").unwrap();
    git(&cwd, &["commit", "-am", "four"]);
    git(&cwd, &["branch", "-f", "other", "HEAD"]);
    git(&cwd, &["reset", "--hard", "HEAD~1"]);
    assert!(run(push(forced)).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_is_read_as_committed() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    std::fs::write(cwd.join("vercel.json"), "{}").unwrap();
    git(&cwd, &["add", "vercel.json"]);
    git(&cwd, &["commit", "-m", "vercel"]);
    let core = core_at(None, &project, found::in_files(&cwd));
    let push = || Ship {
        kind: ShipKind::Push,
        what: "git push origin HEAD:main".to_owned(),
        target: None,
    };
    std::fs::write(
        cwd.join("vercel.json"),
        r#"{"git":{"deploymentEnabled":false}}"#,
    )
    .unwrap();
    assert!(run(&core, push(), &cwd).is_err());
    std::fs::remove_file(cwd.join("vercel.json")).unwrap();
    assert!(run(&core, push(), &cwd).is_err());
}

/// Two folders each running `--kubeconfig kubeconfig.yaml` with a context called default gave
/// one fact, so freeing dev freed prod.
#[test]
fn a_relative_kube_config_is_read_where_it_runs() {
    let clusters = tempfile::tempdir().unwrap();
    for name in ["dev", "other"] {
        let folder = clusters.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("kubeconfig.yaml"), "current-context: default\n").unwrap();
    }
    let read = |name: &str| {
        let line = "kubectl --kubeconfig kubeconfig.yaml apply -f k8s";
        let cwd = clusters.path().join(name);
        let ship = crate::ship::of_command(line, &[], crate::ship::Looks::Every, &cwd, &|_| None)
            .remove(0);
        ship.target
            .as_ref()
            .and_then(Target::read_at)
            .map(str::to_owned)
    };
    assert_ne!(read("dev"), read("other"));
    let both = [("AWS_PROFILE", "dev"), ("AWS_DEFAULT_PROFILE", "prod")];
    let env = |name: &str| {
        (both.iter())
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    };
    let ships = crate::ship::of_command(
        "aws ecs update-service --service web",
        &[],
        crate::ship::Looks::Every,
        Path::new("/nowhere"),
        &env,
    );
    assert_eq!(ships[0].target, None);
}

fn closed_after_restart(data: &Path, id: &str) -> Option<CallResult> {
    let again = Core::new(Default::default(), Some(data)).unwrap();
    let call = crate::server::person_calls::shown(&again)
        .into_iter()
        .find(|call| call.id == id)?;
    call.outcome.map(|outcome| outcome.result)
}

/// The gate's call `id` after a restart that has finished what it cut short.
async fn after_a_restart(data: &Path, id: &str) -> PersonCall {
    let again = Core::new(Default::default(), Some(data)).unwrap();
    for finishing in again.person_calls().start(&again) {
        finishing.await.unwrap();
    }
    crate::server::person_calls::shown(&again)
        .into_iter()
        .find(|call| call.id == id)
        .unwrap()
}

/// A nightly that kept yeses under other keys left its calls open, and a yes tapped on one let
/// nothing run.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_whose_yes_cannot_count_is_taken_back_at_start() {
    let dir = repo();
    let data = tempfile::tempdir().unwrap();
    let (cwd, project) = work_of(&dir);
    let core = core_at(Some(data.path()), &project, vec![vercel_place()]);
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    let key = crate::server::person_calls::key_of(&core, &call.id).unwrap();
    drop(core);
    let kept = after_a_restart(data.path(), &call.id).await;
    assert_eq!(kept.state, CallState::Open);

    let logs = std::fs::read_dir(data.path().join("person-calls")).unwrap();
    let [log] = logs
        .map(|log| log.unwrap().path())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains(&key));
    std::fs::write(&log, text.replace(&key, "place:older")).unwrap();
    let taken_back = after_a_restart(data.path(), &call.id).await;
    assert_eq!(
        taken_back.outcome.map(|outcome| outcome.result),
        Some(CallResult::Withdrawn)
    );
}

async fn answer_on_the_card(core: &Arc<Core>, id: &str) {
    allow_on_the_card(core, id, true).await.unwrap();
}

/// Taps allow on the call's card, with the core's own window answering `window_says`.
async fn allow_on_the_card(core: &Arc<Core>, id: &str, window_says: bool) -> CoreResult<()> {
    core.remote().answer_window_with(window_says);
    let seen = sikemux_view::calls::CallParams { id: id.to_owned() };
    crate::server::person_calls::seen(core, &Peer::App, seen).unwrap();
    let params = sikemux_view::calls::AnswerCallParams {
        id: id.to_owned(),
        option: Some("allow".to_owned()),
        options: Vec::new(),
        note: None,
        words: None,
        fine: false,
        paths: Vec::new(),
        none: false,
    };
    crate::server::person_calls::answer(core, &Peer::App, params).await
}

/// A no in the core's own window refuses the yes tapped on the card.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_in_the_window_refuses_the_card() {
    let dir = repo();
    let data = tempfile::tempdir().unwrap();
    let (cwd, project) = work_of(&dir);
    let core = core_at(Some(data.path()), &project, vec![vercel_place()]);
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let id = open_calls(&core).remove(0).id;
    assert!(allow_on_the_card(&core, &id, false).await.is_err());
    assert_eq!(open_calls(&core).remove(0).id, id);
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
}

/// A tap in the app marked the gate's call started before the agent ran anything, so a restart
/// then said it may have run.
#[tokio::test(flavor = "multi_thread")]
async fn a_tap_on_the_card_starts_nothing_until_the_agent_runs_it() {
    let dir = repo();
    let data = tempfile::tempdir().unwrap();
    let (cwd, project) = work_of(&dir);
    let core = core_at(Some(data.path()), &project, vec![vercel_place()]);
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let id = open_calls(&core).remove(0).id;
    answer_on_the_card(&core, &id).await;
    drop(core);
    assert_eq!(
        closed_after_restart(data.path(), &id),
        Some(CallResult::NotShipped)
    );
}

/// A deploy's retry after its first command ended kept the first command's result through a
/// restart, and the agent heard nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_that_started_after_an_end_may_have_run() {
    let dir = repo();
    let data = tempfile::tempdir().unwrap();
    let (cwd, project) = work_of(&dir);
    let core = core_at(Some(data.path()), &project, vec![vercel_place()]);
    assert!(run(&core, deploy("vercel --prod"), &cwd).is_err());
    let id = open_calls(&core).remove(0).id;
    answer_on_the_card(&core, &id).await;
    let first = run(&core, deploy("vercel --prod"), &cwd).unwrap().unwrap();
    ship::ended(core.clone(), first, Some(Verdict::Failed)).await;
    std::thread::sleep(std::time::Duration::from_millis(2));
    assert!(run(&core, deploy("vercel --prod"), &cwd).unwrap().is_some());
    drop(core);
    assert_eq!(
        closed_after_restart(data.path(), &id),
        Some(CallResult::MayHaveRun)
    );
}

/// A deploy whose own place was always allowed, then held by another project's place and
/// shipped under that call, leaving the level-setting call never marked started.
struct AlwaysAllowed {
    core: Arc<Core>,
    data: tempfile::TempDir,
    call: PersonCall,
    project: String,
    _repos: (tempfile::TempDir, tempfile::TempDir),
}

fn own_vercel_place() -> Place {
    let fact = Recognise::VercelTarget { production: true };
    new_place("ours on Vercel", true, vec![fact], None)
}

async fn always_allowed_then_shipped_elsewhere() -> AlwaysAllowed {
    let (ours, theirs) = (repo(), repo());
    let data = tempfile::tempdir().unwrap();
    let (cwd, project) = work_of(&ours);
    let core = core_at(Some(data.path()), &project, vec![own_vercel_place()]);
    core.workspaces()
        .project_for(&theirs.path().join("work"))
        .unwrap();
    let other = (core.workspaces().project_paths().into_iter())
        .map(|path| path.to_string_lossy().into_owned())
        .find(|path| *path != project)
        .unwrap();
    change(&core, &other, |kept| {
        kept.places = vec![vercel_place()];
        kept.confirmed = Some(1);
        Ok(())
    })
    .unwrap();

    assert!(run(&core, deploy("vercel deploy --prod --yes"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    assert_eq!(call.project, project);
    answer(&core, &call.id, ship::ALWAYS).await;

    assert!(run(&core, deploy("vercel deploy --prod --yes"), &cwd).is_err());
    let elsewhere = open_calls(&core).remove(0);
    assert_eq!(elsewhere.project, other);
    answer(&core, &elsewhere.id, "allow").await;

    let went = run(&core, deploy("vercel deploy --prod --yes"), &cwd)
        .unwrap()
        .unwrap();
    ship::ended(core.clone(), went, Some(Verdict::Passed)).await;
    let shipped = crate::server::person_calls::shown(&core)
        .into_iter()
        .find(|told| told.id == elsewhere.id)
        .and_then(|told| told.outcome)
        .map(|outcome| outcome.result);
    assert_eq!(shipped, Some(CallResult::Shipped));
    AlwaysAllowed {
        core,
        data,
        call,
        project,
        _repos: (ours, theirs),
    }
}

/// What a restart makes of the call `id`, and of the agent's newest production outcome.
async fn left_by_a_restart(data: &Path, id: &str) -> (Option<CallResult>, Option<CallResult>) {
    let again = Core::new(Default::default(), Some(data)).unwrap();
    for finishing in again.person_calls().start(&again) {
        finishing.await.unwrap();
    }
    let came = crate::server::person_calls::shown(&again)
        .into_iter()
        .find(|call| call.id == id)
        .and_then(|call| call.outcome);
    let newest = again.person_calls().latest_outcome("agent");
    (
        came.map(|outcome| outcome.result),
        newest.map(|outcome| outcome.result),
    )
}

/// On 2026-11-29 a restart told an agent nothing ran on an always allow whose retry was judged
/// at another project's place and shipped under that call.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_says_nothing_of_a_yes_that_set_a_place_to_tell() {
    let case = always_allowed_then_shipped_elsewhere().await;
    drop(case.core);
    assert_eq!(
        left_by_a_restart(case.data.path(), &case.call.id).await,
        (Some(CallResult::Heard), Some(CallResult::Shipped))
    );
}

/// A core that stops between the answer and the place's new level leaves the place asking, with
/// nothing said of it since.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_closes_a_level_setting_yes_its_place_never_took() {
    let case = always_allowed_then_shipped_elsewhere().await;
    change(&case.core, &case.project, |kept| {
        kept.places = vec![own_vercel_place()];
        Ok(())
    })
    .unwrap();
    drop(case.core);
    assert_eq!(
        left_by_a_restart(case.data.path(), &case.call.id).await,
        (Some(CallResult::NotShipped), Some(CallResult::Shipped))
    );
}

/// The person set the place back to Mine after the deploy shipped, and the next restart closed
/// the call as not shipped and told the agent Sikemux didn't know whether it ran.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_says_nothing_of_a_level_the_person_set_back_to_mine() {
    let case = always_allowed_then_shipped_elsewhere().await;
    let place = case.call.place.as_ref().unwrap().id.clone();
    change(&case.core, &case.project, |kept| {
        let kept = (kept.places.iter_mut())
            .find(|kept| kept.shown.id == place)
            .unwrap();
        kept.shown.level = Level::Mine;
        kept.shown.said_by.as_mut().unwrap().at = epoch_ms();
        Ok(())
    })
    .unwrap();
    drop(case.core);
    assert_eq!(
        left_by_a_restart(case.data.path(), &case.call.id).await,
        (Some(CallResult::Heard), Some(CallResult::Shipped))
    );
}

/// Harmless metadata writes on the project's own repository pass, while unread or sensitive
/// writes (such as rulesets or repository dispatches) and writes to other repositories ask.
#[test]
fn a_github_write_to_the_projects_own_repository_runs_and_others_ask_in_words() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let url = "https://github.com/nodelike/sikemux.git";
    git(&cwd, &["remote", "set-url", "origin", url]);
    let kept = new_place(
        "writes on GitHub's API",
        true,
        vec![Recognise::Stage {
            tool: "GitHub's API".into(),
            name: "writes".into(),
        }],
        None,
    );
    let core = core_at(None, &project, vec![kept]);
    let ship = |line: &str| {
        let looks = crate::ship::Looks::Every;
        crate::ship::of_command(line, &[], looks, &cwd, &|_| None).remove(0)
    };
    let comment = "gh api -X POST repos/nodelike/sikemux/issues/5/comments -f body=hi";
    assert!(matches!(run(&core, ship(comment), &cwd), Ok(None)));
    let filled = "gh api -X POST repos/{owner}/{repo}/labels -f name=phone";
    assert!(matches!(run(&core, ship(filled), &cwd), Ok(None)));
    assert!(open_calls(&core).is_empty());

    let ruleset =
        "gh api -X PUT repos/nodelike/sikemux/rulesets/24037079 --input - --jq .conditions";
    assert!(run(&core, ship(ruleset), &cwd).is_err());
    let dispatch = "gh api -X POST repos/nodelike/sikemux/dispatches -f event_type=ship";
    assert!(run(&core, ship(dispatch), &cwd).is_err());

    let theirs = "gh api -X PUT repos/acme/web/rulesets/24037079 --input -";
    assert!(run(&core, ship(theirs), &cwd).is_err());
    let call = open_calls(&core)
        .into_iter()
        .find(|call| call.question == "Change who may push what to acme/web?");
    assert!(call.is_some());
}

/// @Bansai gave a gate's call a second paragraph, and its row in the For you list drew both, one
/// over the row below.
#[test]
fn a_gates_call_explained_in_a_second_paragraph_keeps_a_one_line_row() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let core = core_at(None, &project, vec![vercel_place()]);
    assert!(run(&core, deploy("vercel deploy --prod"), &cwd).is_err());
    let call = open_calls(&core).remove(0);
    let row = || {
        crate::server::task_list::of_folder(&core, &call.project).rows[0]
            .title
            .clone()
    };
    let asked = row();
    assert_eq!(asked, call.question);

    let reason = "No longer needed: nothing waits on this.";
    assert!(ship::explain_held(&core, "agent", &call.id, reason));
    assert_eq!(row(), asked);
    let explained = open_calls(&core).remove(0).question;
    assert!(explained.ends_with(reason), "{explained}");
}

#[tokio::test(flavor = "multi_thread")]
async fn always_allow_deploys_only_covers_ordinary_deploys() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    let offered = |call: &PersonCall| (call.options.iter()).any(|o| o.id == ship::ALWAYS);

    let vercel = vercel_place();
    let kube = new_place(
        "prod on Kubernetes",
        true,
        vec![Recognise::KubeContext {
            name: "prod".into(),
        }],
        None,
    );
    let tf = new_place(
        "prod on Terraform",
        true,
        vec![Recognise::TerraformWorkspace {
            name: "prod".into(),
        }],
        None,
    );
    let aws = new_place(
        "prod on AWS",
        true,
        vec![Recognise::AwsProfile {
            name: "prod".into(),
        }],
        None,
    );
    let pulumi = judge::stage_place("Pulumi", "prod", None);
    let cdk = judge::stage_place("CDK", "prod", None);
    let sst = judge::stage_place("SST", "prod", None);
    let sam = judge::stage_place("SAM", "prod", None);
    let dokku = judge::stage_place("Dokku", "prod", None);
    let mut ssh_place = judge::stage_place(crate::ship::SSH, "citadel", None);
    ssh_place.shown.production = true;
    ssh_place.shown.level = Level::Mine;
    let workflow = new_place(
        "deploy.yml",
        true,
        vec![Recognise::Command {
            words: "gh workflow run deploy.yml".into(),
        }],
        None,
    );
    let rundeck = new_place(
        "prod jobs on Rundeck",
        true,
        vec![Recognise::RundeckJob {
            path: "prod/*".into(),
        }],
        None,
    );

    let all_places = vec![
        vercel.clone(),
        kube.clone(),
        tf.clone(),
        aws.clone(),
        pulumi.clone(),
        cdk.clone(),
        sst.clone(),
        sam.clone(),
        dokku.clone(),
        ssh_place.clone(),
        workflow.clone(),
        rundeck.clone(),
    ];

    let ship_with = |what: &str, target: Target| Ship {
        kind: ShipKind::Deploy,
        what: what.to_owned(),
        target: Some(target),
    };

    let non_deploy_cases: Vec<(Place, Ship)> = vec![
        (
            vercel.clone(),
            ship_with(
                "vercel env add SECRET production",
                Target::Vercel { production: true },
            ),
        ),
        (
            vercel.clone(),
            ship_with(
                "vercel env rm SECRET production",
                Target::Vercel { production: true },
            ),
        ),
        (
            vercel.clone(),
            ship_with(
                "vercel project rm acme",
                Target::Vercel { production: true },
            ),
        ),
        (
            vercel.clone(),
            ship_with(
                "vercel domains rm acme.dev",
                Target::Vercel { production: true },
            ),
        ),
        (
            vercel.clone(),
            ship_with("vercel dns rm rec_123", Target::Vercel { production: true }),
        ),
        (
            vercel.clone(),
            ship_with(
                "vercel certs rm cert_123",
                Target::Vercel { production: true },
            ),
        ),
        (
            vercel.clone(),
            ship_with(
                "vercel blob del https://example.com/a",
                Target::Vercel { production: true },
            ),
        ),
        (
            vercel.clone(),
            ship_with("vercel rm dpl_123", Target::Vercel { production: true }),
        ),
        (
            vercel.clone(),
            ship_with(
                "vercel --scope acme rm dpl_123",
                Target::Vercel { production: true },
            ),
        ),
        (
            vercel.clone(),
            ship_with(
                "vercel alias rm acme.dev",
                Target::Vercel { production: true },
            ),
        ),
        (
            tf.clone(),
            ship_with(
                "terraform destroy",
                Target::TerraformWorkspace {
                    name: "prod".into(),
                },
            ),
        ),
        (
            tf.clone(),
            ship_with(
                "terraform apply -destroy",
                Target::TerraformWorkspace {
                    name: "prod".into(),
                },
            ),
        ),
        (
            pulumi.clone(),
            ship_with(
                "pulumi destroy -s prod",
                Target::Stage {
                    tool: "Pulumi".into(),
                    name: "prod".into(),
                },
            ),
        ),
        (
            cdk.clone(),
            ship_with(
                "cdk destroy prod",
                Target::Stage {
                    tool: "CDK".into(),
                    name: "prod".into(),
                },
            ),
        ),
        (
            kube.clone(),
            ship_with(
                "kubectl --context prod delete deployment web",
                Target::KubeContext {
                    name: "prod".into(),
                },
            ),
        ),
        (
            kube.clone(),
            ship_with(
                "helm --kube-context prod uninstall web",
                Target::KubeContext {
                    name: "prod".into(),
                },
            ),
        ),
        (
            kube.clone(),
            ship_with(
                "helm --kube-context prod delete web",
                Target::KubeContext {
                    name: "prod".into(),
                },
            ),
        ),
        (
            aws.clone(),
            ship_with(
                "aws --profile prod cloudformation delete-stack --stack-name web",
                Target::AwsProfile {
                    name: "prod".into(),
                },
            ),
        ),
        (
            aws.clone(),
            ship_with(
                "aws --profile prod s3 rm s3://prod-bucket/app.js",
                Target::AwsProfile {
                    name: "prod".into(),
                },
            ),
        ),
        (
            aws.clone(),
            ship_with(
                "aws --profile prod s3 rb s3://prod-bucket",
                Target::AwsProfile {
                    name: "prod".into(),
                },
            ),
        ),
        (
            sst.clone(),
            ship_with(
                "sst remove --stage prod",
                Target::Stage {
                    tool: "SST".into(),
                    name: "prod".into(),
                },
            ),
        ),
        (
            sam.clone(),
            ship_with(
                "sam delete --config-env prod",
                Target::Stage {
                    tool: "SAM".into(),
                    name: "prod".into(),
                },
            ),
        ),
        (
            dokku.clone(),
            ship_with(
                "dokku apps:destroy prod",
                Target::Stage {
                    tool: "Dokku".into(),
                    name: "prod".into(),
                },
            ),
        ),
        (
            ssh_place.clone(),
            ship_with(
                "ssh citadel 'rm -rf /srv/app'",
                Target::Stage {
                    tool: crate::ship::SSH.into(),
                    name: "citadel".into(),
                },
            ),
        ),
        (
            workflow.clone(),
            ship_with(
                "gh run rerun 12345",
                Target::Workflow {
                    file: "deploy.yml".into(),
                    environments: vec!["production".into()],
                    inputs: Vec::new(),
                    rerun: Some("run 12345".into()),
                    unread: false,
                },
            ),
        ),
        (
            workflow.clone(),
            ship_with(
                "gh run rerun 12345",
                Target::Rerun {
                    repo: "acme/web".into(),
                    of: "run 12345".into(),
                },
            ),
        ),
        (
            workflow.clone(),
            ship_with(
                "gh workflow run deploy.yml",
                Target::Workflow {
                    file: "deploy.yml".into(),
                    environments: Vec::new(),
                    inputs: Vec::new(),
                    rerun: None,
                    unread: true,
                },
            ),
        ),
        (
            rundeck.clone(),
            ship_with(
                "rundeck_edit {\"job\":\"prod/deploy\"}",
                Target::RundeckJob {
                    path: "prod/deploy".into(),
                    production: true,
                },
            ),
        ),
        (
            rundeck.clone(),
            ship_with(
                "rundeck_import {\"job\":\"prod/deploy\"}",
                Target::RundeckJob {
                    path: "prod/deploy".into(),
                    production: true,
                },
            ),
        ),
    ];

    for (place, ship) in &non_deploy_cases {
        assert!(
            !judge::ordinary(place, ship, false),
            "expected ordinary == false for {}",
            ship.what
        );
    }

    let deploy_cases: Vec<(Place, Ship)> = vec![
        (vercel.clone(), deploy("vercel --prod")),
        (
            tf.clone(),
            ship_with(
                "terraform apply",
                Target::TerraformWorkspace {
                    name: "prod".into(),
                },
            ),
        ),
        (
            kube.clone(),
            ship_with(
                "kubectl --context prod apply -f k8s",
                Target::KubeContext {
                    name: "prod".into(),
                },
            ),
        ),
        (
            aws.clone(),
            ship_with(
                "aws --profile prod ecs update-service --service web",
                Target::AwsProfile {
                    name: "prod".into(),
                },
            ),
        ),
        (
            workflow.clone(),
            ship_with(
                "gh workflow run deploy.yml",
                Target::Workflow {
                    file: "deploy.yml".into(),
                    environments: vec!["production".into()],
                    inputs: Vec::new(),
                    rerun: None,
                    unread: false,
                },
            ),
        ),
        (
            rundeck.clone(),
            ship_with(
                "rundeck_run {\"job\":\"prod/deploy\"}",
                Target::RundeckJob {
                    path: "prod/deploy".into(),
                    production: true,
                },
            ),
        ),
    ];

    for (place, ship) in &deploy_cases {
        assert!(
            judge::ordinary(place, ship, false),
            "expected ordinary == true for {}",
            ship.what
        );
    }

    let core = core_at(None, &project, all_places.clone());
    for (_, ship) in &non_deploy_cases {
        assert!(run(&core, ship.clone(), &cwd).is_err(), "{}", ship.what);
        let call = open_calls(&core)
            .into_iter()
            .find(|call| call.action.as_deref() == Some(ship.what.as_str()))
            .unwrap_or_else(|| panic!("no open call for {}", ship.what));
        assert!(
            !offered(&call),
            "non-deploy offered always allow: {}",
            ship.what
        );
        assert_eq!(ship::take_back(&core, "agent", &call.id), Some(Ok(())));
    }

    let core = core_at(None, &project, all_places);
    for (place, ship) in &deploy_cases {
        assert!(run(&core, ship.clone(), &cwd).is_err(), "{}", ship.what);
        let call = open_calls(&core)
            .into_iter()
            .find(|call| {
                call.place.as_ref().map(|p| p.id.as_str()) == Some(place.shown.id.as_str())
            })
            .unwrap_or_else(|| panic!("no open call for {}", ship.what));
        assert!(
            offered(&call),
            "deploy did not offer always allow: {}",
            ship.what
        );
        answer(&core, &call.id, ship::ALWAYS).await;
    }

    for (_, ship) in &deploy_cases {
        assert!(
            run(&core, ship.clone(), &cwd).is_ok(),
            "allowed deploy did not pass: {}",
            ship.what
        );
    }

    // Even in the same turn (while the ALWAYS yes is still active) and after the turn ends,
    // every non-deploy action must still ask and never offer always allow.
    for (_, ship) in &non_deploy_cases {
        let ran = run(&core, ship.clone(), &cwd);
        assert!(
            ran.is_err(),
            "non-deploy passed after always allow: {}",
            ship.what
        );
        let call = open_calls(&core)
            .into_iter()
            .find(|call| call.action.as_deref() == Some(ship.what.as_str()))
            .unwrap_or_else(|| panic!("no open call after always allow for {}", ship.what));
        assert!(
            !offered(&call),
            "non-deploy offered always allow after allow: {}",
            ship.what
        );
        assert_eq!(ship::take_back(&core, "agent", &call.id), Some(Ok(())));
    }

    core.ship().turn_started("agent");
    core.ship().turn_ended("agent");
    for (_, ship) in &deploy_cases {
        assert!(
            run(&core, ship.clone(), &cwd).is_ok(),
            "allowed deploy did not pass in next turn: {}",
            ship.what
        );
    }

    std::fs::write(cwd.join("vercel.json"), "{}").unwrap();
    for ship in [
        Ship {
            kind: ShipKind::Push,
            what: "git push --force origin HEAD:main".into(),
            target: None,
        },
        Ship {
            kind: ShipKind::Merge,
            what: "gh pr merge 5 --admin".into(),
            target: None,
        },
    ] {
        assert!(run(&core, ship.clone(), &cwd).is_err(), "{}", ship.what);
        let call = open_calls(&core)
            .into_iter()
            .find(|call| call.action.as_deref() == Some(ship.what.as_str()))
            .unwrap_or_else(|| panic!("no open call for {}", ship.what));
        assert!(
            !offered(&call),
            "forced push or admin merge offered always allow: {}",
            ship.what
        );
        assert_eq!(ship::take_back(&core, "agent", &call.id), Some(Ok(())));
    }
}

/// Deleting stale feature branches with `git push origin --delete ...` in a repo that deploys
/// docs from `main` via `.github/workflows/docs.yml` must pass without asking to "Change The
/// docs.yml workflow on GitHub", while deleting `main` asks to delete it without showing HEAD's
/// commit subject, and a real docs deploy uses lowercase "the docs.yml workflow on GitHub".
#[test]
fn deleting_stale_branches_does_not_trigger_ci_push_deploy_gate() {
    let dir = repo();
    let (cwd, project) = work_of(&dir);
    git(&cwd, &["checkout", "main"]);
    let workflows = cwd.join(".github/workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(
        workflows.join("docs.yml"),
        include_str!("../../../../../.github/workflows/docs.yml"),
    )
    .unwrap();
    std::fs::create_dir_all(cwd.join("docs-site")).unwrap();
    std::fs::write(cwd.join("docs-site/index.md"), "docs\n").unwrap();
    git(&cwd, &["add", "."]);
    git(
        &cwd,
        &[
            "commit",
            "-m",
            "Add shared attachment composer to mobile Asks and Artifacts",
        ],
    );
    git(&cwd, &["push", "origin", "main"]);

    for branch in [
        "feat/lead-one-piece-work-under-2",
        "feat/project-settings",
        "shots/pr-188",
    ] {
        git(&cwd, &["checkout", "-b", branch, "main"]);
        git(&cwd, &["push", "-u", "origin", branch]);
    }
    git(&cwd, &["checkout", "main"]);

    let core = core_at(None, &project, found::in_files(&cwd));
    let push = |what: &str| Ship {
        kind: ShipKind::Push,
        what: what.to_owned(),
        target: None,
    };

    for safe in [
        "git push origin --delete feat/lead-one-piece-work-under-2 feat/project-settings shots/pr-188",
        "git push origin :feat/lead-one-piece-work-under-2",
        "git push -d origin feat/project-settings",
        "git push origin feat/lead-one-piece-work-under-2 feat/project-settings",
    ] {
        assert!(
            run(&core, push(safe), &cwd).is_ok_and(|deploy| deploy.is_none()),
            "{safe} should pass without gating"
        );
    }
    assert!(open_calls(&core).is_empty());

    assert!(run(&core, push("git push origin --delete main"), &cwd).is_err());
    let delete_call = open_calls(&core).remove(0);
    assert_eq!(delete_call.question, "Delete main on GitHub?");
    assert_eq!(delete_call.options[0].label, "Delete the ref");
    assert_eq!(delete_call.context, None);
    assert_eq!(
        ship::take_back(&core, "agent", &delete_call.id),
        Some(Ok(()))
    );

    std::fs::write(cwd.join("docs-site/index.md"), "updated docs\n").unwrap();
    git(&cwd, &["commit", "-am", "Update docs landing copy"]);
    assert!(run(&core, push("git push origin main"), &cwd).is_err());
    let deploy_call = open_calls(&core).remove(0);
    assert_eq!(
        deploy_call.question,
        "Change the docs.yml workflow on GitHub with this work?"
    );
    assert_eq!(
        deploy_call.options[0].label,
        "Change the docs.yml workflow on GitHub"
    );
    assert_eq!(
        deploy_call.context.as_deref(),
        Some("The work's latest commit: Update docs landing copy")
    );
}
