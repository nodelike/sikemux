use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, SendStream};
use serde_json::json;
use sikemux_accounts::peer::{
    AgentDeliveryStatus, PeerHear, PeerSay, PeerTicketV2, SharedAgentIntent, SharedBoard,
    SharedDecision,
};
use sikemux_client::join;
use sikemux_git::remote::ChildRepo;
use sikemux_view::task_list::TaskRow;
use tokio::sync::mpsc;

use crate::accounts::protocol::PeerTicket;
use crate::server::agent_now::AgentNowCore;
use crate::server::board;
use crate::server::chief;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::roster::{self, Reach};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;
use crate::sessions::asked::may_hold_secret;

use super::super::shares;
use super::super::teammate_asks::{self, Asker};
use super::read::frames;
use super::{has_left, now, LINGER, MAX_ACTIVE_AGENTS, MAX_INTENT_PATHS, OPENING};

pub(crate) async fn serve(
    core: Arc<Core>,
    server_id: sikemux_accounts::ServerId,
    connection: Connection,
) {
    let Some(server) = core.servers().get(&server_id) else {
        return;
    };
    let from = connection.remote_id().to_string();
    let Ok(Ok((mut writer, mut reader))) =
        tokio::time::timeout(OPENING, connection.accept_bi()).await
    else {
        return;
    };
    let last = match join::receive::<PeerSay>(&mut reader, OPENING).await {
        Ok(PeerSay::Ticket { mut ticket }) => match server.remote.check_peer(&ticket, &from) {
            Ok(()) => {
                ticket.org = server.canonical_org_id(&ticket.org);
                let mut said = frames::<PeerSay>(reader);
                answer(&core, &server, &from, ticket, &mut said, &mut writer).await
            }
            Err(refusal) => Some(refused(refusal.reason())),
        },
        Ok(PeerSay::TicketV2 { mut ticket }) => {
            let min_epoch = core.peer().a2a.min_revocation_epoch(ticket.scope_id());
            match server.remote.check_peer_v2(&ticket, &from, min_epoch, 0) {
                Ok(()) => {
                    ticket.to_org = server.canonical_org_id(&ticket.to_org);
                    if !ticket.is_cross_org() {
                        ticket.from_org = server.canonical_org_id(&ticket.from_org);
                    }
                    if let Err(reason) =
                        super::super::peer_a2a::verify_ticket_federation(&core, &ticket)
                    {
                        Some(refused(reason))
                    } else {
                        let mut said = frames::<PeerSay>(reader);
                        answer_v2(&core, &server, &from, ticket, &mut said, &mut writer).await
                    }
                }
                Err(refusal) => Some(refused(refusal.reason())),
            }
        }
        _ => Some(refused("a session opens with a ticket")),
    };
    if let Some(last) = last {
        let _ = join::send(&mut writer, &last).await;
    }
    let _ = writer.finish();
    let _ = tokio::time::timeout(LINGER, connection.closed()).await;
}

