//! What a linked host may ask this one. Each ask is answered only while the
//! host that makes it is still linked.

use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use super::super::remote::Admission;
use super::super::Core;
use super::link::{Answer, Kind, Received, Refusal};
use super::receipts::Stands;
use super::{
    admitted, answered, browser_mesh, chat_move, chief_copy, code, copies, introduction, machine,
    not_linked, open, pages, peers, record, rehome, reopen, route, search, space_blobs, spawn,
    transfer, workspace_sync,
};

/// One ask between hosts: what it is called and what it carries, shared by the host asking
/// and the host answering, which may run different builds.
pub(super) trait HostAsk {
    const METHOD: &'static str;
    type Params: Serialize + DeserializeOwned;
}

macro_rules! host_asks {
    ($($marker:ident $method:literal $params:ty;)*) => {
        $(
            pub(super) struct $marker;

            impl HostAsk for $marker {
                const METHOD: &'static str = $method;
                type Params = $params;
            }
        )*
    };
}

host_asks! {
    Spawn "spawn" spawn::SpawnParams;
    Reopen "reopen" reopen::ReopenParams;
    OpenProject "openProject" open::OpenParams;
    TakeSession "takeSession" transfer::Take;
    UntakeSession "untakeSession" transfer::Untake;
    Hire "hire" route::HireParams;
    Forget "forget" route::AboutAgent;
    Read "read" route::ReadParams;
    Close "close" route::CloseParams;
    Halt "halt" route::CloseParams;
    Permit "permit" route::PermitParams;
    Act "act" route::ActParams;
    Happened "happened" route::HappenedParams;
    Team "team" route::TeamParams;
    Worked "worked" route::AboutAgent;
    Commits "commits" code::ArrivingCommits;
    CommitsReady "commitsReady" code::ArrivingCommits;
    PullCommits "pullCommits" code::ArrivingCommits;
    LandWorkspace "landWorkspace" workspace_sync::ArrivingWorkspace;
    PullWorkspace "pullWorkspace" workspace_sync::PullWorkspaceParams;
    Stop "stop" route::AboutAgent;
    PassOn "passOn" route::PassOnParams;
    QuestionClosed "questionClosed" route::ClosedParams;
    Copies "copies" copies::HeldParams;
    TakeChat "takeChat" chat_move::TakeChat;
    Receipt "receipt" ReceiptParams;
    Workers "workers" route::WorkersParams;
    Status "status" machine::StatusParams;
    HarnessState "harnessState" machine::HarnessStateParams;
    LeadMoved "leadMoved" rehome::LeadMovedParams;
    HandOffChief "handOffChief" rehome::HandOffParams;
    ChiefCopy "chiefCopy" chief_copy::ChiefCopy;
    RecordCopy "recordCopy" record::RecordCopy;
    RecordAct "recordAct" record::RecordAct;
    SearchChats "searchChats" search::SearchParams;
    RecordTakeIn "recordTakeIn" record::TakeIn;
    Admitted "admitted" Admission;
    RemoveDevice "removeDevice" admitted::Removed;
    Agent "agent" peers::LinkedAgentParams;
    BrowserCall "browserCall" browser_mesh::BrowserCallParams;
    BrowserTunnel "browserTunnel" browser_mesh::BrowserTunnelParams;
    PortForward "portForward" browser_mesh::PortForwardParams;
    TakeBaton "takeBaton" super::super::batons::TakeBatonParams;
    KeepPage "keepPage" pages::KeepPageParams;
    ListPages "listPages" pages::ListPagesParams;
    PullPage "pullPage" pages::PullPageParams;
    KeepSpaceBlob "keepSpaceBlob" space_blobs::KeepSpaceBlobParams;
    PullSpaceBlob "pullSpaceBlob" space_blobs::PullSpaceBlobParams;
    SyncPageShare "syncPageShare" pages::SyncPageShareParams;
    FindPageShare "findPageShare" pages::FindPageShareParams;
    FreezeSwarm "freezeSwarm" super::super::swarm_safety::HostFreezeParams;
    UnfreezeSwarm "unfreezeSwarm" super::super::swarm_safety::HostUnfreezeParams;
}

/// Asks what became of the call `call`.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ReceiptParams {
    pub(super) call: String,
}

pub(super) fn params_of<A: HostAsk>(params: &A::Params) -> Value {
    serde_json::to_value(params).unwrap_or_default()
}

