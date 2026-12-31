//! What the core gives the modules it stands on to call: each thing they ask of the features
//! built over them, as those features do it.

use crate::server::board_state::BoardParts;
use crate::server::changed::ChangedCore;
use crate::server::chat_state::ChatParts;
use crate::server::parts::PartCore;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::serving::{ServeCore, ServeParts};
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
use sikemux_wire::protocol::{AgentState, Event, SessionId};

use super::above::Above;
use super::access::Rule;
use super::activity::{Activity, ActivityCore};
use super::changed::{Topic, What};
use super::device_view::DeviceViewCore;
use super::notify::Signal;
use super::parts::Parts;
use super::session::{self, Session};
use super::spawn::{self, Ending};
use std::path::PathBuf;

use sikemux_view::prefs::{Belongs, PreferenceChange};
use sikemux_view::turn::TurnPhase;

use super::activity_log::{transcript_of, Place};
use super::board_above::BoardAbove;
use super::chat_above::ChatAbove;
use super::launching;
use super::notch;
use super::remote_above::RemoteAbove;
use super::repo_above::RepoAbove;
use super::roster;
use super::workspace_above::WorkspaceAbove;
use super::ServerCore;
use super::{
    about, auto_classifier, backdrop, board, calls, chat, chief, codehost, git, goal_summary,
    harness, hosts, lifecycle, messages, pins, requests, session_watch, ssh, tasks, themes,
    triggers, upgrade, worktree, Core, CoreResult,
};
use super::{
    finished, followed_releases, hooks, inbox, mods, org_routes, shares, stash, swarm_safety,
};
use serde_json::Value;
use sikemux_wire::protocol::ChatLaunch;

use super::chat::Chat;
use super::edits;
use super::tools;

use super::{
    account_calls, agent_accounts, memory, person_calls, plugins, ports, questions, saved,
    team_told, turn_state,
};
use crate::launch::named_account;

pub(super) fn above() -> Above {
    Above {
        terminal_colors: |core| core.look().terminal_colors(),
        ports_changed: |core| core.ports().changed(),
        ssh_moved: ssh::moved,
        task_ended,
        agent_exited,
        agent_moved,
        view_due: |core| core.device_view().mark_due(),
        agents_moved,
        view_moved,
        told: |core, event| {
            if let Some(signal) = signal_of(event) {
                core.notify().send(signal);
            }
        },
        frozen_request: |core, peer, sikemux_binary, payload, writer| {
            Box::pin(upgrade::answer(core, peer, sikemux_binary, payload, writer))
        },
        send_device_view: |core, client| core.send_device_view(client),
        run_requests: |core, client, queue| Box::pin(requests::run(core, client, queue)),
        client_joined: |core| core.view_watched(),
        client_gone: |core, client| core.tell_parts_client_gone(client),
        task_output_noticed: harness::note_output,
        admit: requests::admit,
        write_to_program: requests::write_to_program,
    }
}

pub(super) fn workspace_above() -> WorkspaceAbove {
    WorkspaceAbove {
        projects_changed: git::follow_projects,
        repo_paths_released: release_repo_paths,
        project_removed: |core, path| {
            pins::project_removed(core, path);
            shares::project_removed(core, path);
            if let (Some(core), Some(runtime)) = (core.arc(), core.runtime()) {
                let project = path.to_owned();
                runtime.spawn(async move {
                    harness::stop_runs(&core, harness::RunSelector::of_project(&project)).await;
                });
            }
        },
        code_hosts_picked: |core, path| {
            git::read_hosts(core, vec![path.to_owned()]);
            codehost::picked(core, path);
        },
        agent_closing: |core, agent| {
            super::now::asks::closing(core, &agent.id);
            triggers::pause(core, &agent.id, core.workspaces().held_chat(agent));
            core.chats().handoffs.forget(&agent.id);
        },
        agent_closed: |core, agent_id| {
            chat::rotation::forget(core, agent_id);
            memory::agent_closed(core, agent_id);
            finished::moved(core);
            messages::group::close_member_and_notify(core, agent_id);
            messages::recheck_calm_for_child(core, agent_id);
            core.line().agent_closed(core, agent_id);
            swarm_safety::forget_agent(core, agent_id);
            auto_classifier::reset_turn_breaker(core, agent_id);
            core.egress_proxy().revoke_agent(agent_id);
            core.hosts().browser_routes.forget_agent(agent_id);
            launching::clear_temp(core, agent_id);
            crate::spill::close_session(agent_id);
        },
        worktrees_closed: worktree::build_output::closed,
        title_moved: hosts::route::rows_moved,
        chat_titled: goal_summary::chat_titled,
        agents_gone,
        settled: |core| {
            triggers::resume(core);
            session_watch::follow(core);
            finished::moved(core);
        },
        foreign_agents: |core| core.hosts().team.ids(),
        chat_draft_changed: |core, agent| {
            if let Some(feed) = core.chats().heard(agent) {
                feed.set_draft(core.drafts().chat_draft(agent));
            }
        },
        question_keeps_picture: |core, path| core.harness().questions.keeps_picture(path),
        open_chats: |core| core.chats().list(),
        held_chats: |core| core.triggers().held(),
        workspace_view: |core| core.workspace_view(),
        agents_shown: |core, agent_ids, focused, draws_terminals| {
            if draws_terminals {
                launching::show_terminals(core, agent_ids);
            }
            chief::on_screen(core, agent_ids, focused);
            finished::moved(core);
        },
        chat_agents: |core| core.chats().ids(),
        open_chat_agents: |core| core.chats().open_ids(),
        permit: |core, peer, needs| core.permit(peer, needs),
        chat_place,
        preference_changed,
        shown_preferences: |core| core.shown_preferences(),
        project_org: shares::project_org,
        org_keys_changed: org_routes::sweep,
        draft_abandoned: |core, key, dwell_ms| {
            core.work_graph()
                .record_draft_abandoned(core, key, dwell_ms);
        },
        enforce_permission_mode_switch: |core, agent_id, mode| {
            match super::yolo_policy::enforce_mode_switch(core, agent_id, mode) {
                sikemux_drivers::policy::YoloDecision::Allowed => Ok(()),
                sikemux_drivers::policy::YoloDecision::Denied { reason } => Err(reason),
            }
        },
        enforce_launch_permission_mode: super::yolo_policy::enforce_launch_for_project,
    }
}

