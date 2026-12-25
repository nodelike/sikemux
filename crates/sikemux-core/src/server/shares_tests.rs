use super::*;
use crate::accounts::protocol::SharedProject;

fn registry(orgs: &[(&str, &[(&str, &str)])]) -> ShareRegistry {
    ShareRegistry {
        orgs: (orgs.iter())
            .map(|(org, mine)| OrgShareList {
                org: (*org).into(),
                members: Vec::new(),
                shares: Vec::new(),
                mine: (mine.iter())
                    .map(|(project, host)| SharedProject {
                        project: (*project).into(),
                        member: "member".into(),
                        host: (*host).into(),
                    })
                    .collect(),
                allowed_repos: None,
                pending_repo_requests: None,
            })
            .collect(),
    }
}

fn held(project: &str, org: Option<&str>, chief_here: bool) -> Held {
    Held {
        project: project.into(),
        org: org.map(Into::into),
        chief_here,
    }
}

#[test]
fn a_rename_seen_first_off_the_home_leaves_the_home_its_share() {
    let registry = registry(&[("org", &[("old", "home")])]);
    let copy = Takeover {
        home: false,
        chief_here: true,
        linked: vec!["home".to_owned()],
    };
    assert_eq!(takes_before_rename("old", &copy, &registry, "copy"), []);
}

#[test]
fn unshare_reaches_the_old_name_of_a_rename_yet_to_move() {
    let registry = registry(&[("org", &[("old", "other")])]);
    let keys = ["new".to_owned(), "old".to_owned()];
    assert_eq!(
        removals(&registry, &keys, ["org".to_owned()]),
        [ShareRemoval {
            org: "org".into(),
            project: "old".into()
        }]
    );
}

#[test]
fn a_project_renamed_twice_moves_from_its_first_name() {
    let mut pending = vec![("a".to_owned(), "b".to_owned())];
    chain(&mut pending, &[("b".to_owned(), "c".to_owned())]);
    assert_eq!(
        pending,
        [
            ("a".to_owned(), "c".to_owned()),
            ("b".to_owned(), "c".to_owned())
        ]
    );
}

#[test]
fn a_share_whose_project_is_still_moving_does_not_end() {
    let registry = registry(&[("org", &[("old", "host")])]);
    let held = [held("new", Some("org"), true)];
    let renaming = [("old".to_owned(), "new".to_owned())];
    assert_eq!(plan(&held, &registry, "host", &[], &renaming), []);
}

#[test]
fn a_late_board_from_a_departed_home_does_not_undo_a_newer_share() {
    let registry = registry(&[("x", &[]), ("y", &[("project", "here")])]);
    let held = [held("project", Some("x"), true)];
    assert_eq!(
        plan(&held, &registry, "here", &["away".to_owned()], &[]),
        [Step::Setting {
            project: "project".into(),
            was: Some("x".into()),
            now: Some("y".into()),
        }]
    );
}

#[test]
fn a_new_home_takes_the_share_a_departing_home_never_sent() {
    let registry = registry(&[("x", &[("project", "away")])]);
    let held = [held("project", None, true)];
    assert_eq!(
        plan(&held, &registry, "here", &["away".to_owned()], &[]),
        [
            Step::Move(ShareMove {
                org: "x".into(),
                project: "project".into(),
                host: "here".into(),
            }),
            Step::Setting {
                project: "project".into(),
                was: None,
                now: Some("x".into()),
            },
        ]
    );
}

#[test]
fn a_share_with_an_org_the_registry_leaves_out_never_ends() {
    let registry = registry(&[("paid", &[])]);
    let held = [held("project", Some("unpaid"), true)];
    assert_eq!(plan(&held, &registry, "here", &[], &[]), []);
}

