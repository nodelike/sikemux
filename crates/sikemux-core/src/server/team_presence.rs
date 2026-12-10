//! Where each teammate of an org stands now, for the window's faces of the team.

use std::collections::{HashMap, HashSet};

use sikemux_view::calls::CallState;
use sikemux_view::task_list::TaskSection;
use sikemux_view::teammates::{
    OrgOnline, PresenceState, PresenceWork, TeamPresence, TeamPresenceParams, TeammatePresence,
    TeammateTrustState,
};
use sikemux_view::workspace::ProjectInfo;

use super::repo_state::RepoParts;
use super::{peer, shares, teammate_asks, Core};
use crate::server::workspace_state::WorkspaceParts;

pub(crate) fn team_presence(core: &Core, params: TeamPresenceParams) -> Option<TeamPresence> {
    let registry = peer::known_registry(core)?;
    let projects = core.workspaces().projects();
    let wanted = front_org(core, &params, &projects)?;
    let list = (registry.orgs.iter())
        .find(|list| list.org == wanted && !shares::hidden(core, &list.org))?;
    let org = list.org.clone();

    let online = peer::online_members(core);
    let mut work: HashMap<String, Vec<PresenceWork>> = HashMap::new();
    let mut waits_on: HashMap<String, String> = HashMap::new();
    let mut heard: HashMap<String, u64> = HashMap::new();
    for known in &projects {
        for info in peer::teammates_of(core, &known.path.to_string_lossy()) {
            if info.org_id != org {
                continue;
            }
            let member = info.person.member;
            if let Some(at) = info.last_heard {
                let latest = heard.entry(member.clone()).or_default();
                *latest = (*latest).max(at);
            }
            let rows = work.entry(member.clone()).or_default();
            for active in info.active {
                if !rows
                    .iter()
                    .any(|row| row.agent == active.agent && row.repo == active.repo)
                {
                    rows.push(PresenceWork {
                        agent: active.agent,
                        intent: active.intent,
                        repo: active.repo,
                    });
                }
            }
            if let Some(task) =
                (info.tasks.into_iter()).find(|task| task.section == TaskSection::ForYou)
            {
                waits_on.entry(member).or_insert(task.title);
            }
        }
    }

    let mut asking: HashMap<String, Option<String>> = (teammate_asks::all_teammates(core))
        .into_iter()
        .filter(|trust| {
            trust.org == org
                && trust.state == TeammateTrustState::Pending
                && trust.call_id.is_some()
        })
        .map(|trust| (trust.person.member, trust.first_question))
        .collect();
    let mut forwarded: HashMap<String, String> = HashMap::new();
    for call in core.person_calls().shown() {
        let Some(from) = call.from_person.filter(|_| call.state == CallState::Open) else {
            continue;
        };
        forwarded
            .entry(from.member)
            .or_insert_with(|| call.title.unwrap_or(call.question));
    }

    let mut seen = HashSet::new();
    let mut people: Vec<TeammatePresence> = (list.members.iter())
        .filter(|member| !member.you && seen.insert(member.id.clone()))
        .map(|member| {
            let id = &member.id;
            let p2p_online = online.contains(&(org.clone(), id.clone()));
            let reachable = p2p_online || member.online.unwrap_or(false);
            let (state, about) = if let Some(question) = asking.remove(id) {
                (PresenceState::Asking, question)
            } else if let Some(ask) = forwarded.remove(id) {
                (PresenceState::Waiting, Some(ask))
            } else if reachable {
                (PresenceState::Active, None)
            } else {
                (PresenceState::Away, None)
            };
            TeammatePresence {
                person: sikemux_view::teammates::Teammate {
                    member: id.clone(),
                    name: member.name.clone(),
                    picture: member.image_url.clone(),
                    you: false,
                },
                state,
                about: about.or_else(|| waits_on.remove(id)),
                work: if p2p_online {
                    work.remove(id).unwrap_or_default()
                } else {
                    Vec::new()
                },
                heard: heard.get(id).copied(),
            }
        })
        .collect();
    people.sort_by(|a, b| {
        (a.state.cmp(&b.state))
            .then_with(|| b.work.len().cmp(&a.work.len()))
            .then_with(|| {
                a.person
                    .name
                    .to_lowercase()
                    .cmp(&b.person.name.to_lowercase())
            })
    });
    Some(TeamPresence {
        org_name: shares::org_name(core, &org).unwrap_or_default(),
        org,
        people,
    })
}

/// The org whose people the window shows: the front project's, a workspace home's, else the
/// shown workspace's while no project is in front. A project no org shares shows none.
fn front_org(core: &Core, params: &TeamPresenceParams, projects: &[ProjectInfo]) -> Option<String> {
    let front = params.project.as_deref().and_then(|project| {
        (projects.iter())
            .find(|known| known.id == project || known.path.to_string_lossy() == project)
    });
    let org = match front {
        Some(known) => (known.space_home)
            .then(|| space_org(core, known.space.as_deref()))
            .flatten()
            .or_else(|| peer::connected_org(core, &known.path.to_string_lossy())),
        None => space_org(core, params.space.as_deref()),
    }?;
    shares::active(core, &org).then_some(org)
}