pub(crate) fn release_repo_paths(core: &Core, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let kept = core.workspaces().tracked_canonical_set();
    for path in paths {
        let canonical = sikemux_process::files::real_path(&path).unwrap_or_else(|_| path.clone());
        if kept.contains(&canonical) {
            continue;
        }
        let worktrees = worktree::worktrees_folder(&path);
        git::pause_project(core, &path, &worktrees);
        super::project_files::forget_prefix(&path, &worktrees);
        if let Some(core_arc) = core.arc() {
            super::open_files::unwatch_prefix(&core_arc, &path, &worktrees);
        }
        if let Some(runtime) = core.runtime() {
            let (root, wt) = (path.clone(), worktrees);
            runtime.spawn(async move {
                super::lsp::stop_prefix(&root, &wt).await;
            });
        }
    }
}

fn chat_place(core: &Core, agent_id: &str) -> Option<Place> {
    let chat = core.chats().get(agent_id)?;
    let launch = chat.current_launch();
    let home = named_account(&launch.provider, &launch.env).map(PathBuf::from);
    let session = chat.feed.start().map(|start| start.session_id);
    Some(Place {
        transcript: transcript_of(&launch.provider, session, home.as_deref()),
        cwd: launch.cwd.to_string_lossy().into_owned(),
        agent: launch.provider,
        chat: agent_id.to_owned(),
        account: launch.account.map(|account| account.id).unwrap_or_default(),
    })
}

fn preference_changed(core: &Core, change: &PreferenceChange) -> CoreResult<()> {
    match change {
        PreferenceChange::Notch(_) => notch::follow(core),
        PreferenceChange::UpdateChannel(_) | PreferenceChange::UpdateWhenIdle(_) => {
            super::updates::follow_when_idle(core);
            followed_releases::tell(core);
        }
        PreferenceChange::PaneBackdrop(_) | PreferenceChange::PaneImage(_) => {
            backdrop::follow(core)
        }
        PreferenceChange::PaneImageFollowsOmarchy(_) => {
            themes::follow_omarchy_background(core);
            backdrop::follow(core);
        }
        PreferenceChange::OnboardingComplete(_) => {
            about::introduced(core)?;
            core.usage_wake().notify_one();
            core.changed(What::Read(Topic::Plugins));
        }
        PreferenceChange::ShareUsageData(_) => core.usage_wake().notify_one(),
        PreferenceChange::SwarmMaxWorkers(_)
        | PreferenceChange::SwarmSpendWarnUsd(_)
        | PreferenceChange::SwarmSpendLimitUsd(_) => swarm_safety::preference_changed(core, change),
        _ => {}
    }
    if change.belongs() == Belongs::Person
        || matches!(change, PreferenceChange::SyncAcrossHosts(true))
    {
        core.mods().personal_changed();
    }
    core.theme_changed();
    Ok(())
}

fn account_with_room(
    core: &Core,
    provider: &str,
    launch: &ChatLaunch,
    person: bool,
    among: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let chat = agent_accounts::Placing {
        model: launch.model.clone(),
        person,
        cwd: Some(launch.cwd.clone()),
    };
    agent_accounts::placement(
        &core.workspaces().accounts().unwrap_or_default(),
        provider,
        &chat,
        |profile| among(&profile.id),
    )
    .map(|placed| placed.id)
}

fn tool_updated(core: &Core, chat: &Chat, update: &Value) {
    core.line().tool_update(chat.agent_id(), update);
    if core
        .collisions()
        .saw(chat.agent_id(), &chat.launch.cwd, update)
    {
        core.edits().command_began(chat.agent_id());
    }
    let noted = (chat.edits.downcast_ref::<edits::Open>()).and_then(|open| open.note(update));
    if let Some((tool_call_id, changes)) = noted {
        core.edits().record(chat, tool_call_id, changes);
        super::peer::changed(core);
    }
}

pub(crate) fn agents_gone(core: &Core, gone: &[&String]) {
    for agent_id in gone {
        core.chats().close(agent_id);
    }
    let sessions: Vec<_> = core
        .all_sessions()
        .into_iter()
        .filter(|session| {
            !session.is_task()
                && session
                    .agent
                    .as_ref()
                    .is_some_and(|agent| gone.iter().any(|id| id.as_str() == agent.agent_id()))
        })
        .collect();
    for session in &sessions {
        session.mark_killed();
        core.remove_session(session);
    }
    super::layout::agents_gone(core, gone);
    hosts::route::closed(core, gone);
    pins::agents_closed(core, gone);
    if !sessions.is_empty() {
        if let (Some(killing), Some(runtime)) = (core.arc(), core.runtime()) {
            runtime.spawn_blocking(move || {
                for session in sessions {
                    session::kill(&killing, &session);
                }
            });
        } else {
            for session in &sessions {
                session::kill(core, session);
            }
        }
    }
    if let (Some(core), Some(runtime), false) = (core.arc(), core.runtime(), gone.is_empty()) {
        let gone: Vec<String> = gone.iter().map(|agent_id| (*agent_id).clone()).collect();
        runtime.spawn(async move {
            for agent_id in gone {
                harness::stop_runs(&core, harness::RunSelector::of_agent(&agent_id)).await;
            }
        });
    }
}