#[test]
fn unshare_reaches_an_unpaid_org_another_host_registered_in() {
    let registry = registry(&[("paid", &[])]);
    let keys = ["project".to_owned()];
    let orgs = ["paid".to_owned(), "unpaid".to_owned()];
    assert_eq!(
        removals(&registry, &keys, orgs),
        [ShareRemoval {
            org: "unpaid".into(),
            project: "project".into()
        }]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn mixed_polyrepo_with_allowed_and_remoteless_children_remains_connectable() {
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;
    use sikemux_view::device::{AccountInfo, OrgRole};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let parent = dir.path().join("shop");
    let single = dir.path().join("terraform");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(parent.join("shop-web")).unwrap();
    std::fs::create_dir_all(parent.join("video-lab")).unwrap();
    std::fs::create_dir_all(&single).unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let acme = AccountOrg {
        id: "org-acme".into(),
        name: "Acme".into(),
        role: OrgRole::Member,
        active: true,
        preview: false,
        hidden: false,
        logo: None,
    };
    core.account().stand_in(AccountInfo {
        name: Some("Sam".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
        orgs: vec![acme.clone()],
    });

    let poly = crate::server::workspace::add_project(&core, AddProjectParams::at(parent))
        .await
        .unwrap();
    let single_proj = crate::server::workspace::add_project(&core, AddProjectParams::at(single))
        .await
        .unwrap();

    let (_, single_changed) = set_identities(
        &core,
        &[(
            single_proj.path.clone(),
            Some(ProjectIdentities::Single(
                "bitbucket.org/acme/terraform".into(),
            )),
        )],
    );
    assert!(single_changed);

    let poly_identities = ProjectIdentities::Children(vec![
        ChildRepo {
            name: "shop-web".into(),
            rel_path: "shop-web".into(),
            identity: "bitbucket.org/acme/shop-web".into(),
        },
        ChildRepo {
            name: "video-lab".into(),
            rel_path: "video-lab".into(),
            identity: "deadbeef0123456789abcdef0123456789abcdef".into(),
        },
    ]);
    let (_, poly_changed) =
        set_identities(&core, &[(poly.path.clone(), Some(poly_identities.clone()))]);
    assert!(poly_changed);

    let registry = ShareRegistry {
        orgs: vec![OrgShareList {
            org: "org-acme".into(),
            members: Vec::new(),
            shares: Vec::new(),
            mine: Vec::new(),
            allowed_repos: Some(vec![OrgRepoRule {
                id: "rule-1".into(),
                kind: OrgRepoRuleKind::GitOrg,
                host: "bitbucket.org".into(),
                owner: "acme".into(),
                repo: None,
                created_at: "2026-12-07T00:00:00Z".into(),
            }]),
            pending_repo_requests: None,
        }],
    };

    let shown = vec![acme];
    let detection = DetectionContext::build(&core, Some(&registry), &shown);
    let (status, blocked) = detection.project_allow_status("org-acme", Some(&poly_identities));
    assert_eq!(status, RepoAllowStatus::Allowed);
    assert!(blocked.is_empty());

    let folder = poly.path.to_string_lossy().into_owned();
    let suggestions = detection.suggestions_for_project(
        &core,
        &shown,
        &folder,
        "shop",
        Some(&poly_identities),
        None,
    );
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].name, "shop-web");
    assert_eq!(suggestions[0].child_rel.as_deref(), Some("shop-web"));
}

struct MockSharesServer {
    orgs: crate::accounts::protocol::OrgMemberships,
    registry: ShareRegistry,
    registrations: Vec<ShareRegistration>,
    removals: Vec<ShareRemoval>,
}

impl MockSharesServer {
    fn new(orgs: &[AccountOrg], registry: ShareRegistry) -> Self {
        use crate::accounts::protocol::{
            OrgMembership, OrgMemberships, OrgPlan, OrgPolicy, OrgRole, OrgRuleAdding,
        };
        let memberships = orgs
            .iter()
            .map(|org| OrgMembership {
                id: org.id.clone(),
                name: org.name.clone(),
                role: OrgRole::Owner,
                plan: if org.active {
                    OrgPlan::Active
                } else {
                    OrgPlan::Lapsed
                },
                policy: OrgPolicy {
                    rule_adding: OrgRuleAdding::EveryMember,
                    asking: true,
                    daily_questions: 30,
                },
                preview: None,
                hidden: org.hidden.then_some(true),
                logo: None,
            })
            .collect();
        Self {
            orgs: OrgMemberships { orgs: memberships },
            registry,
            registrations: Vec::new(),
            removals: Vec::new(),
        }
    }
}

async fn spawn_mock_shares_server(state: Arc<Mutex<MockSharesServer>>) -> String {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let state = state.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut first = String::new();
                if stream.read_line(&mut first).await.unwrap_or(0) == 0 {
                    return;
                }
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let lower = line.trim().to_ascii_lowercase();
                    if lower.is_empty() {
                        break;
                    }
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                if length > 0 {
                    let _ = stream.read_exact(&mut body).await;
                }
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                let (status, answer) = {
                    let mut s = state.locked();
                    match (method, path) {
                        ("GET", "/v1/account/orgs") => {
                            (200, serde_json::to_string(&s.orgs).unwrap())
                        }
                        ("GET", "/v1/account/shares") => {
                            (200, serde_json::to_string(&s.registry).unwrap())
                        }
                        ("PUT", "/v1/account/shares") => {
                            let reg: ShareRegistration = serde_json::from_slice(&body).unwrap();
                            s.registrations.push(reg.clone());
                            if let Some(list) =
                                s.registry.orgs.iter_mut().find(|l| l.org == reg.org)
                            {
                                list.mine.retain(|m| m.project != reg.project);
                                list.mine.push(SharedProject {
                                    project: reg.project,
                                    member: "me".into(),
                                    host: reg.host,
                                });
                            }
                            (204, String::new())
                        }
                        ("POST", "/v1/account/shares/remove") => {
                            let rem: ShareRemoval = serde_json::from_slice(&body).unwrap();
                            s.removals.push(rem.clone());
                            if let Some(list) =
                                s.registry.orgs.iter_mut().find(|l| l.org == rem.org)
                            {
                                list.mine.retain(|m| m.project != rem.project);
                            }
                            (204, String::new())
                        }
                        _ => (404, "{}".to_owned()),
                    }
                };
                let reply = format!(
                    "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    base
}

fn org_rule(id: &str, host: &str, owner: &str, repo: Option<&str>) -> OrgRepoRule {
    OrgRepoRule {
        id: id.into(),
        kind: if repo.is_some() {
            OrgRepoRuleKind::Repo
        } else {
            OrgRepoRuleKind::GitOrg
        },
        host: host.into(),
        owner: owner.into(),
        repo: repo.map(Into::into),
        created_at: "2026-12-08T00:00:00Z".into(),
    }
}

fn account_org(id: &str, name: &str, active: bool, hidden: bool) -> AccountOrg {
    AccountOrg {
        id: id.into(),
        name: name.into(),
        role: sikemux_view::device::OrgRole::Owner,
        active,
        preview: false,
        hidden,
        logo: None,
    }
}

async fn signed_in_core_with_orgs(dir: &Path, base: &str) -> Arc<Core> {
    use crate::server::ServerCore;
    let core = Core::new(Default::default(), Some(dir)).unwrap();
    core.remote().stand_in(
        iroh::SecretKey::generate(),
        Some("user_kishore"),
        Vec::new(),
    );
    core.remote().set_accounts_api(base);
    crate::server::account::refresh_orgs(&core).await;
    core
}

fn init_git_repo(path: &Path, remote: Option<&str>) {
    std::fs::create_dir_all(path).unwrap();
    let status = sikemux_process::user_environment::command("git")
        .args(["init", "-q"])
        .current_dir(path)
        .status()
        .unwrap();
    assert!(status.success());
    if let Some(url) = remote {
        let status = sikemux_process::user_environment::command("git")
            .args(["remote", "add", "origin", url])
            .current_dir(path)
            .status()
            .unwrap();
        assert!(status.success());
    } else {
        let status = sikemux_process::user_environment::command("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-q",
                "-m",
                "init",
            ])
            .current_dir(path)
            .status()
            .unwrap();
        assert!(status.success());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_connects_single_and_polyrepo_children_matching_org_allowed_repos() {
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let single_dir = dir.path().join("analytics-service");
    let poly_dir = dir.path().join("acme-poly");
    std::fs::create_dir_all(&data).unwrap();
    init_git_repo(
        &single_dir,
        Some("git@bitbucket.org:acme/analytics-service.git"),
    );
    init_git_repo(
        &poly_dir.join("shop-web"),
        Some("git@bitbucket.org:acme/shop-web.git"),
    );
    init_git_repo(&poly_dir.join("video-lab"), None);

    let acme = account_org("org-acme", "Acme", true, false);
    let initial_registry = ShareRegistry {
        orgs: vec![OrgShareList {
            org: "org-acme".into(),
            members: Vec::new(),
            shares: Vec::new(),
            mine: Vec::new(),
            allowed_repos: Some(vec![org_rule("rule-1", "bitbucket.org", "acme", None)]),
            pending_repo_requests: None,
        }],
    };
    let server_state = Arc::new(Mutex::new(MockSharesServer::new(
        std::slice::from_ref(&acme),
        initial_registry.clone(),
    )));
    let base = spawn_mock_shares_server(server_state.clone()).await;
    let core = signed_in_core_with_orgs(&data, &base).await;

    let single_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(single_dir))
            .await
            .unwrap();
    let poly_proj = crate::server::workspace::add_project(&core, AddProjectParams::at(poly_dir))
        .await
        .unwrap();

    let single_identity =
        sikemux_git::remote::normalized_remote("git@bitbucket.org:acme/analytics-service.git");
    assert_eq!(single_identity, "bitbucket.org/acme/analytics-service");

    set_identities(
        &core,
        &[
            (
                single_proj.path.clone(),
                Some(ProjectIdentities::Single(single_identity.clone())),
            ),
            (
                poly_proj.path.clone(),
                Some(ProjectIdentities::Children(vec![
                    ChildRepo {
                        name: "shop-web".into(),
                        rel_path: "shop-web".into(),
                        identity: "bitbucket.org/acme/shop-web".into(),
                    },
                    ChildRepo {
                        name: "video-lab".into(),
                        rel_path: "video-lab".into(),
                        identity: "deadbeef0123456789abcdef0123456789abcdef".into(),
                    },
                ])),
            ),
        ],
    );

    let single_folder = single_proj.path.to_string_lossy().into_owned();
    let poly_folder = poly_proj.path.to_string_lossy().into_owned();
    assert_eq!(shared_with(&core, &single_folder), None);
    assert_eq!(shared_with(&core, &poly_folder), None);

    // Zero prior opt-in: reconcile auto-connects both the single repo and matching polyrepo child.
    reconcile(&core, initial_registry).await;

    assert_eq!(
        shared_with(&core, &single_folder).as_deref(),
        Some("org-acme")
    );
    assert_eq!(
        shared_with(&core, &poly_folder).as_deref(),
        Some("org-acme")
    );
    assert_eq!(
        board::shared_children(&core, &poly_folder),
        Some(vec!["shop-web".to_owned()])
    );

    let regs = &server_state.locked().registrations;
    assert_eq!(regs.len(), 2);
    assert!(regs.iter().any(|r| r.project == key(&single_identity)));
    assert!(regs
        .iter()
        .any(|r| r.project == key("bitbucket.org/acme/shop-web")));
}

#[tokio::test(flavor = "multi_thread")]
async fn explicit_disconnect_and_child_uncheck_opt_out_until_reconnected() {
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let single_dir = dir.path().join("analytics-service");
    let poly_dir = dir.path().join("backend");
    std::fs::create_dir_all(&data).unwrap();
    init_git_repo(
        &single_dir,
        Some("git@bitbucket.org:acme/analytics-service.git"),
    );
    init_git_repo(
        &poly_dir.join("api-gateway"),
        Some("git@bitbucket.org:acme/api-gateway.git"),
    );
    init_git_repo(
        &poly_dir.join("cart-service"),
        Some("git@bitbucket.org:acme/cart-service.git"),
    );

    let acme = account_org("org-acme", "Acme", true, false);
    let initial_registry = ShareRegistry {
        orgs: vec![OrgShareList {
            org: "org-acme".into(),
            members: Vec::new(),
            shares: Vec::new(),
            mine: Vec::new(),
            allowed_repos: Some(vec![org_rule("rule-1", "bitbucket.org", "acme", None)]),
            pending_repo_requests: None,
        }],
    };
    let server_state = Arc::new(Mutex::new(MockSharesServer::new(
        std::slice::from_ref(&acme),
        initial_registry.clone(),
    )));
    let base = spawn_mock_shares_server(server_state.clone()).await;
    let core = signed_in_core_with_orgs(&data, &base).await;

    let single_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(single_dir))
            .await
            .unwrap();
    let poly_proj = crate::server::workspace::add_project(&core, AddProjectParams::at(poly_dir))
        .await
        .unwrap();

    set_identities(
        &core,
        &[
            (
                single_proj.path.clone(),
                Some(ProjectIdentities::Single(
                    "bitbucket.org/acme/analytics-service".into(),
                )),
            ),
            (
                poly_proj.path.clone(),
                Some(ProjectIdentities::Children(vec![
                    ChildRepo {
                        name: "api-gateway".into(),
                        rel_path: "api-gateway".into(),
                        identity: "bitbucket.org/acme/api-gateway".into(),
                    },
                    ChildRepo {
                        name: "cart-service".into(),
                        rel_path: "cart-service".into(),
                        identity: "bitbucket.org/acme/cart-service".into(),
                    },
                ])),
            ),
        ],
    );

    let single_folder = single_proj.path.to_string_lossy().into_owned();
    let poly_folder = poly_proj.path.to_string_lossy().into_owned();

    // First reconcile auto-connects everything matching bitbucket.org/acme.
    reconcile(&core, initial_registry).await;
    assert_eq!(
        shared_with(&core, &single_folder).as_deref(),
        Some("org-acme")
    );
    assert_eq!(
        board::shared_children(&core, &poly_folder),
        Some(vec!["api-gateway".to_owned(), "cart-service".to_owned()])
    );

    // User explicitly disconnects analytics-service and unchecks cart-service in the polyrepo.
    unshare(
        &core,
        sikemux_calls::board::BoardParams {
            project: single_folder.clone(),
        },
    )
    .await
    .unwrap();
    share(
        &core,
        sikemux_calls::board::ShareProjectParams {
            project: poly_folder.clone(),
            org: "org-acme".into(),
            children: Some(vec!["api-gateway".to_owned()]),
        },
    )
    .await
    .unwrap();

    assert_eq!(shared_with(&core, &single_folder), None);
    assert_eq!(
        board::shared_children(&core, &poly_folder),
        Some(vec!["api-gateway".to_owned()])
    );

    // Subsequent reconcile must NOT fight the user and re-connect either opted-out repo.
    let latest = server_state.locked().registry.clone();
    reconcile(&core, latest).await;
    assert_eq!(shared_with(&core, &single_folder), None);
    assert_eq!(
        board::shared_children(&core, &poly_folder),
        Some(vec!["api-gateway".to_owned()])
    );

    // Manual reconnect clears the opt-out.
    share(
        &core,
        sikemux_calls::board::ShareProjectParams {
            project: single_folder.clone(),
            org: "org-acme".into(),
            children: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        shared_with(&core, &single_folder).as_deref(),
        Some("org-acme")
    );
    assert!(!core.peer().shares.opt_out_snapshot().contains(&(
        "org-acme".to_owned(),
        key("bitbucket.org/acme/analytics-service"),
    )));
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_connect_skips_ambiguous_multi_org_existing_org_and_inactive_or_hidden_orgs() {
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let ambiguous_dir = dir.path().join("shared-lib");
    let existing_dir = dir.path().join("owned-by-beta");
    let inactive_dir = dir.path().join("inactive-repo");
    let hidden_dir = dir.path().join("hidden-repo");
    std::fs::create_dir_all(&data).unwrap();
    init_git_repo(
        &ambiguous_dir,
        Some("git@github.com:overlap/shared-lib.git"),
    );
    init_git_repo(
        &existing_dir,
        Some("git@bitbucket.org:acme/owned-by-beta.git"),
    );
    init_git_repo(&inactive_dir, Some("git@github.com:inactive-org/repo.git"));
    init_git_repo(&hidden_dir, Some("git@github.com:hidden-org/repo.git"));

    let org_a = account_org("org-a", "Alpha", true, false);
    let org_b = account_org("org-b", "Beta", true, false);
    let org_inactive = account_org("org-inactive", "PausedOrg", false, false);
    let org_hidden = account_org("org-hidden", "HiddenOrg", true, true);

    let existing_identity = "bitbucket.org/acme/owned-by-beta";
    let initial_registry = ShareRegistry {
        orgs: vec![
            OrgShareList {
                org: "org-a".into(),
                members: Vec::new(),
                shares: Vec::new(),
                mine: Vec::new(),
                allowed_repos: Some(vec![
                    org_rule("r-a1", "github.com", "overlap", None),
                    org_rule("r-a2", "bitbucket.org", "acme", None),
                ]),
                pending_repo_requests: None,
            },
            OrgShareList {
                org: "org-b".into(),
                members: Vec::new(),
                shares: Vec::new(),
                mine: vec![SharedProject {
                    project: key(existing_identity),
                    member: "me".into(),
                    host: "other-host".into(),
                }],
                allowed_repos: Some(vec![org_rule("r-b1", "github.com", "overlap", None)]),
                pending_repo_requests: None,
            },
            OrgShareList {
                org: "org-inactive".into(),
                members: Vec::new(),
                shares: Vec::new(),
                mine: Vec::new(),
                allowed_repos: Some(vec![org_rule("r-i1", "github.com", "inactive-org", None)]),
                pending_repo_requests: None,
            },
            OrgShareList {
                org: "org-hidden".into(),
                members: Vec::new(),
                shares: Vec::new(),
                mine: Vec::new(),
                allowed_repos: Some(vec![org_rule("r-h1", "github.com", "hidden-org", None)]),
                pending_repo_requests: None,
            },
        ],
    };
    let server_state = Arc::new(Mutex::new(MockSharesServer::new(
        &[org_a.clone(), org_b.clone(), org_inactive, org_hidden],
        initial_registry.clone(),
    )));
    let base = spawn_mock_shares_server(server_state.clone()).await;
    let core = signed_in_core_with_orgs(&data, &base).await;

    let ambiguous_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(ambiguous_dir))
            .await
            .unwrap();
    let existing_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(existing_dir))
            .await
            .unwrap();
    let inactive_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(inactive_dir))
            .await
            .unwrap();
    let hidden_proj =
        crate::server::workspace::add_project(&core, AddProjectParams::at(hidden_dir))
            .await
            .unwrap();

    set_identities(
        &core,
        &[
            (
                ambiguous_proj.path.clone(),
                Some(ProjectIdentities::Single(
                    "github.com/overlap/shared-lib".into(),
                )),
            ),
            (
                existing_proj.path.clone(),
                Some(ProjectIdentities::Single(existing_identity.into())),
            ),
            (
                inactive_proj.path.clone(),
                Some(ProjectIdentities::Single(
                    "github.com/inactive-org/repo".into(),
                )),
            ),
            (
                hidden_proj.path.clone(),
                Some(ProjectIdentities::Single(
                    "github.com/hidden-org/repo".into(),
                )),
            ),
        ],
    );

    let existing_folder = existing_proj.path.to_string_lossy().into_owned();
    board::person_share(&core, existing_folder.clone(), Some("org-b".into()))
        .await
        .unwrap();

    let auto_connected = auto_connect_inner(&core, &initial_registry).await;
    assert!(!auto_connected);
    assert!(server_state.locked().registrations.is_empty());

    let ambiguous_folder = ambiguous_proj.path.to_string_lossy().into_owned();
    let inactive_folder = inactive_proj.path.to_string_lossy().into_owned();
    let hidden_folder = hidden_proj.path.to_string_lossy().into_owned();

    assert_eq!(shared_with(&core, &ambiguous_folder), None);
    assert_eq!(
        shared_with(&core, &existing_folder).as_deref(),
        Some("org-b")
    );
    assert_eq!(shared_with(&core, &inactive_folder), None);
    assert_eq!(shared_with(&core, &hidden_folder), None);

    // The ambiguous repo remains surfaced as a suggestion for both matching orgs.
    let shown = vec![org_a, org_b];
    let detection = DetectionContext::build(&core, Some(&initial_registry), &shown);
    let suggestions = detection.suggestions_for_project(
        &core,
        &shown,
        &ambiguous_folder,
        "shared-lib",
        Some(&ProjectIdentities::Single(
            "github.com/overlap/shared-lib".into(),
        )),
        None,
    );
    let orgs_suggested: BTreeSet<String> = suggestions.into_iter().map(|s| s.org).collect();
    assert_eq!(
        orgs_suggested,
        BTreeSet::from(["org-a".to_owned(), "org-b".to_owned()])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn reaction_gifs_disabled_by_default_in_org_projects_and_overridable_in_settings() {
    use crate::server::chat::{Chat, ChatEventKind};
    use crate::server::preferences;
    use crate::server::workspace::{
        add_project, set_spaces, update_project, AddProjectParams, AddProjectParamsExt,
        SpacesParams, UpdateProjectParams,
    };
    use crate::server::ServerCore;
    use serde_json::json;
    use sikemux_view::prefs::{PreferenceChange, ReactionGifs};
    use sikemux_view::workspace::SpaceInfo;
    use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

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
                    id: "space-acme".into(),
                    name: "Acme".into(),
                    icon: "briefcase".into(),
                    browser_profile: None,
                    org_id: Some("org-acme".into()),
                    chief: Some("agent-acme-chief".into()),
                    overlap_spaces: Vec::new(),
                },
            ],
        },
    )
    .unwrap();

    let root = tempfile::tempdir().unwrap();
    let personal_dir = root.path().join("personal-app");
    let org_dir = root.path().join("acme-app");
    let shared_dir = root.path().join("shared-lib");
    let anywhere_dir = root.path().join("scratch");
    for dir in [&personal_dir, &org_dir, &shared_dir, &anywhere_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let personal = add_project(&core, AddProjectParams::at(personal_dir.clone()))
        .await
        .unwrap();
    let org_proj = add_project(&core, AddProjectParams::at(org_dir.clone()))
        .await
        .unwrap();
    let shared = add_project(&core, AddProjectParams::at(shared_dir.clone()))
        .await
        .unwrap();

    update_project(
        &core,
        UpdateProjectParams::space(personal.id.clone(), Some("space-personal".into())),
    )
    .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(org_proj.id.clone(), Some("space-acme".into())),
    )
    .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(shared.id.clone(), Some("space-personal".into())),
    )
    .unwrap();
    board::person_share(
        &core,
        shared.path.to_string_lossy().into_owned(),
        Some("org-acme".into()),
    )
    .await
    .unwrap();

    // Default preference is PersonalOnly: OFF in org projects/spaces/chiefs, ON in personal.
    assert_eq!(
        core.preferences().get().reaction_gifs,
        ReactionGifs::PersonalOnly
    );
    assert!(gifs_enabled(&core, "agent-personal", &personal_dir));
    assert!(!gifs_enabled(&core, "agent-org", &org_dir));
    assert!(!gifs_enabled(&core, "agent-acme-chief", &anywhere_dir));
    assert!(!gifs_enabled(&core, "agent-shared", &shared_dir));

    let make_chat = |agent_id: &str, cwd: &Path| {
        let launch = ChatLaunch {
            agent_id: agent_id.into(),
            provider: "claude".into(),
            program: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            cwd: cwd.to_path_buf(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            permission_mode: PermissionMode::Auto,
            resume_id: None,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let (chat, _rx) = Chat::for_core_test(Arc::downgrade(&core), launch, false);
        chat
    };

    let emit_chunk = |chat: &Chat, text: &str| {
        chat.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "s",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": text }
                }
            }),
        );
    };

    // Org project suppresses [gif: ...] cleanly with zero raw tag leak and zero Gif events.
    let org_chat = make_chat("agent-org", &org_dir);
    assert!(!org_chat.gifs_enabled());
    emit_chunk(&org_chat, "Deployed! [gif: celebration] All green.");
    emit_chunk(&org_chat, " [gi");
    emit_chunk(&org_chat, "f: thumbs up]");
    let org_text = org_chat.feed.folded_text();
    assert_eq!(org_text, "Deployed! All green.");
    assert!(!org_text.contains("[gif:"));
    assert_eq!(org_chat.feed.gif_event_count(), 0);

    // Personal project keeps [gif: ...] enabled unchanged.
    let personal_chat = make_chat("agent-personal", &personal_dir);
    assert!(personal_chat.gifs_enabled());
    emit_chunk(&personal_chat, "Deployed! [gif: celebration]");
    assert_eq!(personal_chat.feed.gif_event_count(), 1);

    // User Settings override: Always enables GIFs in org projects too.
    preferences::set(&core, PreferenceChange::ReactionGifs(ReactionGifs::Always)).unwrap();
    assert!(gifs_enabled(&core, "agent-personal", &personal_dir));
    assert!(gifs_enabled(&core, "agent-org", &org_dir));
    assert!(gifs_enabled(&core, "agent-acme-chief", &anywhere_dir));
    assert!(gifs_enabled(&core, "agent-shared", &shared_dir));
    assert!(org_chat.gifs_enabled());
    emit_chunk(&org_chat, "Back on! [gif: wave]");
    assert_eq!(org_chat.feed.gif_event_count(), 1);

    // User Settings override: Off disables GIFs everywhere including personal projects.
    preferences::set(&core, PreferenceChange::ReactionGifs(ReactionGifs::Off)).unwrap();
    assert!(!gifs_enabled(&core, "agent-personal", &personal_dir));
    assert!(!gifs_enabled(&core, "agent-org", &org_dir));
}

