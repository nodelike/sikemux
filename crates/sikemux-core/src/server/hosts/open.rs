//! A project opened on another host of the account (ADR 0019). That host opens
//! a checkout it has of the same `origin`, or clones the project from its
//! remote with its own sign-in, or takes it from this host as a git bundle when
//! it cannot, and adds it to its projects. Only committed work goes over.

use crate::server::workspace::AddProjectParamsExt;
pub use sikemux_calls::hosts::OpenOnParams;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::super::connection::blocking;
use super::super::workspace::{self, AddProjectParams};
use super::super::{Core, CoreResult};
use super::calls::{self as asks, params_of, HostAsk};
use super::code::{self, Code, CodeMode, Opened};
use super::link::{Answer, Received};
use super::transfer::call_once;
use super::workspace_sync;
use super::{find, StoredLink};
use crate::server::workspace_state::WorkspaceParts;

/// The longest an opening may take while git keeps working on the other host, which ends a
/// clone or fetch itself once git goes quiet.
const OPEN_WAIT: Duration = Duration::from_secs(6 * 60 * 60);

/// Opens the project at `path` on the linked host `host`, and answers with
/// that host's project for it.
pub(crate) async fn open_on(core: &Arc<Core>, params: OpenOnParams) -> CoreResult<Value> {
    let link = find(core, &params.host)?;
    open_there(
        core,
        &link,
        params.path,
        params.uncommitted,
        OpenAs::Copy,
        None,
    )
    .await
}

/// Where on the other host a project opened there goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenAs {
    /// A new checkout of its own, with what is not committed committed on top.
    Copy,
    /// The checkout there of the same repository when it stands where this one does, with
    /// what is not committed laid over it; else nothing changes and the answer says why.
    Checkout,
    /// A worktree at this commit of the checkout there, else a new checkout.
    Worktree,
}

/// Opens the project at `path` on the linked host `link`, with what is not committed going
/// too when `uncommitted`, and answers with that host's project for it, the folder the work
/// is in there and how the uncommitted changes went, or why the checkout there differs.
pub(crate) async fn open_there(
    core: &Arc<Core>,
    link: &StoredLink,
    path: PathBuf,
    uncommitted: bool,
    how: OpenAs,
    there: Option<String>,
) -> CoreResult<Value> {
    let workspace_id = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.path == path || path.starts_with(&project.path))
        .and_then(|project| project.identity);
    let packed = blocking(move || {
        code::package_for_with_workspace(&path, uncommitted, workspace_id).map_err(Into::into)
    })
    .await?;
    open_packed_there(core, link, packed.repo, packed.code, how, there).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn open_baton_there(
    core: &Arc<Core>,
    link: &StoredLink,
    repo: PathBuf,
    base_commit: String,
    snapshot_commit: String,
    branch: Option<String>,
    inside: String,
    worktree: bool,
) -> CoreResult<Value> {
    let repo_clone = repo.clone();
    let code = blocking(move || {
        let main = crate::git::main_checkout(&repo_clone);
        let named_from = main.as_deref().unwrap_or(&repo_clone);
        let project = named_from
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project".to_owned());
        let repo_str = repo_clone.to_string_lossy().into_owned();
        let patch =
            sikemux_git::baton::diff_patch_from_shadow(&repo_clone, &base_commit, &snapshot_commit)
                .map_err(crate::server::CoreError::from)?;
        let origin = crate::git::Git::quick(&repo_clone)
            .trimmed(&["remote", "get-url", "origin"])
            .ok()
            .filter(|url| !url.is_empty());
        Ok(Code {
            mode: CodeMode::GitBundle,
            project,
            remote: crate::git::remote::identity_url(&repo_str),
            identity: crate::git::remote::project_identity(&repo_str),
            workspace_id: None,
            zero_commit_git: false,
            root_commit: crate::git::remote::root_commit(&repo_str),
            origin,
            commit: base_commit,
            branch,
            inside,
            patch,
            shallow_roots: Vec::new(),
            repo_alias: None,
            remote_only: false,
            read_only: false,
        })
    })
    .await?;
    let how = if worktree {
        OpenAs::Worktree
    } else {
        OpenAs::Checkout
    };
    open_packed_there(core, link, repo, code, how, None).await
}

pub(crate) async fn send_baton(
    core: &Arc<Core>,
    link: &StoredLink,
    params: &super::super::batons::TakeBatonParams,
) -> CoreResult<Value> {
    let req = params_of::<asks::TakeBaton>(params);
    call_once(
        core,
        &link.id,
        asks::TakeBaton::METHOD,
        req,
        None,
        Duration::from_secs(45),
    )
    .await
    .map_err(|error| match error {
        super::Failed::Unknown(why) => crate::server::CoreError::from(format!(
            "{} did not say whether it resumed the baton ({why})",
            link.name
        )),
        other => crate::server::CoreError::from(other.to_string()),
    })
}