pub(super) fn chat_above() -> ChatAbove {
    ChatAbove {
        note_activity: |core, agent_id, activity| core.note_activity(agent_id, activity),
        note_ending: |core, agent_id, ending| {
            super::peer_a2a::on_agent_turn_ended(core, agent_id, &ending);
            core.note_ending(agent_id, ending);
        },
        note_agent_gone: |core, agent_id| core.note_agent_gone(agent_id),
        spend_reported: swarm_safety::record_reported_cost,
        chat_infos: |core| core.chat_infos(),
        session_infos: |core| core.session_infos(),
        board_wake: |core| core.boards().wake.now(),
        inbox_not_retrying: |core, agent_id| core.inbox().not_retrying(agent_id),
        inbox_failed: |core, agent_id, said, fault, kind| {
            core.inbox().failed(agent_id, said, fault, kind)
        },
        letter_returned: |core, agent_id, text| {
            let seq = core.chats().get(agent_id).map(|chat| chat.turn_seq());
            core.harness().mailbox.returned(agent_id, text, seq);
        },
        stopped_by_agent: |core, agent_id| core.inbox().stopped_by(agent_id).is_some(),
        tool_updated,
        new_token: tools::new_token,
        gifs_enabled: shares::gifs_enabled,
        evaluate_auto_permission: auto_classifier::evaluate_driver_permission,
        auto_classifier_human_turn: auto_classifier::reset_turn_breaker,
        chat_opened_or_messaged: |core, agent_id, harness| {
            core.work_graph()
                .note_chat_opened_or_messaged(core, agent_id, harness);
        },
        executor_switched: |core,
                            agent_id,
                            kind,
                            from_provider,
                            to_provider,
                            from_model,
                            to_model| {
            let Some(switch_kind) = (match kind {
                "model" => Some(super::work_graph::ExecutorSwitchKind::Model),
                "account" => Some(super::work_graph::ExecutorSwitchKind::Account),
                "harness" => Some(super::work_graph::ExecutorSwitchKind::Harness),
                _ => None,
            }) else {
                return;
            };
            if kind == "account" {
                core.inbox().moved(agent_id);
                account_calls::moved(core);
            }
            core.work_graph().record_executor_switched(
                core,
                agent_id,
                switch_kind,
                from_provider,
                to_provider,
                from_model,
                to_model,
            );
        },
        permission_policy_lock: super::yolo_policy::permission_policy_lock,
        enforce_permission_mode_switch: |core, agent_id, mode| {
            match super::yolo_policy::enforce_mode_switch(core, agent_id, mode) {
                sikemux_drivers::policy::YoloDecision::Allowed => Ok(()),
                sikemux_drivers::policy::YoloDecision::Denied { reason } => Err(reason),
            }
        },
        enforce_config_mode_switch: |core, agent_id, config_id, value| {
            match super::yolo_policy::enforce_config_mode_switch(core, agent_id, config_id, value) {
                sikemux_drivers::policy::YoloDecision::Allowed => Ok(()),
                sikemux_drivers::policy::YoloDecision::Denied { reason } => Err(reason),
            }
        },
        new_edits: || Box::<edits::Open>::default(),
        account_with_room,
        refill_at_limit: |core, provider, launch| {
            Box::pin(agent_accounts::refill_at_limit(core, provider, launch))
        },
        other_agent_with_room: agent_accounts::other_agent_with_room,
        turn_told: turn_state::told,
        permit_elsewhere: |core, agent_id, request_id, option_id| {
            let Some(worker) = core.hosts().team.get(agent_id) else {
                return false;
            };
            hosts::route::permit(core, &worker, request_id, option_id);
            true
        },
        checkout_environment: |core, folder| {
            (ports::checkout::here(core, folder))
                .map(|here| here.environment())
                .unwrap_or_default()
        },
        locate_saved: saved::locate,
        note_elsewhere: team_told::note_elsewhere,
        mention_elsewhere,
        find_elsewhere: |core, caller, agent_id| {
            Box::pin(super::hosts::peers::find(core, caller, "", agent_id, false))
        },
        open_work: team_told::open_work,
        carryover_working_state: team_told::carryover_working_state,
        carryover_assets: team_told::carryover_assets,
        handoff_files: inbox::handoff_files,
        start_saved: |core, agent_id, waits| {
            Box::pin(launching::start_saved(core, agent_id, waits))
        },
        restart_untracked: |core, plan| Box::pin(launching::restart_untracked(core, plan)),
        ensure_running: |core, agent_id, waits| {
            Box::pin(lifecycle::ensure_running(core, agent_id, waits))
        },
        wake_chat: |core, agent_id| Box::pin(launching::wake_chat(core, agent_id)),
        start_new: |core, choice| {
            Box::pin(async move {
                let (agent_id, _) = launching::start_new(core, None, choice).await?;
                Ok(agent_id)
            })
        },
        own_home: |core, launch| Box::pin(launching::own_home(core, launch)),
        tool_instructions: |core, provider, agent_id, cwd| {
            Box::pin(launching::tool_instructions(core, provider, agent_id, cwd))
        },
        turn_digest: |core, agent, carries_carryover| {
            Box::pin(async move {
                let mut context = chief::digest(core, agent, carries_carryover).await;
                context.extend(messages::calm_reports(core, agent));
                context.extend(super::tool_wal::reconciliation_context(core, agent));
                context
            })
        },
        calm_reports: messages::calm_reports,
        artifact_context: harness::pages::artifact_context,
        turn_picture_path: |core, id| core.pictures().file_of(id),
        turn_digest_result: |core, agent, ok| {
            chief::digest_delivered(core, agent, ok);
            core.tool_wal().confirm_directive_delivered(agent, ok);
        },
        agent_accounts_note_live: agent_accounts::note_live,
        board_standing_since: memory::spec::standing_since,
        memory_after_compaction: memory::after_compaction,
        chief_compaction_continuity: team_told::chief_compaction_continuity,
        memory_for_chat: memory::for_chat,
        memory_revision: memory::revision,
        memory_delta: memory::delta_since,
        memory_jit: memory::jit_for_text,
        questions_ask_for_dialog: questions::ask_for_dialog,
        turn_state_now: turn_state::now,
        agent_accounts_turn_ended: agent_accounts::turn_ended,
        board_take_note: board::chat_goal::take_note,
        questions_open_calls: questions::open_calls,
        memory_take_removed: memory::take_removed_note,
        memory_chat_ready: memory::chat_ready,
        chief_brief: chief::brief,
        chief_chat_ready: chief::chat_ready,
        feed_moved: |core, agent, from, to| {
            chief::feed_moved(core, agent, from, to);
            memory::feed_moved(core, agent, from, to);
        },
        kept_feed_taken_up: |core, agent, feed| {
            chief::rows_missing(core, agent, feed);
            memory::rules_missing(core, agent, feed);
        },
        chief_person_wrote: chief::person_wrote,
        person_calls_replied: |core, agent_id, context| {
            for item in context {
                if let Some(call_id) = item.uri.strip_prefix(sikemux_view::chat::CALL_URI) {
                    let call_id = call_id.trim();
                    if !call_id.is_empty() {
                        questions::note_replied(core, call_id, agent_id);
                    }
                }
            }
        },
        hosts_rows_moved: hosts::route::rows_moved,
        launching_own_tools: launching::own_tools,
        messages_from_person: messages::from_person,
        messages_seed: messages::seed,
        messages_person_wrote: messages::person_wrote,
        now_person_asked: super::now::asks::asked,
        messages_used_tool: messages::used_tool,
        messages_worked: messages::worked,
        plugins_agent_environment: plugins::agent_environment,
        questions_ask_from_cli: questions::ask_from_cli,
        questions_reply_read: questions::reply_read,
        questions_withdraw_dialogs: questions::withdraw_dialogs,
        triggers_seed: triggers::seed,
    }
}