fn read<A: HostAsk>(params: Value) -> Result<A::Params, String> {
    serde_json::from_value(params).map_err(|error| format!("unreadable {}: {error}", A::METHOD))
}

pub(super) enum PulledFile {
    Path(std::path::PathBuf),
    Temp(tempfile::NamedTempFile),
}

impl PulledFile {
    pub(super) fn path(&self) -> &std::path::Path {
        match self {
            Self::Path(path) => path,
            Self::Temp(file) => file.path(),
        }
    }
}

/// The file a linked host fetches for a post this host sent it or a page it asked for.
pub(super) async fn pulled(
    core: &Arc<Core>,
    host: &str,
    method: &str,
    params: Value,
) -> Result<PulledFile, Refusal> {
    if core.remote().link(host).is_none() {
        return Err(Refusal::not_linked(not_linked(core, host).to_string()));
    }
    match method {
        PullCommits::METHOD => {
            spawn::commits_for(core, host, read::<PullCommits>(params)?).map(PulledFile::Path)
        }
        PullWorkspace::METHOD => {
            workspace_sync::delta_for(core, host, read::<PullWorkspace>(params)?)
                .map(PulledFile::Path)
        }
        PullPage::METHOD => pages::pull_here(core, read::<PullPage>(params)?).await,
        PullSpaceBlob::METHOD => space_blobs::pull_here(core, read::<PullSpaceBlob>(params)?).await,
        _ => Err(format!("this host does not know {method}").into()),
    }
}

pub(super) async fn answer(
    core: &Arc<Core>,
    host: &str,
    method: &str,
    params: Value,
    body: Option<Received>,
    call: Option<String>,
) -> Result<Value, Refusal> {
    if core.remote().link(host).is_none() {
        return Err(Refusal::not_linked(not_linked(core, host).to_string()));
    }
    if method == Receipt::METHOD {
        let params = read::<Receipt>(params)?;
        return Ok(core.hosts().receipts.stands(host, &params.call).told());
    }
    let Some(call) = call else {
        return work(core, host, method, params, body).await;
    };
    let doing = match core.hosts().receipts.begin(host, &call) {
        Ok(doing) => doing,
        Err(Stands::Done(answer)) => return answer.map_err(Refusal::from),
        Err(_) => return Err(Refusal::retry("this host is still doing that")),
    };
    let answer = work(core, host, method, params, body).await;
    match &answer {
        Ok(value) if value.get("needs").is_none() => doing.done(&Ok(value.clone())).await,
        Err(refusal) if refusal.kind == Kind::Final => doing.done(&Err(refusal.why.clone())).await,
        _ => {}
    }
    answer
}

async fn work(
    core: &Arc<Core>,
    host: &str,
    method: &str,
    params: Value,
    body: Option<Received>,
) -> Result<Value, Refusal> {
    if method == Commits::METHOD || method == CommitsReady::METHOD {
        return code::land(core, host, read::<Commits>(params)?, body).await;
    }
    if method == LandWorkspace::METHOD {
        return workspace_sync::land_here(core, host, read::<LandWorkspace>(params)?, body).await;
    }
    if method == LeadMoved::METHOD {
        return rehome::lead_moved_here(core, host, read::<LeadMoved>(params)?);
    }
    if method == RecordTakeIn::METHOD {
        return record::taken_in(core, read::<RecordTakeIn>(params)?);
    }
    dispatch(core, host, method, params, body)
        .await
        .map_err(Refusal::from)
}