fn space_org(core: &Core, space: Option<&str>) -> Option<String> {
    core.workspaces().space_info(space?)?.org_id
}

/// How many of each org's people are online now, for the orgs this host shows.
pub(crate) fn online(core: &Core) -> Vec<OrgOnline> {
    let Some(registry) = peer::known_registry(core) else {
        return Vec::new();
    };
    let online = peer::online_members(core);
    (registry.orgs.iter())
        .filter(|list| !shares::hidden(core, &list.org) && shares::active(core, &list.org))
        .map(|list| {
            let mut seen = HashSet::new();
            let count = (list.members.iter())
                .filter(|member| !member.you && seen.insert(member.id.as_str()))
                .filter(|member| {
                    member.online.unwrap_or(false)
                        || online.contains(&(list.org.clone(), member.id.clone()))
                })
                .count();
            OrgOnline {
                org: list.org.clone(),
                online: count,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use sikemux_calls::workspace::SpacesParams;
    use sikemux_git::remote::ProjectIdentities;
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use sikemux_view::workspace::SpaceInfo;

    use super::*;
    use crate::accounts::protocol::{OrgShareList, ShareMember, ShareRegistry};
    use crate::server::parts::Parts;
    use crate::server::remote_state::RemoteParts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::{board, workspace, ServerCore};

    fn org(id: &str, name: &str) -> AccountOrg {
        AccountOrg {
            id: id.into(),
            name: name.into(),
            role: OrgRole::User,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }
    }

    fn members(org: &str, teammate: &str) -> OrgShareList {
        OrgShareList {
            org: org.into(),
            members: vec![
                ShareMember {
                    id: "member-me".into(),
                    name: "Me".into(),
                    image_url: None,
                    you: true,
                    online: None,
                },
                ShareMember {
                    id: format!("member-{teammate}"),
                    name: teammate.into(),
                    image_url: None,
                    you: false,
                    online: None,
                },
            ],
            shares: vec![],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }
    }

    async fn project(core: &Arc<Core>, root: &Path, name: &str, org: Option<&str>) -> String {
        let path = root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        let added = workspace::add_project(core, AddProjectParams::at(path))
            .await
            .unwrap();
        if let Some(org) = org {
            shares::set_identities(
                core,
                &[(
                    added.path.clone(),
                    Some(ProjectIdentities::Single(format!(
                        "github.com/{org}/{name}"
                    ))),
                )],
            );
            let folder = added.path.to_string_lossy().into_owned();
            board::person_share(core, folder, Some(org.to_owned()))
                .await
                .unwrap();
        }
        added.id
    }

    fn shown(core: &Core, project: Option<&str>, space: Option<&str>) -> Option<String> {
        let params = TeamPresenceParams {
            project: project.map(str::to_owned),
            space: space.map(str::to_owned),
        };
        team_presence(core, params).map(|team| team.org)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_bar_shows_only_the_front_projects_org() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let core = Core::new(Default::default(), Some(&data)).unwrap();
        core.account().stand_in(AccountInfo {
            name: Some("Me".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            orgs: vec![org("org-swishx", "SwishX"), org("org-acme", "Acme")],
        });
        let marketing = project(&core, dir.path(), "marketingiq", Some("org-swishx")).await;
        let acme = project(&core, dir.path(), "acme-api", Some("org-acme")).await;
        let personal = project(&core, dir.path(), "sikemux", None).await;
        core.peer().set_registry_for_test(ShareRegistry {
            orgs: vec![members("org-swishx", "Vikas"), members("org-acme", "Ada")],
        });
        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-work".into(),
                    name: "Work".into(),
                    icon: String::new(),
                    browser_profile: None,
                    org_id: Some("org-swishx".into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        assert_eq!(shown(&core, Some(&personal), None), None);
        assert_eq!(shown(&core, Some(&personal), Some("space-work")), None);
        assert_eq!(
            shown(&core, Some(&marketing), None).as_deref(),
            Some("org-swishx")
        );
        assert_eq!(shown(&core, Some(&acme), None).as_deref(), Some("org-acme"));
        assert_eq!(
            shown(&core, None, Some("space-work")).as_deref(),
            Some("org-swishx")
        );
        assert_eq!(shown(&core, None, None), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_host_presence_marks_teammate_active_without_shared_repos_and_flips_away() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let core = Core::new(Default::default(), Some(&data)).unwrap();
        core.account().stand_in(AccountInfo {
            name: Some("Me".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            orgs: vec![org("org-swishx", "SwishX")],
        });
        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-work".into(),
                    name: "Work".into(),
                    icon: String::new(),
                    browser_profile: None,
                    org_id: Some("org-swishx".into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        let legacy_member: ShareMember = serde_json::from_str(
            r#"{"id":"member-Sujal","name":"Sujal","imageUrl":null,"you":false}"#,
        )
        .unwrap();
        assert_eq!(legacy_member.online, None);

        let params = TeamPresenceParams {
            project: None,
            space: Some("space-work".into()),
        };

        core.peer().set_registry_for_test(ShareRegistry {
            orgs: vec![OrgShareList {
                org: "org-swishx".into(),
                members: vec![
                    ShareMember {
                        id: "member-me".into(),
                        name: "Me".into(),
                        image_url: None,
                        you: true,
                        online: Some(true),
                    },
                    legacy_member,
                ],
                shares: vec![],
                mine: vec![],
                allowed_repos: None,
                pending_repo_requests: None,
            }],
        });

        let initial = team_presence(&core, params.clone()).unwrap();
        assert_eq!(initial.people.len(), 1);
        assert_eq!(initial.people[0].state, PresenceState::Away);
        assert!(initial.people[0].work.is_empty());
        assert_eq!(
            online(&core),
            vec![OrgOnline {
                org: "org-swishx".into(),
                online: 0
            }]
        );

        peer::note_member_online(&core, "org-swishx".into(), "member-Sujal".into(), true);
        let active = team_presence(&core, params.clone()).unwrap();
        assert_eq!(active.people[0].state, PresenceState::Active);
        assert!(active.people[0].work.is_empty());
        assert_eq!(
            online(&core),
            vec![OrgOnline {
                org: "org-swishx".into(),
                online: 1
            }]
        );

        peer::note_member_online(&core, "org-swishx".into(), "member-Sujal".into(), false);
        let away = team_presence(&core, params).unwrap();
        assert_eq!(away.people[0].state, PresenceState::Away);
        assert!(away.people[0].work.is_empty());
        assert_eq!(
            online(&core),
            vec![OrgOnline {
                org: "org-swishx".into(),
                online: 0
            }]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unshared_polyrepo_with_teammate_child_share_connects_presence_and_org_space() {
        use crate::accounts::protocol::SharedProject;
        use sikemux_calls::workspace::UpdateProjectParams;
        use sikemux_git::remote::ChildRepo;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let parent = dir.path().join("marketingiq");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(parent.join("marketingiq-web")).unwrap();
        let core = Core::new(Default::default(), Some(&data)).unwrap();
        core.account().stand_in(AccountInfo {
            name: Some("Sujal".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            orgs: vec![org("org-swishx", "SwishX")],
        });
        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-client".into(),
                    name: "Client".into(),
                    icon: String::new(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        let added = workspace::add_project(&core, AddProjectParams::at(parent.clone()))
            .await
            .unwrap();
        workspace::update_project(
            &core,
            UpdateProjectParams::space(added.id.clone(), Some("space-client".into())),
        )
        .unwrap();

        let child_identity = "bitbucket.org/benplat/marketingiq-web".to_owned();
        let child_key = shares::key(&child_identity);
        shares::set_identities(
            &core,
            &[(
                added.path.clone(),
                Some(ProjectIdentities::Children(vec![ChildRepo {
                    name: "marketingiq-web".into(),
                    rel_path: "marketingiq-web".into(),
                    identity: child_identity,
                }])),
            )],
        );
        core.peer().set_registry_for_test(ShareRegistry {
            orgs: vec![OrgShareList {
                org: "org-swishx".into(),
                members: vec![
                    ShareMember {
                        id: "member-sujal".into(),
                        name: "Sujal".into(),
                        image_url: None,
                        you: true,
                        online: Some(true),
                    },
                    ShareMember {
                        id: "member-kishore".into(),
                        name: "Kishore".into(),
                        image_url: None,
                        you: false,
                        online: Some(true),
                    },
                ],
                shares: vec![SharedProject {
                    project: child_key,
                    member: "member-kishore".into(),
                    host: "host-kishore".into(),
                }],
                mine: vec![],
                allowed_repos: None,
                pending_repo_requests: None,
            }],
        });

        let folder = added.path.to_string_lossy().into_owned();
        assert_eq!(
            peer::connected_org(&core, &folder).as_deref(),
            Some("org-swishx")
        );
        let presence = team_presence(
            &core,
            TeamPresenceParams {
                project: Some(added.id),
                space: None,
            },
        )
        .unwrap();
        assert_eq!(presence.org, "org-swishx");
        assert_eq!(presence.people.len(), 1);
        assert_eq!(presence.people[0].person.name, "Kishore");
        assert_eq!(presence.people[0].state, PresenceState::Active);

        crate::server::org_spaces::link(&core);
        let spaces = core.workspaces().spaces();
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces[0].id, "space-client");
        assert_eq!(spaces[0].org_id.as_deref(), Some("org-swishx"));
    }
}