pub(super) fn remote_above() -> RemoteAbove {
    RemoteAbove {
        hosts_retry_now: |core| {
            core.hosts().retry_now();
            super::peer::wake(core);
        },
        hosts_device_connected: hosts::device_connected,
        page_shares_retry_now: harness::pages::network_back,
        triggers_wake: |core| {
            core.triggers().wake.now();
            core.triggers().mail_wake.notify_waiters();
        },
        page_shares_signed_in: harness::pages::signed_in,
        hosts_wake: |core| {
            core.hosts().wake.now();
            super::peer::wake(core);
        },
        hosts_relink: |core| core.hosts().relink.now(),
        serve_link: |core, server, connection| Box::pin(hosts::serve(core, server, connection)),
        serve_peer: |core, server_id, connection| {
            Box::pin(super::peer::serve(core, server_id, connection))
        },
        host_look: backdrop::host_look,
        forget_hosts_off_account: hosts::account::forget_hosts_off_account_on,
        host_rows: hosts::rows,
        linked_hosts: hosts::views,
        account_changed: |core| {
            super::org_spaces::link(core);
            super::org_catalog::sync::wake(core);
            core.changed(What::View);
        },
        catalog_changed: |core| super::org_catalog::sync::wake(core),
        autonomy_policies_changed: super::yolo_policy::reconcile_live_chats,
        check_updates_soon: |core| core.updates().check_soon(),
        vault_books: |core| {
            (core.config().plugins)
                .map(|plugins::Provided(plugins)| plugins.vault_books())
                .unwrap_or_default()
        },
        account_heard: |core, events| {
            stash::heard(core, events);
            mods::heard(core, events);
            super::agent_vault::personal::heard(core, events);
        },
        vault_left: super::agent_vault::personal::left,
        shares_heard: |core, registry| {
            if let Some(registry) = registry {
                super::peer::note_registry(core, registry);
            }
            super::peer::heard(core);
            super::memory::shares_changed(core);
        },
        dead_drop_ready: super::peer_a2a::dead_drop_ready,
        ask_inbox_changed: super::ask_inbox::on_live_receipts,
        ask_inbox_device_added: super::ask_inbox::on_device_added,
        presence_heard: super::peer::note_member_online,
        account_catch_up: |core| {
            stash::catch_up(core);
            mods::catch_up(core);
            followed_releases::tell(core);
            harness::pages::signed_in(core);
        },
        inbox_told: inbox::told,
        activity_glance: |core| {
            let (chats, sessions) = core.ranked_infos();
            inbox::view(core, &chats, &sessions).glance
        },
        waits_on_answer: |core, agent_id| {
            core.harness().questions.waits_on_answer(agent_id)
                || core.agent_vault().has_open_for(agent_id)
                || core.bug_reports().has_open_for(agent_id)
                || super::sign_in_asks::waiting(core, agent_id).is_some()
        },
        hooks_connect: hooks::connect,
        hosts_halt: hosts::halt,
        hosts_halt_host: hosts::halt_host,
        hosts_unlink: hosts::unlink,
        hosts_admitted: hosts::admitted::post,
        hosts_remove_device: hosts::admitted::post_removed,
        hosts_unlinked: hosts::unlinked,
        person_calls_asked_by: |core, id| {
            person_calls::asked_by(core, id).map(|call| super::call_desks::placed(core, call))
        },
        person_calls_open_call: |core, id| {
            person_calls::open_call(core, id).map(|call| super::call_desks::placed(core, call))
        },
        person_calls_raised_open: |core| {
            let mut calls = person_calls::raised_open(core);
            super::call_desks::place(core, &mut calls);
            calls
        },
        turn_state_set_a_wake: turn_state::set_a_wake,
        attention_allows_push: |core, call, now| {
            core.attention()
                .allows_push(call, person_calls::taste_answered_today(core, now), now)
        },
        attention_quiet_now: |core, now| core.attention().is_quiet_at(now),
        attention_mute_completion_pushes: |core| {
            core.attention().policy().mute_non_urgent_completion_pushes
        },
        attention_note_quiet_held: |core| core.attention().note_quiet_hours_held(None),
        tailscale_bind_ips: |core| core.tailscale().bind_ips(),
        tailscale_check_peer: |core, connection| {
            Box::pin(async move {
                let paths = connection.paths();
                let selected = paths.iter().find(|path| path.is_selected());
                let remote_addr = match selected {
                    Some(path) if path.is_relay() => {
                        return Err(
                            "This host only accepts direct connections over Tailscale".to_owned()
                        );
                    }
                    Some(path) => match path.remote_addr() {
                        iroh::TransportAddr::Ip(addr) => Some(*addr),
                        _ => None,
                    },
                    None => paths.iter().find_map(|path| match path.remote_addr() {
                        iroh::TransportAddr::Ip(addr) => Some(*addr),
                        _ => None,
                    }),
                };
                let Some(remote_addr) = remote_addr else {
                    return Err(
                        "This host only accepts direct connections over Tailscale".to_owned()
                    );
                };
                core.tailscale().verify_same_user(remote_addr).await
            })
        },
    }
}

