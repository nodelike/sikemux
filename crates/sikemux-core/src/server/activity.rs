//! What an agent just did, told once to both the person's unread marks and
//! the phones' notifications, for chats and agents in terminals alike.

pub(crate) use super::chat::Activity;
use crate::server::board_state::BoardParts;
use crate::server::changed::ChangedCore;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceCore;
use crate::server::workspace_state::WorkspaceParts;
use std::sync::Arc;

use super::follow::Happened;
use super::notify::Signal;
use super::spawn::Ending;
use super::Core;
use crate::server::changed::What;

/// Telling everything that follows an agent what it just did.
pub(crate) trait ActivityCore {
    /// Every consumer of what an agent does hears of it here, in this order.
    fn note_activity(&self, agent_id: &str, activity: Activity<'_>);

    fn came_to_rest(&self, agent_id: &str);

    /// How a turn, or the agent, ended: Auto moves its card on, and a worker's lead is sent how
    /// it ended.
    fn note_ending(self: &Arc<Self>, agent_id: &str, ending: Ending);

    /// An agent on a linked host ended a turn; when it is a lead, what it was handed moves on.
    fn note_linked_turn_ended(&self, agent_id: &str, stopped_or_failed: bool, remote_lead: bool);

    /// The agent stopped running, whether it ended by itself or was closed.
    fn note_agent_gone(&self, agent_id: &str);

    /// Whether the agent's turns are told to a lead still here, who reads them
    /// in the person's place.
    fn reports_to_open_lead(&self, agent_id: &str) -> bool;

    /// The agent's chat went to sleep. Here it stopped running as for
    /// [`Self::note_agent_gone`]; teammates on other hosts hear it sleeps, and wakes for them.
    fn note_agent_asleep(&self, agent_id: &str);

    fn journal_agent(&self, agent_id: &str, happened: Happened);

    fn journal_here(&self, agent_id: &str, happened: Happened);
}

impl ActivityCore for Core {
    fn note_activity(&self, agent_id: &str, activity: Activity<'_>) {
        let moves_turn = !matches!(activity, Activity::Working);
        match activity {
            Activity::Started => {
                self.journal_agent(agent_id, Happened::Working);
                self.edits().working(agent_id);
                if let Some(place) = super::activity_log::place(self, agent_id) {
                    self.activity_log().turn_started(agent_id, place.cwd);
                }
                super::board::chat_goal::turn_started(self, agent_id);
                super::harness::pages::turn_started(agent_id);
                super::why::turn_started(agent_id);
                self.seen().started(agent_id);
                super::settling::turn_started(self, agent_id);
                let stopped_by = self.inbox().stopped_by(agent_id);
                self.inbox().started(agent_id);
                super::agent_stop::began_unasked(self, agent_id, stopped_by);
                super::pins::turn_started(self, agent_id);
                self.boards().wake.now();
                let open = self.person_calls().open_questions();
                self.harness().questions.turn_started(agent_id, &open);
                self.harness().mailbox.turn_started(agent_id);
                self.notify().send(Signal::TurnStarted {
                    agent_id: agent_id.to_owned(),
                });
            }
            Activity::Working => {
                self.edits().working(agent_id);
                self.seen().working(agent_id);
            }
            Activity::Finished { cancelled } => {
                self.journal_agent(
                    agent_id,
                    if cancelled {
                        Happened::Stopped
                    } else {
                        Happened::Done
                    },
                );
                self.came_to_rest(agent_id);
                super::questions::turn_ended(self, agent_id);
                super::questions::updating_turn_ended(self, agent_id, cancelled);
                super::pins::turn_ended(self, agent_id, !cancelled);
                super::board::on_agent_turn_ended(self, agent_id, cancelled.then_some("Stopped"));
                super::hosts::copies::chief_rested(self, agent_id);
                super::harness::pages::turn_ended(self, agent_id);
                super::why::turn_ended(self, agent_id);
                if cancelled {
                    self.seen().active(agent_id);
                    self.inbox().stopped(agent_id);
                } else {
                    if let Some(agent) = self.workspaces().agent(agent_id) {
                        self.hosts().machines.note_auth_verified(
                            super::hosts::machine::LOCAL_KEY,
                            &agent.provider,
                            sikemux_process::clock::epoch_ms(),
                        );
                    }
                    if self.reports_to_open_lead(agent_id) {
                        self.seen().active(agent_id);
                    } else {
                        self.seen().wants_a_look(agent_id);
                    }
                    let left = super::turn_state::left_open(self, agent_id);
                    self.inbox().ended(agent_id, None, left);
                    super::now::asks::turn_ended(self, agent_id);
                    if super::turn_state::began_ask(self, agent_id) {
                        self.inbox().asked(agent_id);
                    }
                    super::turn_state::read_work(self, agent_id);
                    if self.names().reports_to(agent_id).is_some() {
                        let until = self.harness().mailbox.report_due(agent_id);
                        self.finishing().wake.at(until);
                    }
                }
                super::finished::moved(self);
                super::messages::recheck_calm_for_child(self, agent_id);
                self.notify().send(Signal::TurnCompleted {
                    agent_id: agent_id.to_owned(),
                    cancelled,
                });
                self.changed(What::Agents);
            }
            Activity::NeedsYou => {
                self.journal_agent(agent_id, Happened::NeedsYou);
                super::settling::needs_person(self, agent_id);
                self.seen().wants_a_look(agent_id);
                super::swarm_safety::recheck(self);
            }
            Activity::Problem(message) => {
                if super::hosts::machine::is_auth_expired_error(message) {
                    if let Some(agent) = self.workspaces().agent(agent_id) {
                        if agent.model_provider.is_none() {
                            super::hosts::machine::mark_local_auth_expired(
                                self,
                                &agent.provider,
                                None,
                            );
                        }
                    }
                }
                self.journal_agent(agent_id, Happened::Failed);
                super::settling::needs_person(self, agent_id);
                self.came_to_rest(agent_id);
                super::questions::turn_ended(self, agent_id);
                super::questions::updating_turn_ended(self, agent_id, true);
                super::pins::turn_ended(self, agent_id, false);
                super::board::on_agent_turn_ended(self, agent_id, Some(message));
                self.seen().wants_a_look(agent_id);
                self.inbox().ended(agent_id, Some(message), None);
                super::messages::recheck_calm_for_child(self, agent_id);
                self.notify().send(Signal::Problem {
                    agent_id: agent_id.to_owned(),
                    message: message.to_owned(),
                });
                self.changed(What::Agents);
            }
        }
        if moves_turn {
            super::hosts::route::rows_moved(self);
        }
    }