#[tokio::test(flavor = "multi_thread")]
async fn org_project_uses_orgproj_share_key_preserves_identity_and_purges_plaintext_on_revocation()
{
    use crate::server::ServerCore;
    use sikemux_calls::org_catalog::{GitPermission, ProjectAccessSource, ProjectRole};
    use sikemux_view::org_catalog::{OrgProjectLink, OrgSyncState};
    use sikemux_view::workspace::{org_project_identity, ProjectInfo};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let core = Core::new(Default::default(), Some(&data)).unwrap();

    // 0-repo managed org project under data_dir/projects/<id>.
    let managed = core.workspaces().project_dir("proj-launch");
    std::fs::create_dir_all(&managed).unwrap();
    let stable_id = org_project_identity("org-acme", "op-launch");
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            projects.push(ProjectInfo {
                id: "proj-launch".into(),
                name: "Launch Ops".into(),
                path: managed.clone(),
                identity: Some(stable_id.clone()),
                org_project: Some(OrgProjectLink {
                    org_id: "org-acme".into(),
                    org_project_id: "op-launch".into(),
                    slug: "launch-ops".into(),
                    role: ProjectRole::Contributor,
                    can_write: true,
                    can_manage: false,
                    can_approve_production: false,
                    git_permission: GitPermission::Write,
                    org_sync_state: OrgSyncState::Active,
                    execution_policy: None,
                    access_source: Some(ProjectAccessSource::Direct),
                    via_break_glass: false,
                    vault_epoch: Some(1),
                    last_synced_at: Some(100),
                }),
                ..ProjectInfo::default()
            });
            Ok(())
        })
        .unwrap();

    // Even with 0 repos, opted_in_identities emits the orgproj:<org>:<id> share target.
    let targets = opted_in_identities(&core, &managed);
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].identity, stable_id);
    assert_eq!(targets[0].key, key(&stable_id));

    // git::set_identities MUST NOT clobber orgproj:<org>:<id> back to a git remote identity.
    crate::server::git::set_identities(
        &core,
        vec![(
            managed.clone(),
            Some(ProjectIdentities::Single("github.com/acme/other".into())),
        )],
    );
    assert_eq!(
        core.workspaces()
            .project_info("proj-launch")
            .unwrap()
            .identity
            .as_deref(),
        Some(stable_id.as_str())
    );

    // Seed an org-vault plaintext store in memory + SQLite and verify purge_org_project_plaintext deletes both.
    let store_key = crate::server::memory::seed_org_store_for_test(&core, "org-acme", "op-launch");
    assert_eq!(
        crate::server::memory::has_org_store_for_test(&core, &store_key),
        (true, true)
    );
    crate::server::memory::purge_org_project_plaintext(&core, "org-acme", "op-launch");
    assert_eq!(
        crate::server::memory::has_org_store_for_test(&core, &store_key),
        (false, false),
        "revoked org project plaintext cache must be purged from memory and SQLite"
    );

    // Marking the org project Revoked stops outbound opted_in_identities immediately.
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == "proj-launch") {
                if let Some(link) = p.org_project.as_mut() {
                    link.org_sync_state = OrgSyncState::Revoked;
                }
            }
            Ok(())
        })
        .unwrap();
    assert!(opted_in_identities(&core, &managed).is_empty());
}