pub(super) fn repo_above() -> RepoAbove {
    RepoAbove {
        board_project_at: board::project_at,
        chief_all: chief::all,
        questions_cli_of: questions::cli_of,
        roster_listed: roster::listed,
        messages_from_sikemux: |core, to, text| Box::pin(messages::from_sikemux(core, to, text)),
        messages_for_person: |core, to, text| Box::pin(messages::for_person(core, to, text)),
        messages_for_person_waiting: |core, to, text| {
            Box::pin(messages::for_person_waiting(core, to, text))
        },
        messages_work_from_sikemux: |core, to, text, why| {
            Box::pin(messages::work_from_sikemux(core, to, text, why))
        },
        messages_tell_lead: messages::report_land,
        messages_reachable: |core, to| Box::pin(messages::reachable(core, to)),
        messages_reopened: |core, to| Box::pin(messages::reopened(core, to)),
        hosts_land_at_lead: super::hosts::spawn::land_at_lead,
        foreign_status: |core, agent| core.hosts().team.get(agent).map(|foreign| foreign.status),
        agent_leads: |core, agent| {
            let mut leads = Vec::new();
            let mut seen = std::collections::HashSet::from([agent.to_owned()]);
            let mut current = agent.to_owned();
            while let Some(parent) = core
                .names()
                .direct_lead(&current)
                .or_else(|| core.hosts().team.lead_of(&current))
            {
                if !seen.insert(parent.clone()) {
                    break;
                }
                leads.push(parent.clone());
                current = parent;
            }
            leads
        },
        knows_foreign_agent: |core, agent| core.hosts().team.knows(agent),
        agent_is_active: |core, agent| {
            let open = core.open_agents();
            if core.names().still_open(agent, &open) {
                return true;
            }
            if let Some(foreign) = core.hosts().team.get(agent) {
                return core.hosts().is_connected(&foreign.host);
            }
            core.names().is_active_elsewhere(agent)
        },
        turn_state_wrote: turn_state::wrote,
        pushed: finished::moved,
        triggers_pushed: triggers::pushed,
        turn_state_done_at: |core, agent| {
            turn_state::now(core, agent)
                .filter(|turn| turn.state == TurnPhase::Done && turn.call.is_none())
                .map(|turn| turn.since)
        },
        turn_state_committed: |core, agent| {
            core.inbox().committed(agent);
            turn_state::read_work(core, agent);
        },
        pictures_checked: |core, project, covered| {
            for (agent, turn) in core.inbox().showing(project, covered) {
                super::pictures::take(core, &agent, project, turn);
            }
        },
        questions_waits_on_answer: |core, agent| {
            core.harness().questions.waits_on_answer(agent)
                || core.agent_vault().has_open_for(agent)
                || core.bug_reports().has_open_for(agent)
                || super::sign_in_asks::waiting(core, agent).is_some()
        },
        mail_waiting: |core, agent| core.harness().mailbox.has_waiting(agent),
        board_agent_result: |core, agent| {
            board::agent_card(core, agent).and_then(|card| card.result)
        },
        tasks_module_tests: |core, project| Box::pin(tasks::module_tests(core, project)),
        launching_start_agent: |core, agent| {
            Box::pin(async move {
                launching::start_agent(core, None, agent, false)
                    .await
                    .map(drop)
            })
        },
        harness_running_in: |core, folder| core.harness().running_in(folder),
        host_note: |core, what| core.host_watch().note(what),
        running_sessions: |core| core.running_sessions(),
        saved_locate: saved::locate,
        triggers_waiting_on_ci: triggers::waiting_on_ci,
        triggers_ci_moved: triggers::ci_moved,
        hooks_register: |core| {
            Box::pin(async move {
                let added = super::hooks::register_hook(core).await?;
                Ok(super::repo_above::NewHook {
                    id: added.hook_id,
                    url: added.url,
                })
            })
        },
        hooks_remove: |core, hook_id| Box::pin(super::hooks::remove_hook(core, hook_id)),
        git_pending_pulls: git::pending_pulls,
        git_ci_moved: git::ci_moved,
        board_landed_set: board::landed_set,
        board_person_settings: |core, params| Box::pin(board::person_settings(core, params)),
        board_landing: board::landing,
        board_ci_ruled: board::ci_ruled,
        board_ci_card: board::ci_card,
        board_check_passed: board::check_passed,
        board_record_receipt: |core, project, input| {
            let host_key = core
                .servers()
                .any_host_key()
                .map(|key| key.public().to_string());
            let mut new = board::verifier::NewReceipt::command(
                input.kind,
                input.tier,
                input.command,
                input.exit_code,
                input.tree_hash,
            );
            new.commit = input.commit;
            new.agents = input.agents;
            new.host_key = host_key;
            new.duration_ms = input.duration_ms;
            new.output_excerpt = input.output_excerpt;
            board::verifier::record(core, project, new);
        },
        board_committed: board::committed,
        harness_note_repository: |core, project, kind| {
            core.harness().note_repository(project, kind)
        },
        questions_is_open: |core, id| core.harness().questions.is_open(id),
        questions_answer: |core, params| Box::pin(questions::answer(core, params)),
        questions_answer_all: |core, params| Box::pin(questions::answer_all(core, params)),
        plugins_caller_of: plugins::caller_of,
        accounts_call_answered: |core, call, key| {
            Box::pin(account_calls::answered(core, call, key))
        },
        memory_call_answered: super::memory::waiting_answered,
        teammate_trust_call_answered: super::teammate_asks::trust_call_answered,
        teammate_work_request_answered: |core, call, key, typed| {
            Box::pin(super::peer_work::work_request_call_answered(
                core, call, key, typed,
            ))
        },
        org_project_request_call_answered: |core, call, key, typed| {
            Box::pin(
                super::org_catalog::requests::org_project_request_call_answered(
                    core, call, key, typed,
                ),
            )
        },
        memory_land_diff: memory::on_land_diff,
        peer_reply_forwarded_ask: super::peer_send::reply_forwarded_ask,
        peer_cancel_forwarded_ask: super::peer_send::cancel_forwarded_ask_async,
        board_ask_snooze_changed: |core, project, task_id, ask_id| {
            board::on_ask_snooze_changed(core, project, task_id, ask_id);
        },
        person_calls_updating_recovered: questions::notify_updating_recovered,
        check_override: |core, work_id, harness, check_kind| {
            core.work_graph()
                .record_check_override(core, work_id, harness, check_kind);
        },
        ask_settled: |core,
                      ask_id,
                      work_id,
                      harness,
                      waited_ms,
                      withdrawn,
                      picked_first,
                      had_choices,
                      evidence_expanded,
                      asker_id| {
            if !withdrawn && !asker_id.is_empty() {
                core.work_graph().clear_work_view_for_agent(asker_id);
            }
            core.work_graph().record_ask_settled(
                core,
                ask_id,
                work_id,
                harness,
                waited_ms,
                withdrawn,
                picked_first,
                had_choices,
                evidence_expanded,
            );
        },
    }
}

