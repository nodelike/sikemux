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
    transfer, vault_mesh, workspace_sync,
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
    TailnetId "tailnetId" machine::TailnetIdParams;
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
    VaultCall "vaultCall" vault_mesh::VaultCallParams;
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
    if super::server_for_link(core, host).is_none() {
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
    if super::server_for_link(core, host).is_none() {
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
    type BoxFuture<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Answer> + Send + 'a>>;
    let future: BoxFuture<'_> = match method {
        "join" => {
            let mut reply = introduction(core);
            if let Some(fields) = reply.as_object_mut() {
                fields.insert("result".into(), "allowed".into());
            }
            return Ok(reply);
        }
        "unlink" => {
            if core.servers().forget_link_any(host) {
                super::unlinked(core, host, "the person there removed the link");
            }
            return Ok(Value::Null);
        }
        Spawn::METHOD => {
            let params = read::<Spawn>(params)?;
            Box::pin(spawn::start_here(core, host, params, body))
        }
        Reopen::METHOD => {
            let params = read::<Reopen>(params)?;
            Box::pin(reopen::reopen_here(core, host, params))
        }
        OpenProject::METHOD => {
            let params = read::<OpenProject>(params)?;
            Box::pin(open::open_here(core, params, body))
        }
        TakeSession::METHOD => {
            let params = read::<TakeSession>(params)?;
            Box::pin(transfer::take_here(core, params, body))
        }
        UntakeSession::METHOD => {
            let params = read::<UntakeSession>(params)?;
            Box::pin(transfer::untake_here(core, params))
        }
        Hire::METHOD => return answered(route::hire_here(core, host, read::<Hire>(params)?)),
        Forget::METHOD => return answered(route::forget_here(core, host, read::<Forget>(params)?)),
        "deliver" => Box::pin(route::deliver_here(core, host, params)),
        Read::METHOD => {
            let params = read::<Read>(params)?;
            Box::pin(route::read_here(core, params))
        }
        Close::METHOD => return answered(route::close_here(core, host, read::<Close>(params)?)),
        Halt::METHOD => {
            let params = read::<Halt>(params)?;
            Box::pin(route::halt_here(core, host, params))
        }
        Permit::METHOD => return answered(route::permit_here(core, host, read::<Permit>(params)?)),
        Act::METHOD => {
            let params = read::<Act>(params)?;
            Box::pin(async move { answered(route::act_here(core, params).await) })
        }
        Workers::METHOD => return route::workers_here(core, host, read::<Workers>(params)?),
        Status::METHOD => {
            read::<Status>(params)?;
            Box::pin(machine::status_answer(core))
        }
        TailnetId::METHOD => {
            return machine::tailnet_id_here(core, host, read::<TailnetId>(params)?);
        }
        HarnessState::METHOD => {
            return machine::harness_state_here(core, host, read::<HarnessState>(params)?);
        }
        Happened::METHOD => {
            return answered(route::happened_here(core, host, read::<Happened>(params)?));
        }
        Team::METHOD => return answered(route::team_here(core, host, read::<Team>(params)?)),
        Worked::METHOD => return answered(route::worked_here(core, host, read::<Worked>(params)?)),
        Stop::METHOD => return answered(route::stop_here(core, host, read::<Stop>(params)?)),
        "question" => return super::super::questions::relayed_here(core, host, params),
        "answer" => Box::pin(super::super::questions::answer_relayed(core, host, params)),
        QuestionClosed::METHOD => {
            let params = read::<QuestionClosed>(params)?;
            return super::super::questions::closed_elsewhere(core, host, &params.id);
        }
        PassOn::METHOD => return route::pass_on_here(core, host, read::<PassOn>(params)?),
        Copies::METHOD => return copies::heard(core, host, read::<Copies>(params)?),
        Admitted::METHOD => return admitted::heard(core, host, read::<Admitted>(params)?),
        RemoveDevice::METHOD => {
            return admitted::heard_removed(core, &read::<RemoveDevice>(params)?);
        }
        ChiefCopy::METHOD => return chief_copy::heard(core, read::<ChiefCopy>(params)?),
        RecordCopy::METHOD => return record::heard(core, host, read::<RecordCopy>(params)?),
        RecordAct::METHOD => {
            let params = read::<RecordAct>(params)?;
            Box::pin(record::act_here(core, params))
        }
        TakeChat::METHOD => {
            let params = read::<TakeChat>(params)?;
            Box::pin(chat_move::take_here(core, params))
        }
        SearchChats::METHOD => {
            let params = read::<SearchChats>(params)?;
            Box::pin(search::here(core, params))
        }
        Agent::METHOD => return peers::here(core, read::<Agent>(params)?),
        BrowserCall::METHOD => {
            let params = read::<BrowserCall>(params)?;
            Box::pin(browser_mesh::call_here(core, host, params, body))
        }
        BrowserTunnel::METHOD => {
            let params = read::<BrowserTunnel>(params)?;
            Box::pin(browser_mesh::open_tunnel_here(core, host, params))
        }
        VaultCall::METHOD => {
            let params = read::<VaultCall>(params)?;
            Box::pin(vault_mesh::call_here(core, host, params))
        }
        HandOffChief::METHOD => return rehome::hand_off_here(core, read::<HandOffChief>(params)?),
        TakeBaton::METHOD => {
            let params = read::<TakeBaton>(params)?;
            Box::pin(super::super::batons::take_baton_here(core, params))
        }
        KeepPage::METHOD => {
            let params = read::<KeepPage>(params)?;
            Box::pin(pages::keep_here(core, host, params, body))
        }
        ListPages::METHOD => {
            let params = read::<ListPages>(params)?;
            Box::pin(pages::list_here(core, params))
        }
        KeepSpaceBlob::METHOD => {
            let params = read::<KeepSpaceBlob>(params)?;
            Box::pin(space_blobs::keep_here(core, host, params, body))
        }
        SyncPageShare::METHOD => {
            let params = read::<SyncPageShare>(params)?;
            Box::pin(pages::sync_share_here(core, params))
        }
        FindPageShare::METHOD => {
            let params = read::<FindPageShare>(params)?;
            Box::pin(pages::find_share_here(core, params))
        }
        FreezeSwarm::METHOD => {
            return super::super::swarm_safety::host_freeze_here(
                core,
                host,
                read::<FreezeSwarm>(params)?,
            );
        }
        UnfreezeSwarm::METHOD => {
            let params = read::<UnfreezeSwarm>(params)?;
            Box::pin(super::super::swarm_safety::host_unfreeze_here(core, params))
        }
        _ => return Err(format!("this host does not know {method}")),
    };
    future.await
}