async fn answer(
    core: &Arc<Core>,
    server: &Arc<crate::server::registry::ServerContext>,
    from: &str,
    ticket: PeerTicket,
    said: &mut mpsc::Receiver<PeerSay>,
    writer: &mut SendStream,
) -> Option<PeerHear> {
    let mut until = sikemux_accounts::peer::good_until(&ticket);
    let mut changes = core.peer().changed.subscribe();
    let mut asked: Option<String> = None;
    let mut sent: Option<SharedBoard> = None;
    let (answered, mut answers) = mpsc::channel::<PeerHear>(4);
    loop {
        if !shares::active(core, &ticket.org) {
            return Some(refused("the org's Team plan is unpaid"));
        }
        if has_left(core, &ticket.org, &ticket.member) {
            return Some(refused("they are no longer in the org"));
        }
        if let Some(project) = &asked {
            match shared_board_state(core, &ticket.org, &ticket.member, project) {
                SharedBoardState::Ready(board) => {
                    if sent.as_ref() != Some(&board) {
                        let frame = PeerHear::Board {
                            board: board.clone(),
                        };
                        join::send(writer, &frame).await.ok()?;
                        sent = Some(board);
                    }
                }
                SharedBoardState::Paused => {
                    return Some(refused("sharing is paused for this project"));
                }
                SharedBoardState::Gone => {
                    return Some(PeerHear::Gone);
                }
            }
        }
        let left = u64::try_from(until - now()).unwrap_or(0);
        tokio::select! {
            next = said.recv() => match next? {
                PeerSay::Ticket { ticket: next } => {
                    let same = server.canonical_org_id(&next.org) == ticket.org
                        && next.member == ticket.member;
                    match server.remote.check_peer(&next, from) {
                        Ok(()) if same => until = sikemux_accounts::peer::good_until(&next),
                        Ok(()) => return Some(refused("a session keeps one org and one person")),
                        Err(refusal) => return Some(refused(refusal.reason())),
                    }
                }
                PeerSay::Read { project } => {
                    asked = Some(project);
                    sent = None;
                }
                PeerSay::Ask {
                    id,
                    task,
                    focus,
                    question,
                    agent,
                    cli,
                } => {
                    let found = (asked.as_deref())
                        .and_then(|project| shared_folder(core, &ticket.org, project));
                    let Some((folder, child)) = found else {
                        return Some(PeerHear::Gone);
                    };
                    if shares::paused(core, &folder) {
                        return Some(refused("sharing is paused for this project"));
                    }
                    let asker = Asker {
                        org: ticket.org.clone(),
                        member: ticket.member.clone(),
                        name: ticket.member_name.clone(),
                        picture: None,
                        agent,
                        agent_cli: cli,
                    };
                    let (core, answered) = (core.clone(), answered.clone());
                    tokio::spawn(async move {
                        let frame = match teammate_asks::ask(
                            &core, asker, folder, child, task, focus, question,
                        )
                        .await
                        {
                            Ok(said) => PeerHear::Answered { id, said },
                            Err(reason) => PeerHear::NotAnswered { id, reason },
                        };
                        let _ = answered.send(frame).await;
                    });
                }
                PeerSay::ForwardAsk { id, ask } => {
                    let frame =
                        super::super::peer_send::handle_forward_ask(core, &ticket, from, id, *ask)
                            .await;
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::CancelForwardedAsk { id, forward_id } => {
                    let frame = super::super::peer_send::handle_cancel_forwarded_ask(
                        core, &ticket, id, forward_id,
                    );
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::ForwardedAskReply { id, reply } => {
                    let frame = super::super::peer_send::handle_forwarded_ask_reply(
                        core, &ticket, id, reply,
                    )
                    .await;
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::GiveItem { id, item } => {
                    let frame =
                        super::super::peer_send::handle_give_item(core, &ticket, id, *item).await;
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::CancelGivenItem { id, item_id } => {
                    let frame = super::super::peer_send::handle_cancel_given_item(
                        core, &ticket, id, item_id,
                    )
                    .await;
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::WorkRequest { id, request } => {
                    let frame = super::super::peer_work::handle_work_request(
                        core, &ticket, from, id, *request,
                    )
                    .await;
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::WorkStatus { id, status } => {
                    let frame = super::super::peer_work::handle_work_status(
                        core, &ticket, from, id, *status,
                    )
                    .await;
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::TicketV2 { .. } => {
                    return Some(refused("cannot switch a v1 session to PeerTicketV2"));
                }
                PeerSay::AgentMessage { id, message } => {
                    let frame = PeerHear::AgentMessageAck {
                        id,
                        message_id: message.message_id,
                        status: AgentDeliveryStatus::Rejected,
                        reason: Some(
                            "PeerTicketV2 with `a2a` cap is required for agent messages".into(),
                        ),
                        retry_after_secs: None,
                    };
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::AgentThreadControl { id, .. } => {
                    let frame = PeerHear::Ack {
                        id,
                        ok: false,
                        reason: Some(
                            "PeerTicketV2 with `a2a` cap is required for thread control".into(),
                        ),
                    };
                    join::send(writer, &frame).await.ok()?;
                }
            },
            Some(frame) = answers.recv() => {
                join::send(writer, &frame).await.ok()?;
            }
            _ = changes.changed() => {}
            () = tokio::time::sleep(Duration::from_secs(left)) => {
                return Some(refused("the ticket ran out"));
            }
        }
    }
}

fn refused(reason: impl Into<String>) -> PeerHear {
    PeerHear::Refused {
        reason: reason.into(),
    }
}

async fn answer_v2(
    core: &Arc<Core>,
    server: &Arc<crate::server::registry::ServerContext>,
    from: &str,
    mut ticket: PeerTicketV2,
    said: &mut mpsc::Receiver<PeerSay>,
    writer: &mut SendStream,
) -> Option<PeerHear> {
    let mut until = sikemux_accounts::peer::good_until_v2(&ticket);
    let mut changes = core.peer().changed.subscribe();
    loop {
        if !shares::active(core, &ticket.to_org) {
            return Some(refused("the org's Team plan is unpaid"));
        }
        if !ticket.is_cross_org() && has_left(core, &ticket.to_org, &ticket.member) {
            return Some(refused("they are no longer in the org"));
        }
        let min_epoch = core.peer().a2a.min_revocation_epoch(ticket.scope_id());
        if ticket.revocation_epoch < min_epoch {
            return Some(refused("the federation or peer ticket has been revoked"));
        }
        if let Err(reason) = super::super::peer_a2a::verify_ticket_federation(core, &ticket) {
            return Some(refused(reason));
        }
        let left = u64::try_from(until - now()).unwrap_or(0);
        tokio::select! {
            next = said.recv() => match next? {
                PeerSay::TicketV2 { ticket: mut next } => {
                    let next_epoch = core.peer().a2a.min_revocation_epoch(next.scope_id());
                    match server.remote.check_peer_v2(&next, from, next_epoch, 0) {
                        Ok(()) => {
                            next.to_org = server.canonical_org_id(&next.to_org);
                            if !next.is_cross_org() {
                                next.from_org = server.canonical_org_id(&next.from_org);
                            }
                            if let Err(reason) =
                                super::super::peer_a2a::verify_ticket_federation(core, &next)
                            {
                                return Some(refused(reason));
                            }
                            let same = next.scope_id() == ticket.scope_id()
                                && next.from_org == ticket.from_org
                                && next.to_org == ticket.to_org
                                && next.member == ticket.member;
                            if same {
                                until = sikemux_accounts::peer::good_until_v2(&next);
                                ticket = next;
                            } else {
                                return Some(refused("a v2 session keeps one scope and one person"));
                            }
                        }
                        Err(refusal) => return Some(refused(refusal.reason())),
                    }
                }
                PeerSay::AgentMessage { id, message } => {
                    let frame = super::super::peer_a2a::handle_agent_message(
                        core, &ticket, from, id, *message,
                    )
                    .await;
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::AgentThreadControl { id, control } => {
                    let frame = super::super::peer_a2a::handle_agent_thread_control(
                        core, &ticket, id, control,
                    );
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::Ticket { .. } => {
                    return Some(refused("cannot downgrade a PeerTicketV2 session to v1"));
                }
                PeerSay::Read { .. }
                | PeerSay::Ask { .. }
                | PeerSay::ForwardAsk { .. }
                | PeerSay::CancelForwardedAsk { .. }
                | PeerSay::ForwardedAskReply { .. }
                | PeerSay::GiveItem { .. }
                | PeerSay::CancelGivenItem { .. }
                | PeerSay::WorkRequest { .. }
                | PeerSay::WorkStatus { .. } => {
                    return Some(refused("unsupported frame on PeerTicketV2 A2A session"));
                }
            },
            _ = changes.changed() => {}
            () = tokio::time::sleep(Duration::from_secs(left)) => {
                return Some(refused("the ticket ran out"));
            }
        }
    }
}

enum SharedBoardState {
    Ready(SharedBoard),
    Paused,
    Gone,
}

#[cfg(test)]
pub(super) fn shared_board_for_test(
    core: &Core,
    org: &str,
    member: &str,
    project: &str,
) -> Option<SharedBoard> {
    match shared_board_state(core, org, member, project) {
        SharedBoardState::Ready(board) => Some(board),
        SharedBoardState::Paused | SharedBoardState::Gone => None,
    }
}

fn shared_board_state(core: &Core, org: &str, member: &str, project: &str) -> SharedBoardState {
    let Some((folder, child)) = shared_folder(core, org, project) else {
        return SharedBoardState::Gone;
    };
    if shares::paused(core, &folder) {
        return SharedBoardState::Paused;
    }
    let tasks: Vec<TaskRow> = (board::task_rows(core, &folder).into_iter())
        .filter_map(|row| crossing(core, row))
        .collect();
    let decisions = (super::super::memory::spec::own_standing_decisions(core, &folder).into_iter())
        .filter(|decision| !may_hold_secret(&decision.says()))
        .map(|decision| SharedDecision {
            id: decision.id,
            says: decision.says(),
            why: decision.why.filter(|why| !may_hold_secret(why)),
            agent: (decision.learned.agent.is_some())
                .then_some(decision.learned.name)
                .flatten(),
            person: decision.learned.person,
            at: decision.learned.at,
        })
        .collect();
    let active = active_intents(core, &folder, child.as_ref(), &tasks);
    let stopped = core.harness().mailbox.asks.teammates.stopped(&folder);
    let trusted = !stopped.everyone
        && !stopped.people.contains_key(member)
        && core
            .harness()
            .mailbox
            .asks
            .teammates
            .is_trusted(org, member);
    let batons = if trusted {
        super::super::batons::shared_batons_for(core, &folder)
    } else {
        Vec::new()
    };
    SharedBoardState::Ready(SharedBoard {
        tasks,
        decisions,
        active,
        batons,
    })
}

pub(crate) fn active_intents_for(
    core: &Core,
    folder: &str,
    child: Option<&ChildRepo>,
) -> Vec<SharedAgentIntent> {
    let tasks: Vec<TaskRow> = (board::task_rows(core, folder).into_iter())
        .filter_map(|row| crossing(core, row))
        .collect();
    active_intents(core, folder, child, &tasks)
}

pub(crate) fn child_folder(folder: &str, child: Option<&ChildRepo>) -> Option<String> {
    let child = child?;
    Some(
        Path::new(folder)
            .join(&child.rel_path)
            .to_string_lossy()
            .into_owned(),
    )
}

fn active_intents(
    core: &Core,
    folder: &str,
    child: Option<&ChildRepo>,
    tasks: &[TaskRow],
) -> Vec<SharedAgentIntent> {
    let child_dir = child_folder(folder, child);
    let child_tasks: Vec<TaskRow> = child_dir
        .as_deref()
        .map(|dir| {
            board::task_rows(core, dir)
                .into_iter()
                .filter_map(|row| crossing(core, row))
                .collect()
        })
        .unwrap_or_default();
    let mut agents: Vec<_> = (roster::listed(core).into_iter())
        .filter(|agent| {
            (agent.project == folder
                || child_dir.as_deref().is_some_and(|dir| agent.project == dir))
                && agent.reach != Reach::Stopped
                && agent.reach != Reach::Remote
        })
        .collect();
    agents.sort_by_key(|one| std::cmp::Reverse(one.active_at));

    let prefix = child.map(|c| format!("{}/", c.rel_path.trim_end_matches('/')));
    let mut out = Vec::new();
    for agent in agents {
        if out.len() >= MAX_ACTIVE_AGENTS {
            break;
        }
        let in_child_dir = child_dir.as_deref().is_some_and(|dir| agent.project == dir);
        let paths = if in_child_dir {
            agent_edit_paths(core, &agent.project, &agent.agent_id)
                .into_iter()
                .take(MAX_INTENT_PATHS)
                .collect()
        } else {
            let all_paths = agent_edit_paths(core, folder, &agent.agent_id);
            match &prefix {
                Some(prefix) => {
                    let scoped: Vec<String> = (all_paths.iter())
                        .filter_map(|path| path.strip_prefix(prefix).map(str::to_owned))
                        .take(MAX_INTENT_PATHS)
                        .collect();
                    if scoped.is_empty()
                        && !all_paths.is_empty()
                        && !chief::is_chief(core, &agent.agent_id)
                    {
                        continue;
                    }
                    scoped
                }
                None => all_paths.into_iter().take(MAX_INTENT_PATHS).collect(),
            }
        };
        let title = agent
            .title
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty() && !may_hold_secret(text))
            .map(str::to_owned);
        let held_title = tasks
            .iter()
            .chain(child_tasks.iter())
            .find(|row| {
                row.holder
                    .as_ref()
                    .is_some_and(|holder| holder.agent_id == agent.agent_id)
            })
            .map(|row| row.title.clone());
        let intent = held_title.or_else(|| title.clone());
        if intent.is_none() && paths.is_empty() && !chief::is_chief(core, &agent.agent_id) {
            continue;
        }
        let name = agent.name.unwrap_or(agent.agent_id);
        out.push(SharedAgentIntent {
            agent: name,
            title,
            intent,
            paths,
            repo: child.map(|c| c.name.clone()),
        });
    }
    out
}

pub(crate) fn agent_edit_paths(core: &Core, folder: &str, agent_id: &str) -> Vec<String> {
    let Ok(filter) = serde_json::from_value(json!({ "project": folder, "agentId": agent_id }))
    else {
        return Vec::new();
    };
    let root = Path::new(folder);
    let mut paths: Vec<String> = (core.edits().read(folder, &filter).into_iter())
        .filter_map(|edit| {
            let path = Path::new(&edit.path);
            let rel = path
                .strip_prefix(root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let rel = rel.trim_start_matches("./").to_owned();
            (!rel.is_empty() && !may_hold_secret(&rel)).then_some(rel)
        })
        .collect();
    paths.sort_unstable();
    paths.dedup();
    paths
}

pub(crate) fn shared_folder(
    core: &Core,
    org: &str,
    project: &str,
) -> Option<(String, Option<ChildRepo>)> {
    let mut child_match = None;
    for known in core.workspaces().projects() {
        if core.hosts().copies.home_of(core, &known).is_some() {
            continue;
        }
        let folder = known.path.to_string_lossy().into_owned();
        if shares::shared_with(core, &folder).as_deref() != Some(org) {
            continue;
        }
        match shares::match_share_key(core, &known.path, project) {
            Some(target) if target.child.is_none() => return Some((folder, None)),
            Some(target) if child_match.is_none() => child_match = Some((folder, target.child)),
            _ => {}
        }
    }
    child_match
}

fn crossing(core: &Core, mut row: TaskRow) -> Option<TaskRow> {
    if may_hold_secret(&row.title) {
        return None;
    }
    if let Some(holder) = row.holder.as_mut() {
        let now = core.agent_now(&holder.agent_id);
        if now.open() {
            holder.cli = now.cli();
        } else {
            row.holder = None;
        }
    }
    if let Some(dropped) = row.dropped.as_mut() {
        if may_hold_secret(&dropped.why) {
            dropped.why.clear();
        }
        dropped.instead = dropped
            .instead
            .take()
            .filter(|title| !may_hold_secret(title));
    }
    if let Some(proof) = row.proof.as_mut() {
        if may_hold_secret(&proof.label) {
            proof.label.clear();
        }
    }
    if let Some(standing) = row.standing.as_mut() {
        standing.last_run_summary = standing
            .last_run_summary
            .take()
            .filter(|text| !text.trim().is_empty() && !may_hold_secret(text));
    }
    if let Some(sikemux_view::task_list::TaskFact::LastRun { summary, .. }) = row.fact.as_mut() {
        *summary = summary
            .take()
            .filter(|text| !text.trim().is_empty() && !may_hold_secret(text));
    }
    row.summary = row
        .summary
        .take()
        .filter(|text| !text.trim().is_empty() && !may_hold_secret(text));
    row.result = row
        .result
        .take()
        .filter(|text| !text.trim().is_empty() && !may_hold_secret(text));
    row.group = row
        .group
        .take()
        .filter(|text| !text.trim().is_empty() && !may_hold_secret(text));
    row.stage = row
        .stage
        .take()
        .filter(|text| !text.trim().is_empty() && !may_hold_secret(text));
    row.external_url = row.external_url.take().filter(|url| {
        (url.starts_with("https://") || url.starts_with("http://")) && !may_hold_secret(url)
    });
    Some(row)
}