async fn open_packed_there(
    core: &Arc<Core>,
    link: &StoredLink,
    repo: PathBuf,
    code: Code,
    how: OpenAs,
    there: Option<String>,
) -> CoreResult<Value> {
    let opening = OpenParams {
        code: code.clone(),
        copy: how == OpenAs::Copy,
        into: None,
        abandon: None,
        worktree: how == OpenAs::Worktree,
        there,
    };
    let asked = |opening: &OpenParams, body: Option<&Path>| {
        let params = params_of::<asks::OpenProject>(opening);
        let body = body.map(Path::to_path_buf);
        async move {
            let method = asks::OpenProject::METHOD;
            call_once(core, &link.id, method, params, body.as_deref(), OPEN_WAIT).await
        }
    };
    let answer = asked(&opening, None)
        .await
        .map_err(|error| error.to_string())?;
    let needs = answer.get("needs").and_then(Value::as_str);
    if !matches!(needs, Some("bundle" | "workspace")) {
        return Ok(answer);
    }
    let into = answer
        .get("into")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let answer = if needs == Some("workspace") {
        let packed =
            blocking(move || workspace_sync::pack_workspace(&repo).map_err(Into::into)).await;
        match packed {
            Ok((archive, _)) => {
                let second = OpenParams {
                    into: into.clone(),
                    ..opening.clone()
                };
                asked(&second, Some(archive.path()))
                    .await
                    .map_err(|error| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        }
    } else {
        let tips: Vec<String> = answer
            .get("tips")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let shallow_ok = answer.get("shallowOk").and_then(Value::as_bool) == Some(true);
        let commit = code.commit;
        let bundled = blocking(move || {
            code::bundle_for(&repo, &commit, &tips, shallow_ok).map_err(Into::into)
        })
        .await;
        match bundled {
            Ok(built) => {
                let mut second = OpenParams {
                    into: into.clone(),
                    ..opening.clone()
                };
                second.code.shallow_roots = built.shallow_roots;
                asked(&second, Some(built.file.path()))
                    .await
                    .map_err(|error| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        }
    };
    let failed = match answer {
        Ok(answer)
            if !matches!(
                answer.get("needs").and_then(Value::as_str),
                Some("bundle" | "workspace")
            ) =>
        {
            return Ok(answer)
        }
        Ok(_) => format!(
            "{} could not take the project from this host's bundle",
            link.name
        ),
        Err(error) => error,
    };
    if let Some(into) = into {
        let leave = OpenParams {
            abandon: Some(into),
            ..opening
        };
        let _ = asked(&leave, None).await;
    }
    Err(failed.into())
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct OpenParams {
    code: Code,
    /// A new copy (ADR 0023): a checkout of its own, never one already there, with what is
    /// not committed committed on top.
    #[serde(default)]
    copy: bool,
    /// The folder the first round claimed, which the bundle of the second goes into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    into: Option<PathBuf>,
    /// A folder the first round claimed for an opening that will not finish, to remove.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    abandon: Option<PathBuf>,
    /// The work goes into a worktree at the commit sent, when the checkout there stands
    /// elsewhere.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    worktree: bool,
    /// The project there, by its id there, the person has in front, for a host with several
    /// checkouts of the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    there: Option<String>,
}

pub(super) async fn open_here(
    core: &Arc<Core>,
    params: OpenParams,
    body: Option<Received>,
) -> Answer {
    let OpenParams {
        code,
        copy,
        into,
        abandon,
        worktree,
        there,
    } = params;
    if let Some(dir) = abandon {
        let core = core.clone();
        blocking(move || {
            code::abandon(&core, &dir);
            Ok(())
        })
        .await
        .map_err(|error| error.to_string())?;
        return Ok(Value::Null);
    }
    let opened = {
        let (core, code) = (core.clone(), code.clone());
        blocking(move || {
            let bundle = body.as_ref().map(Received::path);
            let into = into.as_deref();
            let there = there.as_deref();
            code::open_project(&core, &code, bundle, copy, into, worktree, there)
                .map_err(Into::into)
        })
        .await
        .map_err(|error| error.to_string())?
    };
    match opened {
        Opened::Needs { into, tips } => {
            Ok(json!({ "needs": "bundle", "tips": tips, "into": into, "shallowOk": true }))
        }
        Opened::NeedsWorkspace { into } => Ok(json!({ "needs": "workspace", "into": into })),
        Opened::Differs(why) => Ok(json!({ "differs": why })),
        Opened::Ready { repo, work } => {
            let inside = code::relative(&code.inside)?;
            let (folder, root, work) = (repo.join(&inside), work.clone(), work.join(&inside));
            let laid = match &code.patch {
                Some(patch) => {
                    let (path, patch) = (root, patch.clone());
                    let laid = blocking(move || {
                        match copy {
                            true => code::commit_over(&path, &patch),
                            false => code::lay_over(&path, &patch),
                        }
                        .map_err(Into::into)
                    });
                    Some(
                        laid.await
                            .map_or_else(|error| error.to_string(), |()| "applied".into()),
                    )
                }
                None => None,
            };
            let project =
                workspace::add_project(core, AddProjectParams::named(folder, code.project))
                    .await
                    .map_err(|error| error.to_string())?;
            Ok(json!({
                "path": project.path,
                "project": project.id,
                "work": work,
                "uncommitted": laid,
            }))
        }
    }
}
