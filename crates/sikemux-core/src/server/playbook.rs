//! A project's Playbook in one read: the person's rules, what agents noted, who lands and what
//! runs with nobody asking.

pub use sikemux_calls::playbook::{DismissGraduationParams, GraduateRuleParams, PlaybookParams};
use std::sync::Arc;

use sikemux_calls::memory::{MemoryAddParams, NewMemory};
use sikemux_repo::server::repo_state::RepoParts;
use sikemux_view::changed::Topic;
use sikemux_view::memory::Store;
use sikemux_view::playbook::{Landing, Lands, Playbook};

use super::access::Peer;
use super::board::project_at;
use super::changed::{ChangedCore, What};
use super::connection::blocking;
use super::workspace_state::WorkspaceParts;
use super::Core;

pub(crate) async fn read(
    core: &Arc<Core>,
    peer: Peer,
    params: PlaybookParams,
) -> Result<Playbook, String> {
    let core = core.clone();
    blocking(move || {
        let project = project_at(&core, &params.project)?;
        Ok(playbook_view(&core, &project, &peer))
    })
    .await
    .map_err(|error| error.to_string())
}

pub(crate) async fn graduate(
    core: &Arc<Core>,
    peer: Peer,
    params: GraduateRuleParams,
) -> Result<Playbook, String> {
    let project = {
        let core = core.clone();
        let wanted = params.project.clone();
        blocking(move || project_at(&core, &wanted).map_err(Into::into))
            .await
            .map_err(|error| error.to_string())?
    };
    let rule_text = match params
        .rule_text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        Some(text) => text.to_owned(),
        None => {
            let core = core.clone();
            let proj = project.clone();
            let cand_id = params.candidate_id.clone();
            blocking(move || {
                super::person_calls::graduation_candidates(&core, &proj)
                    .into_iter()
                    .find(|cand| cand.id == cand_id)
                    .map(|cand| cand.proposed_rule)
                    .ok_or_else(|| "graduation candidate no longer exists".into())
            })
            .await
            .map_err(|error| error.to_string())?
        }
    };
    super::memory::person_add(
        core,
        peer.clone(),
        MemoryAddParams {
            project: project.clone(),
            entry: NewMemory::Rule {
                text: rule_text,
                goal: None,
                sensitive: false,
                store: Store::Project,
                pinned: false,
                supersedes: None,
            },
        },
    )
    .await?;
    core.attention().mark_graduated(&params.candidate_id);
    core.changed(What::ReadIn(Topic::Playbook, Some(&project), None));
    core.changed(What::View);
    let core = core.clone();
    blocking(move || Ok(playbook_view(&core, &project, &peer)))
        .await
        .map_err(|error| error.to_string())
}

pub(crate) async fn dismiss_graduation(
    core: &Arc<Core>,
    peer: Peer,
    params: DismissGraduationParams,
) -> Result<Playbook, String> {
    let core = core.clone();
    blocking(move || {
        let project = project_at(&core, &params.project)?;
        core.attention().dismiss_graduation(&params.candidate_id);
        core.changed(What::ReadIn(Topic::Playbook, Some(&project), None));
        Ok(playbook_view(&core, &project, &peer))
    })
    .await
    .map_err(|error| error.to_string())
}

pub(crate) fn playbook_view(core: &Core, project: &str, peer: &Peer) -> Playbook {
    let (rules, notes, decisions, spec_digest) =
        super::memory::spec::for_playbook(core, project, peer);
    let settings = super::board::settings_of(core, project);
    let lands = match settings.landing {
        sikemux_calls::board::Landing::Core => Lands::Agents,
        sikemux_calls::board::Landing::Person => Lands::Person,
    };
    let graduation_candidates = super::person_calls::graduation_candidates(core, project)
        .into_iter()
        .filter(|cand| {
            !rules.iter().any(|rule| {
                rule.text
                    .trim()
                    .eq_ignore_ascii_case(cand.proposed_rule.trim())
            })
        })
        .collect();
    let roots = core.preferences().get().project_roots;
    let project_info = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|p| p.path.to_string_lossy() == project);
    let space_home = project_info.as_ref().is_some_and(|p| p.space_home);
    let space_name = core
        .workspaces()
        .space_of_path(std::path::Path::new(project), &roots)
        .map(|space| space.name);
    Playbook {
        rules,
        notes,
        landing: Landing {
            lands,
            means: Some(super::landing::means_now(core, project)),
        },
        automation: super::triggers::for_playbook(core, project),
        decisions,
        spec_digest,
        graduation_candidates,
        role_routes: super::role_routing::routes_for(core, project, None),
        space_name,
        space_home,
    }
}