pub(super) fn board_above() -> BoardAbove {
    BoardAbove {
        person_name: memory::moving::first_name,
        memory_brief: memory::brief,
        memory_decision_changed: memory::spec::on_board_decisions_changed,
        messages_from_board: |core, to, text, note| {
            Box::pin(messages::from_board(core, to, text, note))
        },
        messages_reopening: |core, to, text, note| {
            Box::pin(async move {
                let reached = messages::reopened(core, &to).await?;
                if let Err(error) = messages::from_trigger(core, reached.clone(), text, note).await
                {
                    eprintln!("sikemux core: a trigger's note did not reach {reached}: {error}");
                }
                Some(reached)
            })
        },
        trigger_letter: messages::trigger_letter,
        messages_overruled: |core, overruled| {
            Box::pin(async move {
                let answered = messages::Answered {
                    question: overruled.question,
                    asker: overruled.asker,
                    asker_id: overruled.asker_id.clone(),
                    cli: overruled.cli,
                };
                let answers = vec![(answered, overruled.text, overruled.note, Vec::new())];
                messages::answer(core, overruled.asker_id, answers).await
            })
        },
        questions_blocks_on_person: |core, agent| {
            core.harness()
                .questions
                .blocks_on_person_unlinked_active(agent, |id| {
                    core.person_calls().question_waits_on_person(id)
                })
                || super::sign_in_asks::waiting(core, agent).is_some()
                || core.agent_vault().has_open_for(agent)
                || core.bug_reports().has_open_for(agent)
        },
        questions_blocking: |core, agent| {
            core.harness()
                .questions
                .blocking_unlinked(agent, |id| core.person_calls().question_waits_on_person(id))
        },
        ask_waits_on_person: |core, id| {
            if core.harness().questions.is_open(id) {
                core.harness()
                    .questions
                    .waits_on_person_id(id, |qid| core.person_calls().question_waits_on_person(qid))
            } else {
                super::person_calls::open_call(core, id).is_some_and(|call| call.waits_on_person())
            }
        },
        questions_boards_changed: |core| core.harness().questions.boards_changed(),
        goal_title: |core, project, card, source_title| {
            core.goal_summaries().title(project, card, source_title)
        },
        goal_title_forget: |core, project, card| core.goal_summaries().forget(project, card),
        goal_name_new: goal_summary::name_new,
        triggers_next_after: triggers::next_after,
        triggers_on_board: |core, project| core.triggers().on_board(project),
        work_trigger_summary: |core, project, work_id| {
            core.triggers().work_summary(project, work_id)
        },
        work_triggers: |core, project, work_id| core.triggers().for_work(project, work_id),
        work_pause_triggers: |core, project, work_id| {
            let paused = core.triggers().pause_for_work(
                core,
                project,
                work_id,
                sikemux_process::clock::epoch_ms(),
            );
            if paused > 0 {
                core.changed(What::Read(Topic::Playbook));
            }
            paused
        },
        triggers_cancel_ids: |core, ids| triggers::cancel_ids(core, ids),
        work_rule_suggestion_count: |_core, _project, _work_id| 0,
        chief_decided: chief::decided,
        chief_overruled: chief::overruled,
        chief_undoable: chief::undoable,
        chief_overrule_undone: |core, project, goal, decision, overrule| {
            Box::pin(chief::overrule_undone(
                core, project, goal, decision, overrule,
            ))
        },
        chief_card_closed: chief::card_closed,
        chief_card_reopened: chief::card_reopened,
        task_closed: |core, owner, by_self| {
            super::now::asks::task_closed(core, owner, by_self);
            finished::moved(core);
        },
        card_done: |core, project, id, result| {
            super::advisor::maybe_grade_completed_card(core, project, id, result);
            super::peer_work::on_task_done(core, project, id, result);
            finished::moved(core);
        },
        org_moved: |core, cwd, provider, model| {
            org_routes::refused(core, cwd, provider, model)
                .map(|why| org_routes::moved_notice(&why))
        },
        enforce_launch_mode: |core, project_key, cwd, mode, provider| {
            let (clamped, reason) = super::yolo_policy::enforce_launch_for_project(
                core,
                project_key,
                cwd,
                mode,
                provider,
            );
            let notice = reason.as_deref().map(|reason| {
                let subtitle = match clamped {
                    sikemux_wire::protocol::PermissionMode::Auto => {
                        "Running in Auto approval mode."
                    }
                    _ => "Running in standard approval mode.",
                };
                sikemux_fold::update::notice("warning", reason, Some(subtitle))
            });
            (clamped, notice)
        },
        hosts_started_by: |core, agent| core.hosts().team.get(agent)?.parent,
        hosts_rows_moved: hosts::route::rows_moved,
        records_changed: |core, keys| {
            hosts::record::changed(core, keys);
        },
        records_elsewhere: hosts::record::elsewhere,
        records_act: hosts::record::act_waiting,
        records_post: hosts::record::post_home,
        resolve_auto_worker: |core, project, cwd, role| {
            Box::pin(super::role_routing::resolve_board_worker(
                core, project, cwd, role,
            ))
        },
        swarm_bind_agent_work: super::swarm_safety::bind_agent_work,
        swarm_set_work_budget: super::swarm_safety::set_work_budget_max_usd,
        work_reopened: |core, _project, card_id, prev_owner, group| {
            let harness = prev_owner
                .map(|agent_id| questions::cli_of(core, agent_id))
                .unwrap_or_else(|| "unknown".to_owned());
            core.activity_log().record_work_reopened(&harness);
            core.work_graph()
                .record_work_reopened(core, card_id, Some(&harness), group);
        },
        work_inline_action: |core, work_id| {
            core.work_graph().clear_work_view(work_id);
        },
        baton_hop: |core, work_id, kind, is_agent, agent_id, to_group| {
            let actor_kind = if is_agent {
                super::work_graph::ActorKind::Agent
            } else {
                super::work_graph::ActorKind::Human
            };
            let harness = agent_id.map(|id| questions::cli_of(core, id));
            core.work_graph().record_baton_hop(
                core,
                work_id,
                kind,
                actor_kind,
                harness.as_deref(),
                to_group,
            );
        },
    }
}

pub(super) fn access_of(method: &str) -> Rule {
    let row = calls::row(method);
    Rule::new(row.needs, row.program, row.signs)
}

fn task_ended(core: &Core, id: SessionId, code: Option<u32>, signal: Option<String>) {
    let run = core.harness().run_on(id);
    let was_active = run.as_ref().is_some_and(|run| {
        !matches!(
            run.status,
            sikemux_agents::harness::runs::RunStatus::Stopped
                | sikemux_agents::harness::runs::RunStatus::Stopping
        )
    });
    if let Some(failed) = core.harness().session_exited(id, code, signal.clone()) {
        harness::tell_agent_run_failed(core, failed);
    }
    tasks::ended(core, id);
    if let Some(run) = run {
        core.line().run_ended(core, &run.execution_id);
        if let Some(core_arc) = core.arc() {
            let execution_id = run.execution_id.clone();
            let label = run.label.clone().unwrap_or_else(|| run.task_id.clone());
            core.spawn(async move {
                core_arc
                    .tailscale()
                    .on_process_ended(&core_arc, &execution_id, Some(&label))
                    .await;
            });
        }
        if was_active {
            record_process_verification_receipt(core, &run, code, signal.as_deref());
        }
    }
}

fn is_verification_command(command: Option<&str>, label: Option<&str>) -> bool {
    let label_lc = label.unwrap_or_default().to_ascii_lowercase();
    if [
        "test",
        "check",
        "lint",
        "clippy",
        "verify",
        "typecheck",
        "build",
        "audit",
        "validate",
        "reconcile",
        "review",
        "grade",
        "compliance",
    ]
    .iter()
    .any(|word| label_lc.contains(word))
    {
        return true;
    }
    let cmd = command.unwrap_or_default().to_ascii_lowercase();
    [
        "cargo test",
        "cargo clippy",
        "cargo check",
        "cargo nextest",
        "pnpm check",
        "pnpm test",
        "pnpm lint",
        "pnpm typecheck",
        "npm test",
        "npm run check",
        "npm run lint",
        "vitest",
        "jest",
        "pytest",
        "go test",
        "tsc ",
        "eslint",
        "swift test",
        "gradle test",
        "./gradlew test",
        "make check",
        "make test",
    ]
    .iter()
    .any(|needle| cmd.contains(needle))
}

