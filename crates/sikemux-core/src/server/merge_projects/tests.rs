use serde_json::{json, Value};
use sikemux_calls::memory::{MemoryAddParams, MemoryParams, NewMemory};
use sikemux_view::memory::Store;
use sikemux_wire::protocol::BuildIdentity;

use super::*;
use crate::cli::protocol::HarnessRequest;
use crate::server::access::Peer;
use crate::server::hosts::team::Foreign;
use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
use crate::server::{harness, ServerCore};

struct Two {
    core: Arc<Core>,
    shop: ProjectInfo,
    api: ProjectInfo,
    _dir: tempfile::TempDir,
}

async fn two() -> Two {
    let dir = tempfile::tempdir().expect("temp dir");
    let core =
        ServerCore::new(BuildIdentity::default(), Some(&dir.path().join("data"))).expect("core");
    let mut added = Vec::new();
    for name in ["shop", "api"] {
        let folder = dir.path().join(name);
        std::fs::create_dir_all(&folder).expect("project folder");
        let project = add_project(&core, AddProjectParams::at(folder)).await;
        added.push(project.expect("project"));
    }
    let api = added.pop().expect("api");
    let shop = added.pop().expect("shop");
    Two {
        core,
        shop,
        api,
        _dir: dir,
    }
}

impl Two {
    async fn merge(&self) -> String {
        let params = json!({ "targetProjectId": self.shop.id, "sourceProjectIds": [self.api.id] });
        let params = serde_json::from_value(params).expect("params");
        merge(&self.core, params).await.expect("merged").merge_id
    }

    /// A worker of `api` on another host.
    fn add_far_worker(&self) {
        let far: Foreign = serde_json::from_value(json!({
            "agentId": "far", "host": "h", "name": "Goku", "cli": "claude",
            "project": self.api.path, "parent": null, "role": "worker", "status": "idle",
            "activeAt": 1, "repo": null, "landed": null,
        }))
        .expect("a worker");
        self.core.hosts().team.add(far);
    }

    async fn task(
        &self,
        project: &ProjectInfo,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let request = HarnessRequest {
            id: "call".into(),
            project: project.path.to_string_lossy().into_owned(),
            agent_id: Some("far".into()),
            method: method.into(),
            params,
        };
        harness::record_write(&self.core, &request).await
    }

    async fn undo(&self, merge_id: String) {
        let undone = undo(&self.core, UndoProjectMergeParams { merge_id }).await;
        undone.expect("undone");
    }

    async fn rules(&self, project: &ProjectInfo) -> Vec<String> {
        let project = project.path.to_string_lossy().into_owned();
        let view = memory::person_view(&self.core, Peer::App, MemoryParams { project }).await;
        (view.expect("memory").stores.into_iter())
            .filter(|kept| kept.store == Store::Project)
            .flat_map(|kept| kept.rules)
            .map(|shown| shown.rule.text)
            .collect()
    }

    async fn add_rule(&self, project: &ProjectInfo, text: &str) {
        let params = MemoryAddParams {
            project: project.path.to_string_lossy().into_owned(),
            entry: NewMemory::Rule {
                text: text.to_owned(),
                goal: None,
                sensitive: false,
                store: Store::Project,
                pinned: false,
                supersedes: None,
            },
        };
        let added = memory::person_add(&self.core, Peer::App, params).await;
        added.expect("rule");
    }
}

/// An undo that got as far as giving the source its memory back, then ran again.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_written_between_two_tries_of_an_undo_stays() {
    let two = two().await;
    two.add_rule(&two.api, "Old").await;
    let merge_id = two.merge().await;
    let mut journal = journal::all(&two.core).pop().expect("journal");
    steps::back(&two.core, &mut journal).expect("first try");
    memory::rekey(&two.core, &[]);
    two.add_rule(&two.api, "Written since").await;
    two.undo(merge_id).await;
    assert_eq!(two.rules(&two.api).await, ["Old", "Written since"]);
}

/// A merge that fails with everything already moved.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_merge_gives_back_agents_on_other_hosts() {
    let two = two().await;
    let core = &two.core;
    let folder = two.api.path.to_string_lossy().into_owned();
    two.add_far_worker();
    let mut journal =
        steps::prepare(core, &two.shop, std::slice::from_ref(&two.api)).expect("prepared");
    (core
        .workspaces()
        .merge_projects(&journal.before, &journal.added))
    .expect("folded");
    steps::forward(core, &mut journal).expect("moved");
    put_back(core, &mut journal).expect("put back");
    let far = core.hosts().team.all_including_closed().pop();
    assert_eq!(far.expect("a worker").project, folder);
}

/// It would change the other project's task, which has that number.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_using_an_old_task_number_is_told_the_new_one() {
    let two = two().await;
    two.add_far_worker();
    for project in [&two.shop, &two.api] {
        let added = two
            .task(project, "task.add", json!({ "title": project.name }))
            .await;
        added.expect("task");
    }
    two.merge().await;
    let change = json!({ "task": 1, "title": "Changed" });
    let refused = two.task(&two.api, "task.update", change.clone()).await;
    assert!(refused.expect_err("an old number").contains("#1 is #2"));
    let meant = two.task(&two.api, "task.update", change).await;
    meant.expect("the number it means");
}

#[tokio::test(flavor = "multi_thread")]
async fn org_projects_kept_apart_stay_apart_through_a_merge() {
    let two = two().await;
    let kept = |id: &str| {
        two.core
            .workspaces()
            .project_info(id)
            .expect("project")
            .kept_separate
    };
    (two.core.workspaces().mutate_projects(|projects, _, _| {
        for project in projects.iter_mut() {
            project.kept_separate = vec![format!("from-{}", project.name), "both".to_owned()];
        }
        Ok::<_, CoreError>(())
    }))
    .expect("kept apart");
    let merge_id = two.merge().await;
    assert_eq!(kept(&two.shop.id), ["from-shop", "both", "from-api"]);
    two.undo(merge_id).await;
    assert_eq!(kept(&two.shop.id), ["from-shop", "both"]);
    assert_eq!(kept(&two.api.id), ["from-api", "both"]);
}
