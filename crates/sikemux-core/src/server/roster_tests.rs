use super::*;
use crate::server::ports::{self, ListeningPort, PortOwner};
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::server::ServerCore;

#[tokio::test(flavor = "multi_thread")]
async fn default_agent_list_and_project_ports_include_spawned_sub_repo_workers() {
    let core = Core::new(Default::default(), None).unwrap();
    let parent_dir = tempfile::tempdir().unwrap();
    let sub_repo_dir = parent_dir.path().join("academy-mobile");
    std::fs::create_dir_all(&sub_repo_dir).unwrap();
    let other_dir = tempfile::tempdir().unwrap();

    let parent_project = crate::server::workspace::add_project(
        &core,
        AddProjectParams::at(parent_dir.path().to_owned()),
    )
    .await
    .unwrap();
    let sub_project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(sub_repo_dir.clone()))
            .await
            .unwrap();
    let other_project = crate::server::workspace::add_project(
        &core,
        AddProjectParams::at(other_dir.path().to_owned()),
    )
    .await
    .unwrap();

    let parent_path = parent_project.path.to_string_lossy().into_owned();
    let sub_path = sub_project.path.to_string_lossy().into_owned();
    let other_path = other_project.path.to_string_lossy().into_owned();

    let register = |id: &str,
                    name: &str,
                    project_id: &str,
                    project_path: &str,
                    cwd: &std::path::Path,
                    parent: Option<&str>| {
        let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "id": id,
            "provider": "antigravity",
            "project": project_id,
            "cwd": cwd,
            "title": id,
            "permissionMode": "auto",
            "terminal": true,
        }))
        .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
        core.names().adopt(
            crate::server::names::Adopted {
                agent_id: id,
                name,
                project: project_path.to_owned(),
                parent,
                provider: "antigravity",
                reports: parent.is_some(),
                task: None,
            },
            [id.to_owned()].into(),
        );
    };

    register(
        "agent-chief",
        "Chief",
        &parent_project.id,
        &parent_path,
        &parent_project.path,
        None,
    );
    register(
        "agent-leafa",
        "Leafa",
        &sub_project.id,
        &sub_path,
        &sub_project.path,
        Some("agent-chief"),
    );
    register(
        "agent-other",
        "Other",
        &other_project.id,
        &other_path,
        &other_project.path,
        None,
    );

    let listed = rows(&core, Some(&parent_path), "agent-chief");
    let ids: Vec<&str> = listed
        .iter()
        .filter_map(|row| row["agentId"].as_str())
        .collect();
    assert!(ids.contains(&"agent-chief"), "chief missing: {listed:?}");
    assert!(
        ids.contains(&"agent-leafa"),
        "spawned sub-repo worker missing from default agent_list: {listed:?}"
    );
    assert!(
        !ids.contains(&"agent-other"),
        "unrelated project agent leaked into agent_list: {listed:?}"
    );

    let leafa = listed
        .iter()
        .find(|row| row["agentId"] == "agent-leafa")
        .unwrap();
    assert_eq!(leafa["project"].as_str(), Some(sub_path.as_str()));
    let chief = listed
        .iter()
        .find(|row| row["agentId"] == "agent-chief")
        .unwrap();
    assert!(chief.get("project").is_none());

    let listening = vec![
        ListeningPort {
            port: 4100,
            address: "127.0.0.1".into(),
            pid: 100,
            process: "agy".into(),
            project: Some(sub_path.clone()),
            owner: PortOwner::Agent {
                agent_id: "agent-leafa".into(),
                label: "Leafa".into(),
                session_id: None,
            },
        },
        ListeningPort {
            port: 4200,
            address: "127.0.0.1".into(),
            pid: 200,
            process: "agy".into(),
            project: Some(other_path),
            owner: PortOwner::Agent {
                agent_id: "agent-other".into(),
                label: "Other".into(),
                session_id: None,
            },
        },
    ];
    let project_ports = ports::for_project(&core, listening, &parent_project.path);
    let port_numbers: Vec<u16> = project_ports.iter().map(|p| p.listening.port).collect();
    assert_eq!(port_numbers, vec![4100]);
}