fn record_process_verification_receipt(
    core: &Core,
    run: &sikemux_agents::harness::runs::Run,
    code: Option<u32>,
    signal: Option<&str>,
) {
    let Some(agent_id) = run.agent_id.clone() else {
        return;
    };
    if !is_verification_command(run.command.as_deref(), run.label.as_deref()) {
        return;
    }
    let Some(core_arc) = core.arc() else {
        return;
    };
    let Some(runtime) = core.runtime() else {
        return;
    };
    let exit_code = code.map(|c| c as i32).unwrap_or(1);
    let duration_ms = run.started_at.map_or(0, |started| {
        sikemux_process::clock::epoch_ms().saturating_sub(started)
    });
    let label = run.label.clone();
    let command = run
        .command
        .clone()
        .or_else(|| label.clone())
        .unwrap_or_else(|| run.task_id.clone());
    let project = run.project.clone();
    let cwd = run
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(&project));
    let excerpt = match (exit_code, signal) {
        (0, _) => None,
        (_, Some(sig)) => Some(format!("exited from signal {sig}")),
        (code, None) => Some(format!("exited with code {code}")),
    };
    runtime.spawn_blocking(move || {
        let sha = crate::git::Git::quick(&cwd)
            .output(&["rev-parse", "HEAD"])
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
            .filter(|s| !s.is_empty());
        let subject_hash = sha
            .as_deref()
            .and_then(|sha| {
                crate::git::Git::quick(&cwd)
                    .output(&["rev-parse", &format!("{sha}^{{tree}}")])
                    .ok()
                    .filter(|out| out.status.success())
                    .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| sha.clone())
            .unwrap_or_else(|| "workspace".to_owned());
        let host_key = core_arc
            .servers()
            .any_host_key()
            .map(|key| key.public().to_string());
        let mut new = board::verifier::NewReceipt::command(
            sikemux_view::proof::ProofKind::ProcessCheck,
            sikemux_view::proof::RiskTier::Standard,
            command,
            exit_code,
            subject_hash,
        );
        new.label = label;
        new.fresh_context = false;
        new.verifier_actor = Some("agent-process".to_owned());
        new.commit = sha;
        new.agents = vec![agent_id];
        new.host_key = host_key;
        new.duration_ms = duration_ms;
        new.output_excerpt = excerpt;
        board::verifier::record(&core_arc, &project, new);
    });
}

fn agent_exited(
    core: &Core,
    session: &Session,
    code: Option<u32>,
    signal: Option<&str>,
    mid_turn: bool,
) {
    let Some(agent) = session.agent.as_ref() else {
        return;
    };
    let agent_id = agent.agent_id();
    let current = core.workspaces().agent(agent_id);
    if core.chats().get(agent_id).is_some()
        || current
            .as_ref()
            .is_some_and(|record| record.pty_id != Some(session.id))
        || (session.is_killed() && current.is_none())
    {
        return;
    }
    lifecycle::terminal_exited(
        core,
        session.id,
        agent_id,
        code,
        signal,
        session.is_killed(),
    );
    let failed = match (code, signal) {
        (_, Some(signal)) => Some(format!("It stopped from signal {signal}.")),
        (Some(code), None) if code != 0 => Some(format!("It exited with code {code}.")),
        _ => None,
    }
    .filter(|_| !session.is_killed());
    if let Some(reason) = &failed {
        core.note_activity(agent_id, Activity::Problem(reason));
    }
    core.note_agent_gone(agent_id);
    if mid_turn || !session.is_killed() {
        spawn::terminal_turn_ended(
            core,
            agent_id,
            Ending::Gone {
                reason: failed,
                mid_turn,
                asked: session.is_killed(),
            },
        );
    }
}

fn agent_moved(
    core: &Core,
    agent_id: &str,
    next: AgentState,
    busy: bool,
    typed: bool,
    last_output_ms: u64,
) {
    let cancelled = core.inbox().stopped_by(agent_id).is_some();
    let activity = match next {
        AgentState::Working if busy => Some(Activity::Working),
        AgentState::Working => Some(Activity::Started),
        AgentState::Blocked => Some(Activity::NeedsYou),
        AgentState::Idle if busy => Some(Activity::Finished { cancelled }),
        _ => None,
    };
    if let Some(activity) = activity {
        core.note_activity(agent_id, activity);
    }
    match next {
        AgentState::Working if typed => messages::prompt_taken(core, agent_id),
        AgentState::Blocked => messages::prompt_taken(core, agent_id),
        AgentState::Idle | AgentState::Stopped if busy => {
            messages::prompt_settled(core, agent_id, last_output_ms)
        }
        _ => {}
    }
    if next == AgentState::Idle && busy {
        let ending = match cancelled {
            true => Ending::Stopped { by_person: false },
            false => Ending::Finished,
        };
        super::peer_a2a::on_agent_turn_ended(core, agent_id, &ending);
        spawn::terminal_turn_ended(core, agent_id, ending);
    }
}

fn agents_moved(core: &Core) {
    core.harness().mailbox.wake.now();
    core.harness().questions.wake.now();
    core.boards().wake.now();
    core.updates().chats_changed();
    super::peer::changed(core);
}

fn view_moved(core: &Core) {
    core.device_view().mark_stale();
    core.hosts().copies.wake.now();
    hosts::route::rows_moved(core);
    core.notify().inbox_moved();
    if core.is_idle() {
        core.idle_wake().notify_one();
    }
}

fn signal_of(event: &Event) -> Option<Signal> {
    match event {
        Event::Attention { attention } => Some(Signal::Attention(attention.clone())),
        Event::AttentionCleared { id, agent_id } => Some(Signal::Cleared {
            id: id.clone(),
            agent_id: agent_id.clone(),
        }),
        Event::AgentState(state) => Some(Signal::AgentState {
            agent_id: state.agent_id.clone(),
            state: state.state,
        }),
        _ => None,
    }
}