async fn dispatch(
    core: &Arc<Core>,
    host: &str,
    method: &str,
    params: Value,
    body: Option<Received>,
) -> Answer {
    match method {
        "join" => {
            let mut reply = introduction(core);
            if let Some(fields) = reply.as_object_mut() {
                fields.insert("result".into(), "allowed".into());
            }
            Ok(reply)
        }
        "unlink" => {
            if core.remote().forget_link(host) {
                super::unlinked(core, host, "the person there removed the link");
            }
            Ok(Value::Null)
        }
        Spawn::METHOD => spawn::start_here(core, host, read::<Spawn>(params)?, body).await,
        Reopen::METHOD => reopen::reopen_here(core, host, read::<Reopen>(params)?).await,
        OpenProject::METHOD => open::open_here(core, read::<OpenProject>(params)?, body).await,
        TakeSession::METHOD => transfer::take_here(core, read::<TakeSession>(params)?, body).await,
        UntakeSession::METHOD => transfer::untake_here(core, read::<UntakeSession>(params)?).await,
        Hire::METHOD => answered(route::hire_here(core, host, read::<Hire>(params)?)),
        Forget::METHOD => answered(route::forget_here(core, host, read::<Forget>(params)?)),
        "deliver" => route::deliver_here(core, host, params).await,
        Read::METHOD => route::read_here(core, read::<Read>(params)?).await,
        Close::METHOD => answered(route::close_here(core, host, read::<Close>(params)?)),
        Halt::METHOD => route::halt_here(core, host, read::<Halt>(params)?).await,
        Permit::METHOD => answered(route::permit_here(core, host, read::<Permit>(params)?)),
        Act::METHOD => answered(route::act_here(core, read::<Act>(params)?).await),
        Workers::METHOD => route::workers_here(core, host, read::<Workers>(params)?),
        Status::METHOD => {
            read::<Status>(params)?;
            machine::status_answer(core).await
        }
        HarnessState::METHOD => {
            machine::harness_state_here(core, host, read::<HarnessState>(params)?)
        }
        Happened::METHOD => answered(route::happened_here(core, host, read::<Happened>(params)?)),
        Team::METHOD => answered(route::team_here(core, host, read::<Team>(params)?)),
        Worked::METHOD => answered(route::worked_here(core, host, read::<Worked>(params)?)),
        Stop::METHOD => answered(route::stop_here(core, host, read::<Stop>(params)?)),
        "question" => super::super::questions::relayed_here(core, host, params),
        "answer" => super::super::questions::answer_relayed(core, host, params).await,
        QuestionClosed::METHOD => {
            let params = read::<QuestionClosed>(params)?;
            super::super::questions::closed_elsewhere(core, host, &params.id)
        }
        PassOn::METHOD => route::pass_on_here(core, host, read::<PassOn>(params)?),
        Copies::METHOD => copies::heard(core, host, read::<Copies>(params)?),
        Admitted::METHOD => admitted::heard(core, host, read::<Admitted>(params)?),
        RemoveDevice::METHOD => admitted::heard_removed(core, &read::<RemoveDevice>(params)?),
        ChiefCopy::METHOD => chief_copy::heard(core, read::<ChiefCopy>(params)?),
        RecordCopy::METHOD => record::heard(core, host, read::<RecordCopy>(params)?),
        RecordAct::METHOD => record::act_here(core, read::<RecordAct>(params)?).await,
        TakeChat::METHOD => chat_move::take_here(core, read::<TakeChat>(params)?).await,
        SearchChats::METHOD => search::here(core, read::<SearchChats>(params)?).await,
        Agent::METHOD => peers::here(core, read::<Agent>(params)?),
        BrowserCall::METHOD => {
            browser_mesh::call_here(core, host, read::<BrowserCall>(params)?).await
        }
        BrowserTunnel::METHOD => {
            browser_mesh::open_tunnel_here(core, host, read::<BrowserTunnel>(params)?).await
        }
        HandOffChief::METHOD => rehome::hand_off_here(core, read::<HandOffChief>(params)?),
        TakeBaton::METHOD => {
            super::super::batons::take_baton_here(core, read::<TakeBaton>(params)?).await
        }
        KeepPage::METHOD => pages::keep_here(core, host, read::<KeepPage>(params)?, body).await,
        ListPages::METHOD => pages::list_here(core, read::<ListPages>(params)?).await,
        KeepSpaceBlob::METHOD => {
            space_blobs::keep_here(core, host, read::<KeepSpaceBlob>(params)?, body).await
        }
        SyncPageShare::METHOD => pages::sync_share_here(core, read::<SyncPageShare>(params)?).await,
        FindPageShare::METHOD => pages::find_share_here(core, read::<FindPageShare>(params)?).await,
        FreezeSwarm::METHOD => {
            super::super::swarm_safety::host_freeze_here(core, read::<FreezeSwarm>(params)?)
        }
        UnfreezeSwarm::METHOD => {
            super::super::swarm_safety::host_unfreeze_here(core, read::<UnfreezeSwarm>(params)?)
                .await
        }
        _ => Err(format!("this host does not know {method}")),
    }
}