    fn came_to_rest(&self, agent_id: &str) {
        self.seen().turn_ended(agent_id);
        self.line().turn_ended(self, agent_id);
        self.harness().mailbox.turn_ended(agent_id);
        super::swarm_safety::recheck(self);
        if let Some(place) = super::activity_log::place(self, agent_id) {
            self.activity_log().turn_ended(agent_id, place);
        }
    }

    fn note_ending(self: &Arc<Self>, agent_id: &str, ending: Ending) {
        super::spawn::report_to_lead(self, agent_id, ending);
    }

    fn note_linked_turn_ended(&self, agent_id: &str, stopped_or_failed: bool, remote_lead: bool) {
        super::questions::turn_ended(self, agent_id);
        super::questions::updating_turn_ended(self, agent_id, stopped_or_failed);
        if remote_lead && self.harness().mailbox.remote_lead_ended(agent_id) {
            super::finished::moved(self);
        }
    }

    fn note_agent_gone(&self, agent_id: &str) {
        self.journal_agent(agent_id, Happened::Gone);
        super::questions::updating_turn_ended(self, agent_id, true);
        super::swarm_safety::forget_agent(self, agent_id);
        super::messages::recheck_calm_for_child(self, agent_id);
        super::pictures::tidy(self, true);
        self.changed(What::Agents);
    }

    fn reports_to_open_lead(&self, agent_id: &str) -> bool {
        self.names()
            .reports_to(agent_id)
            .is_some_and(|lead| self.open_agents().contains(&lead))
    }

    fn note_agent_asleep(&self, agent_id: &str) {
        self.journal_here(agent_id, Happened::Gone);
        super::questions::updating_turn_ended(self, agent_id, true);
        super::swarm_safety::recheck(self);
        super::worktree::build_output::slept(self, agent_id);
        super::hosts::route::asleep(self, agent_id);
        self.changed(What::Agents);
    }

    fn journal_agent(&self, agent_id: &str, happened: Happened) {
        self.journal_here(agent_id, happened);
        super::hosts::route::happened(self, agent_id, happened);
    }

    fn journal_here(&self, agent_id: &str, happened: Happened) {
        if let Some(named) = self.names().get(agent_id) {
            self.harness()
                .note_agent(&named.project, happened.kind(), agent_id);
        }
    }
}