fn mention_elsewhere(
    core: &Core,
    caller: &str,
    name: &str,
) -> Option<sikemux_view::chat::NamedAgent> {
    let projects = core.workspaces().projects();
    let project_id =
        |raw: &str| hosts::team::find_project(&projects, raw).map(|project| project.id.as_str());
    let caller_project = core
        .workspaces()
        .agent(caller)
        .map(|agent| agent.project)
        .or_else(|| {
            core.hosts()
                .team
                .get_any(caller)
                .and_then(|foreign| project_id(&foreign.project).map(str::to_owned))
        });
    let same_project = |foreign: &hosts::team::Foreign| {
        caller_project.as_deref().is_some_and(|wanted| {
            project_id(&foreign.project) == Some(wanted) || foreign.project == wanted
        })
    };
    let foreign = core
        .hosts()
        .team
        .all_including_closed()
        .into_iter()
        .filter(|foreign| foreign.name == name)
        .find(|foreign| same_project(foreign))?;
    let face = foreign
        .said
        .as_ref()
        .and_then(|said| said.shown.face.clone())
        .or_else(|| core.faces().of_closed(&foreign.agent_id));
    Some(sikemux_view::chat::NamedAgent {
        agent_id: foreign.agent_id,
        name: foreign.name,
        cli: Some(foreign.cli),
        face,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::workspace::new_agent;
    use crate::server::{BuildIdentity, ServerCore};
    use sikemux_remote::server::workspace::AddProjectParamsExt;
    use sikemux_wire::protocol::{AgentStatus, PermissionMode};

    #[tokio::test]
    async fn mention_elsewhere_resolves_open_and_closed_remote_workers_in_project() {
        let dir = tempfile::tempdir().expect("tempdir");
        let project_dir = dir.path().join("sikemux");
        let other_dir = dir.path().join("other");
        std::fs::create_dir_all(&project_dir).expect("project dir");
        std::fs::create_dir_all(&other_dir).expect("other dir");
        let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
        let project = crate::server::workspace::add_project(
            &core,
            crate::server::workspace::AddProjectParams::at(project_dir.clone()),
        )
        .await
        .expect("project");
        let chief = new_agent(
            "agent-chief".to_owned(),
            "claude".to_owned(),
            project.id.clone(),
            project_dir.clone(),
            PermissionMode::WorkspaceWrite,
        );
        core.workspaces().put_agent(chief).expect("chief");

        let kalluto = hosts::team::Foreign {
            agent_id: "agent-kalluto".to_owned(),
            host: "temple".to_owned(),
            name: "Kalluto".to_owned(),
            cli: "claude".to_owned(),
            project: project_dir.to_string_lossy().into_owned(),
            parent: Some("agent-chief".to_owned()),
            role: hosts::team::Role::Worker,
            status: AgentStatus::Working,
            said: None,
            active_at: Some(10),
            last_heard: Some(10),
            repo: None,
            remote_only: false,
            landed: None,
            landed_head: None,
            branch: None,
            pending: None,
            permission_mode: None,
        };
        let stranger = hosts::team::Foreign {
            agent_id: "agent-stranger".to_owned(),
            name: "Stranger".to_owned(),
            project: other_dir.to_string_lossy().into_owned(),
            ..kalluto.clone()
        };
        core.hosts().team.add(kalluto);
        core.hosts().team.add(stranger);

        let open = mention_elsewhere(&core, "agent-chief", "Kalluto").expect("open remote worker");
        assert_eq!(open.agent_id, "agent-kalluto");
        assert_eq!(open.name, "Kalluto");
        assert_eq!(open.cli.as_deref(), Some("claude"));

        assert!(
            mention_elsewhere(&core, "agent-chief", "Stranger").is_none(),
            "workers from other projects must not match"
        );

        core.hosts().team.close("agent-kalluto");
        let closed =
            mention_elsewhere(&core, "agent-chief", "Kalluto").expect("closed remote worker");
        assert_eq!(closed.agent_id, "agent-kalluto");
        assert_eq!(closed.name, "Kalluto");
        assert_eq!(closed.cli.as_deref(), Some("claude"));
    }

    #[tokio::test]
    async fn task_ended_from_plain_os_thread_runs_tailscale_cleanup_without_panicking() {
        use sikemux_calls::tailscale::TailscaleSharesParams;
        use sikemux_view::runs::{Launch, Run, RunStatus};

        let core = Core::new(BuildIdentity::default(), None).expect("core");
        let pty_id: SessionId = 42_001;
        let run = Run {
            execution_id: "exec-off-runtime".to_owned(),
            project: "/tmp/off-runtime-test".to_owned(),
            task_id: "web".to_owned(),
            label: Some("Web".to_owned()),
            command: Some("pnpm dev".to_owned()),
            cwd: Some("/tmp/off-runtime-test".to_owned()),
            agent_id: None,
            pty_id: Some(pty_id),
            status: RunStatus::Running,
            started_at: Some(100),
            exit_code: None,
            signal: None,
            preview_url: Some("http://localhost:3000".to_owned()),
            launch: Launch::Done,
            ready_when: None,
            launch_spec: None,
            error: None,
            uncontained: false,
        };
        core.harness().insert_test_run(run);
        core.tailscale().seed_test_active_share(
            "exec-off-runtime",
            "/tmp/off-runtime-test",
            "web",
            "Web",
            3000,
        );
        assert_eq!(
            core.tailscale()
                .shares_view(TailscaleSharesParams::default())
                .shares
                .len(),
            1
        );

        let core_for_thread = core.clone();
        std::thread::spawn(move || {
            assert!(
                tokio::runtime::Handle::try_current().is_err(),
                "regression test must call task_ended outside any Tokio runtime"
            );
            task_ended(&core_for_thread, pty_id, Some(0), None);
        })
        .join()
        .expect("task_ended must not panic when called off a Tokio runtime");

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let view = core
                .tailscale()
                .shares_view(TailscaleSharesParams::default());
            if view.shares.is_empty() && view.stopped_shares.len() == 1 {
                assert_eq!(
                    view.stopped_shares[0].message,
                    "Web stopped. Its links are closed."
                );
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for off-runtime task_ended tailscale cleanup; view={view:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn task_ended_without_any_tokio_runtime_does_not_panic() {
        use sikemux_view::runs::{Launch, Run, RunStatus};

        assert!(tokio::runtime::Handle::try_current().is_err());
        let core = Core::new(BuildIdentity::default(), None).expect("core");
        let pty_id: SessionId = 42_002;
        core.harness().insert_test_run(Run {
            execution_id: "exec-no-rt".to_owned(),
            project: "/tmp/no-rt-test".to_owned(),
            task_id: "web".to_owned(),
            label: Some("Web".to_owned()),
            command: Some("pnpm dev".to_owned()),
            cwd: Some("/tmp/no-rt-test".to_owned()),
            agent_id: None,
            pty_id: Some(pty_id),
            status: RunStatus::Running,
            started_at: Some(100),
            exit_code: None,
            signal: None,
            preview_url: None,
            launch: Launch::Done,
            ready_when: None,
            launch_spec: None,
            error: None,
            uncontained: false,
        });
        task_ended(&core, pty_id, Some(0), None);
    }
}