#[tokio::test(flavor = "multi_thread")]
async fn chief_alias_space_fence_and_rule83_explicit_id_reporting() {
    use crate::server::access::Peer;
    use crate::server::memory::{person_add, MemoryAddParams, NewMemory};
    use crate::server::workspace::{
        add_project, set_spaces, update_project, SpacesParams, UpdateProjectParams,
    };
    use sikemux_view::memory::Store;
    use sikemux_view::workspace::SpaceInfo;

    let core = Core::new(Default::default(), None).unwrap();
    set_spaces(
        &core,
        SpacesParams {
            spaces: vec![
                SpaceInfo {
                    id: "space-personal".into(),
                    name: "Personal".into(),
                    icon: "user".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: Vec::new(),
                },
                SpaceInfo {
                    id: "space-work".into(),
                    name: "Acme".into(),
                    icon: "briefcase".into(),
                    browser_profile: None,
                    org_id: Some("org-acme".into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                },
            ],
        },
    )
    .unwrap();

    let root = tempfile::tempdir().unwrap();
    let make = |name: &str| {
        let dir = root.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };
    let bench = add_project(&core, AddProjectParams::at(make("benchnode")))
        .await
        .unwrap();
    let portfolio = add_project(&core, AddProjectParams::at(make("react-portfolio")))
        .await
        .unwrap();
    let sikemux = add_project(&core, AddProjectParams::at(make("sikemux")))
        .await
        .unwrap();
    let work = add_project(&core, AddProjectParams::at(make("acme-web")))
        .await
        .unwrap();

    for (proj, space_id) in [
        (&bench, "space-personal"),
        (&portfolio, "space-personal"),
        (&sikemux, "space-personal"),
        (&work, "space-work"),
    ] {
        update_project(
            &core,
            UpdateProjectParams::space(proj.id.clone(), Some(space_id.into())),
        )
        .unwrap();
    }

    let bench_path = bench.path.to_string_lossy().into_owned();
    let sikemux_path = sikemux.path.to_string_lossy().into_owned();
    let work_path = work.path.to_string_lossy().into_owned();

    core.workspaces()
        .set_chief(&bench.id, "agent-chief-bench", 1)
        .unwrap();
    core.workspaces()
        .set_chief(&portfolio.id, "agent-chief-portfolio", 1)
        .unwrap();
    core.workspaces()
        .set_chief(&sikemux.id, "agent-chief-sikemux", 1)
        .unwrap();
    core.workspaces()
        .set_chief(&work.id, "agent-chief-work", 1)
        .unwrap();

    let register = |id: &str, project_id: &str, project_path: &str, cwd: &std::path::Path| {
        let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "id": id,
            "provider": "antigravity",
            "project": project_id,
            "cwd": cwd,
            "title": id,
            "permissionMode": "auto",
            "terminal": true,
        }))
        .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
        core.names().adopt(
            crate::server::names::Adopted {
                agent_id: id,
                name: "Chief",
                project: project_path.to_owned(),
                parent: None,
                provider: "antigravity",
                reports: false,
                task: None,
            },
            [id.to_owned()].into(),
        );
    };
    register("agent-chief-bench", &bench.id, &bench_path, &bench.path);
    // Intentionally leave portfolio chief asleep/unregistered in open drafts to verify asleep resolution.
    register(
        "agent-chief-sikemux",
        &sikemux.id,
        &sikemux_path,
        &sikemux.path,
    );
    register("agent-chief-work", &work.id, &work_path, &work.path);

    let all_agents = listed(&core);

    // chief:<project> resolves sibling in same Space (even asleep).
    let resolved = resolve_for(
        &core,
        &all_agents,
        "chief:react-portfolio",
        &bench_path,
        "agent-chief-bench",
        AccessMode::Read,
    )
    .expect("sibling chief alias resolves");
    assert_eq!(resolved.agent_id, "agent-chief-portfolio");
    assert!(resolved.reach == Reach::Asleep);

    // chief:<project> resolves across case differences.
    let resolved_sikemux = resolve_for(
        &core,
        &all_agents,
        "@Chief:SIKEMUX",
        &bench_path,
        "agent-chief-bench",
        AccessMode::Read,
    )
    .expect("case-insensitive chief alias resolves");
    assert_eq!(resolved_sikemux.agent_id, "agent-chief-sikemux");

    // Space/Org fence blocks Personal -> Work org chief:<project> and explicit ID.
    let blocked = resolve_for(
        &core,
        &all_agents,
        "chief:acme-web",
        &bench_path,
        "agent-chief-bench",
        AccessMode::Read,
    )
    .err()
    .expect("cross-org chief alias must be blocked");
    assert!(blocked.contains("boundary guard"), "{blocked}");

    let blocked_id = resolve_for(
        &core,
        &all_agents,
        "agent-chief-work",
        &bench_path,
        "agent-chief-bench",
        AccessMode::Send { explicit_id: false },
    )
    .err()
    .expect("cross-org explicit id must be blocked");
    assert!(blocked_id.contains("boundary guard"), "{blocked_id}");

    // agent_list(allProjects: true) respects the Space/Org fence.
    let personal_all = rows_in_scope(&core, None, Some(&bench_path), "agent-chief-bench");
    let personal_ids: Vec<&str> = personal_all
        .iter()
        .filter_map(|row| row["agentId"].as_str())
        .collect();
    assert!(personal_ids.contains(&"agent-chief-bench"));
    assert!(personal_ids.contains(&"agent-chief-sikemux"));
    assert!(
        !personal_ids.contains(&"agent-chief-work"),
        "work org agent leaked into personal allProjects list: {personal_ids:?}"
    );

    let work_all = rows_in_scope(&core, None, Some(&work_path), "agent-chief-work");
    let work_ids: Vec<&str> = work_all
        .iter()
        .filter_map(|row| row["agentId"].as_str())
        .collect();
    assert!(work_ids.contains(&"agent-chief-work"));
    assert!(
        !work_ids.contains(&"agent-chief-bench"),
        "personal agent leaked into work allProjects list: {work_ids:?}"
    );

    // Rule #83 preservation: personal rule naming Sikemux @Chief's explicit agent ID
    // allows explicit-ID agent_send from Work org, while agent_read and chief:sikemux stay blocked.
    person_add(
        &core,
        Peer::Local,
        MemoryAddParams {
            project: sikemux_path.clone(),
            entry: NewMemory::Rule {
                text:
                    "Report Sikemux issues directly to @Chief (agent-chief-sikemux) via agent_send."
                        .into(),
                goal: None,
                sensitive: false,
                store: Store::Personal,
                pinned: true,
                supersedes: None,
            },
        },
    )
    .await
    .unwrap();

    let rule83_send = resolve_for(
        &core,
        &all_agents,
        "agent-chief-sikemux",
        &work_path,
        "agent-chief-work",
        AccessMode::Send { explicit_id: false },
    )
    .expect("Rule #83 explicit-ID agent_send to Sikemux @Chief must remain allowed");
    assert_eq!(rule83_send.agent_id, "agent-chief-sikemux");

    assert!(
        resolve_for(
            &core,
            &all_agents,
            "agent-chief-sikemux",
            &work_path,
            "agent-chief-work",
            AccessMode::Read,
        )
        .is_err(),
        "agent_read across org boundary must remain blocked even with Rule #83"
    );
    assert!(
        resolve_for(
            &core,
            &all_agents,
            "chief:sikemux",
            &work_path,
            "agent-chief-work",
            AccessMode::Send { explicit_id: false },
        )
        .is_err(),
        "chief:<project> alias across org boundary must remain blocked"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn non_org_overlap_send_requires_mutual_overlap_and_empty_project_space_chief_cannot_fail_open(
) {
    use crate::server::workspace::{
        add_project, set_spaces, update_project, SpacesParams, UpdateProjectParams,
    };
    use sikemux_view::workspace::SpaceInfo;

    let core = Core::new(Default::default(), None).unwrap();
    set_spaces(
        &core,
        SpacesParams {
            spaces: vec![
                SpaceInfo {
                    id: "space-home".into(),
                    name: "Home".into(),
                    icon: "user".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: vec!["space-labs".into()],
                },
                SpaceInfo {
                    id: "space-labs".into(),
                    name: "Labs".into(),
                    icon: "flask".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: Vec::new(),
                },
                SpaceInfo {
                    id: "space-work".into(),
                    name: "Work".into(),
                    icon: "briefcase".into(),
                    browser_profile: None,
                    org_id: Some("org-work".into()),
                    chief: Some("agent-space-chief-work".into()),
                    overlap_spaces: Vec::new(),
                },
            ],
        },
    )
    .unwrap();

    let root = tempfile::tempdir().unwrap();
    let home_dir = root.path().join("home-proj");
    let labs_dir = root.path().join("labs-proj");
    std::fs::create_dir_all(&home_dir).unwrap();
    std::fs::create_dir_all(&labs_dir).unwrap();
    let home_proj = add_project(&core, AddProjectParams::at(home_dir))
        .await
        .unwrap();
    let labs_proj = add_project(&core, AddProjectParams::at(labs_dir))
        .await
        .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(home_proj.id.clone(), Some("space-home".into())),
    )
    .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(labs_proj.id.clone(), Some("space-labs".into())),
    )
    .unwrap();

    let home_path = home_proj.path.to_string_lossy().into_owned();
    let labs_path = labs_proj.path.to_string_lossy().into_owned();

    // One-way read-only Space overlap allows List/Read from Home -> Labs,
    // but refuses Send because Labs could not reply symmetrically.
    assert!(check_space_access(
        &core,
        "agent-home",
        &home_path,
        &labs_path,
        "agent-labs",
        AccessMode::Read,
    )
    .is_ok());
    let one_way_send = check_space_access(
        &core,
        "agent-home",
        &home_path,
        &labs_path,
        "agent-labs",
        AccessMode::Send { explicit_id: true },
    )
    .unwrap_err();
    assert!(
        one_way_send.contains("mutual Space overlap"),
        "expected mutual overlap requirement: {one_way_send}"
    );

    // Org Space Chief with empty caller_project MUST NOT fail open into Home Space.
    let space_chief_err = check_space_access(
        &core,
        "agent-space-chief-work",
        "",
        &home_path,
        "agent-home",
        AccessMode::Send { explicit_id: true },
    )
    .unwrap_err();
    assert!(
        space_chief_err.contains("Home/Work boundary guard"),
        "empty-project Org Space chief must not bypass Home/Work boundary: {space_chief_err}"
    );

    // Mutual non-org overlap permits symmetric bidirectional Send.
    set_spaces(
        &core,
        SpacesParams {
            spaces: vec![
                SpaceInfo {
                    id: "space-home".into(),
                    name: "Home".into(),
                    icon: "user".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: vec!["space-labs".into()],
                },
                SpaceInfo {
                    id: "space-labs".into(),
                    name: "Labs".into(),
                    icon: "flask".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: vec!["space-home".into()],
                },
            ],
        },
    )
    .unwrap();
    assert!(check_space_access(
        &core,
        "agent-home",
        &home_path,
        &labs_path,
        "agent-labs",
        AccessMode::Send { explicit_id: true },
    )
    .is_ok());
    assert!(check_space_access(
        &core,
        "agent-labs",
        &labs_path,
        &home_path,
        "agent-home",
        AccessMode::Send { explicit_id: true },
    )
    .is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn move_account_refusal_for_accounts_by_hand_guides_lead_not_to_ask_person() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("shop");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = crate::server::workspace::add_project(&core, AddProjectParams::at(repo))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let register = |id: &str, name: &str, parent: Option<&str>| {
        let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "id": id,
            "provider": "antigravity",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": "auto",
            "terminal": true,
        }))
        .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
        core.names().adopt(
            crate::server::names::Adopted {
                agent_id: id,
                name,
                project: folder.clone(),
                parent,
                provider: "antigravity",
                reports: parent.is_some(),
                task: None,
            },
            [id.to_owned()].into(),
        );
    };
    register("agent-chief", "Chief", None);
    register("agent-haiba", "Haiba", Some("agent-chief"));

    let req = HarnessRequest {
        id: "1".into(),
        project: folder,
        agent_id: Some("agent-chief".into()),
        method: "agent.account".into(),
        params: json!({
            "agents": ["@Haiba"],
            "account": "acct-2",
        }),
    };
    let res = move_account(&core, &req)
        .await
        .expect("move_account returns result");
    assert_eq!(res["moved"], json!([]));
    let refused = res["refused"].as_array().expect("refused list");
    assert_eq!(refused.len(), 1);
    let reason = refused[0]["reason"].as_str().expect("refusal reason");
    assert!(
        reason.contains("only the person moves Antigravity's running chats to another account (provider policy)"),
        "{reason}"
    );
    assert!(
        reason.contains("one-tap move card")
            && reason.contains("do not raise a duplicate ask to the person")
            && reason.contains("decide internally"),
        "{reason}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn project_chief_can_close_finished_board_trigger_agent_with_guards() {
    use crate::server::activity::{Activity, ActivityCore};
    use crate::server::board::{
        add_card, change_card, claim_card, Adding, By, CardStatus, Changes,
    };
    use crate::server::turn_state::Work;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_view::turn::WorkAt;

    let core = Core::new(Default::default(), None).unwrap();
    let root = tempfile::tempdir().unwrap();
    let sikemux_dir = root.path().join("sikemux");
    let other_dir = root.path().join("other");
    std::fs::create_dir_all(&sikemux_dir).unwrap();
    std::fs::create_dir_all(&other_dir).unwrap();

    let sikemux = add_project(&core, AddProjectParams::at(sikemux_dir))
        .await
        .unwrap();
    let other = add_project(&core, AddProjectParams::at(other_dir))
        .await
        .unwrap();
    let sikemux_path = sikemux.path.to_string_lossy().into_owned();
    let other_path = other.path.to_string_lossy().into_owned();

    core.workspaces()
        .set_chief(&sikemux.id, "agent-chief-sikemux", 1)
        .unwrap();
    core.workspaces()
        .set_chief(&other.id, "agent-chief-other", 1)
        .unwrap();

    let register =
        |id: &str, name: &str, project_id: &str, project_path: &str, cwd: &std::path::Path| {
            let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
                "id": id,
                "provider": "claude",
                "project": project_id,
                "cwd": cwd,
                "title": name,
                "permissionMode": "bypass",
            }))
            .unwrap();
            core.workspaces().put_agent_draft(draft).unwrap();
            core.names().adopt(
                crate::server::names::Adopted {
                    agent_id: id,
                    name,
                    project: project_path.to_owned(),
                    parent: None,
                    provider: "claude",
                    reports: false,
                    task: None,
                },
                [id.to_owned()].into(),
            );
        };

    register(
        "agent-chief-sikemux",
        "Chief",
        &sikemux.id,
        &sikemux_path,
        &sikemux.path,
    );
    register(
        "agent-chief-other",
        "Chief",
        &other.id,
        &other_path,
        &other.path,
    );
    register(
        "agent-peer",
        "Peer",
        &sikemux.id,
        &sikemux_path,
        &sikemux.path,
    );
    register(
        "agent-gine",
        "Gine",
        &sikemux.id,
        &sikemux_path,
        &sikemux.path,
    );
    register(
        "agent-person",
        "PersonChat",
        &sikemux.id,
        &sikemux_path,
        &sikemux.path,
    );

    let (card_id, _) = add_card(
        &core,
        &sikemux_path,
        &By::Person,
        Adding {
            title: "pr-fan: GitHub pull request event".to_owned(),
            trigger: Some(8820),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    claim_card(&core, &sikemux_path, "agent-gine", card_id).unwrap();
    change_card(
        &core,
        &sikemux_path,
        &By::Agent("agent-gine".to_owned()),
        card_id,
        Changes {
            status: Some(CardStatus::Done),
            ..Changes::default()
        },
    )
    .unwrap();
    core.inbox().ended("agent-gine", None, None);
    core.inbox().keep_work(
        "agent-gine",
        Work {
            changes: WorkAt::None,
            head: None,
            head_at: None,
            project: sikemux_path.clone(),
            can_try: false,
            own: Vec::new(),
            shared: 0,
        },
    );

    let agents = listed(&core);
    let waited = HashMap::new();

    // Project @Chief can close a finished board-trigger agent in its project.
    let ok = closable(
        &core,
        &agents,
        &waited,
        "@Gine",
        &sikemux_path,
        "agent-chief-sikemux",
    )
    .expect("project @Chief must be allowed to close finished board-trigger agent");
    assert_eq!(ok.agent_id, "agent-gine");

    // A non-chief peer or another project's chief cannot close @Gine.
    assert!(
        closable(
            &core,
            &agents,
            &waited,
            "@Gine",
            &sikemux_path,
            "agent-peer"
        )
        .is_err(),
        "non-chief peer must not close board-trigger agent"
    );
    assert!(
        closable(
            &core,
            &agents,
            &waited,
            "@Gine",
            &other_path,
            "agent-chief-other",
        )
        .is_err(),
        "other project's chief must not close @Gine"
    );

    // Project @Chief still cannot close a regular non-trigger person chat.
    assert!(
        closable(
            &core,
            &agents,
            &waited,
            "@PersonChat",
            &sikemux_path,
            "agent-chief-sikemux",
        )
        .is_err(),
        "non-trigger person chat must stay protected from @Chief close"
    );

    // Project @Chief cannot close @Gine if it has uncommitted changes.
    core.inbox().keep_work(
        "agent-gine",
        Work {
            changes: WorkAt::Uncommitted,
            head: None,
            head_at: None,
            project: sikemux_path.clone(),
            can_try: false,
            own: Vec::new(),
            shared: 0,
        },
    );
    let err = closable(
        &core,
        &agents,
        &waited,
        "@Gine",
        &sikemux_path,
        "agent-chief-sikemux",
    )
    .err()
    .expect("uncommitted work must block @Chief close");
    assert!(err.contains("uncommitted"), "unexpected reason: {err}");

    // Restore clean changes, then reopen the card and clear the ended turn -> refused.
    core.inbox().keep_work(
        "agent-gine",
        Work {
            changes: WorkAt::None,
            head: None,
            head_at: None,
            project: sikemux_path.clone(),
            can_try: false,
            own: Vec::new(),
            shared: 0,
        },
    );
    change_card(
        &core,
        &sikemux_path,
        &By::Agent("agent-gine".to_owned()),
        card_id,
        Changes {
            status: Some(CardStatus::Open),
            ..Changes::default()
        },
    )
    .unwrap();
    core.note_activity("agent-gine", Activity::Started);
    let err = closable(
        &core,
        &agents,
        &waited,
        "@Gine",
        &sikemux_path,
        "agent-chief-sikemux",
    )
    .err()
    .expect("in-progress board-trigger agent must block @Chief close");
    assert!(
        err.contains("working") || err.contains("finished"),
        "unexpected reason: {err}"
    );

    // Mark done again, then view @Gine on screen -> refused until person looks away.
    change_card(
        &core,
        &sikemux_path,
        &By::Agent("agent-gine".to_owned()),
        card_id,
        Changes {
            status: Some(CardStatus::Done),
            ..Changes::default()
        },
    )
    .unwrap();
    core.inbox().ended("agent-gine", None, None);
    core.seen().show(1, ["agent-gine".to_owned()], true);
    let err = closable(
        &core,
        &agents,
        &waited,
        "@Gine",
        &sikemux_path,
        "agent-chief-sikemux",
    )
    .err()
    .expect("agent currently on screen must block @Chief close");
    assert!(err.contains("on screen"), "unexpected reason: {err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_board_prompts_do_not_trip_person_recent_guard_for_chief() {
    use crate::server::board::{
        add_card, change_card, claim_card, Adding, By, CardStatus, Changes,
    };
    use crate::server::chat::{ChatCommand, Origin as ChatOrigin, Steered, Whose};
    use crate::server::chat_state::ChatParts;
    use crate::server::names::Adopted;
    use crate::server::turn_state::Work;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_view::turn::WorkAt;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};
    use std::collections::HashSet;

    let data = tempfile::tempdir().unwrap();
    let repo_dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo_dir.path().to_owned()))
        .await
        .unwrap();
    let project_path = project.path.to_string_lossy().into_owned();

    let put_agent = |id: &str, name: &str| {
        let draft: serde_json::Map<String, serde_json::Value> = serde_json::from_value(json!({
            "id": id,
            "provider": "claude",
            "project": project.id,
            "cwd": project.path,
            "title": name,
            "permissionMode": "bypass",
        }))
        .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
        core.names().adopt(
            Adopted {
                agent_id: id,
                name,
                project: project_path.clone(),
                parent: None,
                provider: "claude",
                reports: false,
                task: None,
            },
            HashSet::new(),
        );
    };

    put_agent("agent-chief", "Chief");
    core.workspaces()
        .set_chief(&project.id, "agent-chief", 1)
        .unwrap();
    put_agent("agent-erza", "Erza");

    let launch = ChatLaunch {
        agent_id: "agent-erza".into(),
        provider: "claude".into(),
        cwd: project.path.clone(),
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
    let mut inserted = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    inserted.chat.mark_ready(ChatStart {
        session_id: "ses-erza".into(),
        capabilities: serde_json::Value::Null,
        setup: serde_json::Value::Null,
    });
    tokio::spawn(async move {
        while let Some(cmd) = inserted.queue.recv().await {
            if let ChatCommand::Steer { reply, .. } = cmd {
                let _ = reply.send(Ok(Steered::Injected));
            }
        }
    });

    // Exercise the exact prompt + steer paths used by board/webhook handoff (`Whose::NOT_PERSON`).
    crate::server::chat::prompt(
        &core,
        "agent-erza",
        None,
        "pr-fan: GitHub pull request event".into(),
        Vec::new(),
        Vec::new(),
        Whose::NOT_PERSON,
    )
    .unwrap();
    crate::server::chat::steer(
        &core,
        "agent-erza",
        "Webhook update".into(),
        Vec::new(),
        Vec::new(),
        Whose::NOT_PERSON,
        false,
    )
    .await
    .unwrap();
    assert!(
        core.seen().person_at("agent-erza").is_none(),
        "non-person webhook/board prompt and steer must never stamp seen().person_at"
    );

    let (card_id, _) = add_card(
        &core,
        &project_path,
        &By::Person,
        Adding {
            title: "pr-fan: GitHub pull request event".to_owned(),
            trigger: Some(8820),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    claim_card(&core, &project_path, "agent-erza", card_id).unwrap();
    change_card(
        &core,
        &project_path,
        &By::Agent("agent-erza".to_owned()),
        card_id,
        Changes {
            status: Some(CardStatus::Done),
            ..Changes::default()
        },
    )
    .unwrap();
    core.inbox().ended("agent-erza", None, None);
    core.inbox().keep_work(
        "agent-erza",
        Work {
            changes: WorkAt::None,
            head: None,
            head_at: None,
            project: project_path.clone(),
            can_try: false,
            own: Vec::new(),
            shared: 0,
        },
    );

    let agents = listed(&core);
    let waited = HashMap::new();
    let ok = closable(
        &core,
        &agents,
        &waited,
        "@Erza",
        &project_path,
        "agent-chief",
    )
    .expect("@Chief must be allowed to close idle webhook agent never written to by the person");
    assert_eq!(ok.agent_id, "agent-erza");

    // An open ask filed by @Erza must block @Chief close.
    core.harness().questions.hold(json!({
        "id": "q-erza",
        "agentId": "agent-erza",
        "name": "Erza",
        "cli": "claude",
        "project": project_path,
        "asked": "Should I merge this?",
        "text": "Should I merge this?",
        "choices": [],
        "blocked": false,
        "secret": false,
        "kind": "choice",
        "at": 100,
        "stage": { "stage": "person", "lead": null }
    }));
    let err = closable(
        &core,
        &agents,
        &waited,
        "@Erza",
        &project_path,
        "agent-chief",
    )
    .err()
    .expect("open ask must block @Chief close");
    assert!(err.contains("open request"), "unexpected reason: {err}");
    core.harness().questions.clear_for("agent-erza");

    // Once the person genuinely writes to @Erza, the recent-person guard MUST trip.
    crate::server::chat::prompt(
        &core,
        "agent-erza",
        None,
        "Actually check one more file".into(),
        Vec::new(),
        Vec::new(),
        Whose::PERSON,
    )
    .unwrap();
    assert!(core.seen().person_at("agent-erza").is_some());
    let err = closable(
        &core,
        &agents,
        &waited,
        "@Erza",
        &project_path,
        "agent-chief",
    )
    .err()
    .expect("genuine person prompt must trip recent-person guard");
    assert!(
        err.contains("written to by the person recently"),
        "unexpected reason: {err}"
    );
}
