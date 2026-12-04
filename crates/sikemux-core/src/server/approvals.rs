//! Plugin tools the person approves each call to. The tool's check says what
//! the person is asked, the question goes straight to them, and what they pick
//! decides whether the tool's method runs. The question is kept like any other,
//! but the call's arguments may hold a password, so they live in the Keychain.

use std::collections::HashSet;
use std::fmt;
use std::sync::{mpsc, Arc};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cli::protocol::HarnessRequest;

use super::plugins::{self, Gated};
use super::questions;
use super::Core;
use crate::server::changed::{ChangedCore, What};
use crate::server::repo_state::RepoParts;
use sikemux_plugin_api::vault::{as_caller, Caller};
use sikemux_repo::server::attention::{OutboundCandidate, OutboundSendRecord};
use sikemux_view::attention::{OutboundHold, OutboundScope};
use sikemux_view::questions::QuestionChoice;

/// A development build keeps entries of its own, so it never reads or deletes the
/// installed app's.
#[cfg(not(test))]
const SERVICE: &str = if cfg!(debug_assertions) {
    "sikemux-approval-dev"
} else {
    "sikemux-approval"
};
#[cfg(test)]
const SERVICE: &str = "sikemux-approval-test";

/// What a choice on the card does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Does {
    /// Runs the tool's method as the agent called it.
    Approve,
    Decline,
}

#[derive(Deserialize)]
struct Offered {
    label: String,
    #[serde(default)]
    detail: Option<String>,
    does: Does,
}

/// What the person is asked, as the tool's check answers it.
#[derive(Deserialize)]
struct Proposal {
    header: String,
    text: String,
    choices: Vec<Offered>,
}

/// The part of a call that may hold a password: what the agent called it with.
#[derive(Serialize, Deserialize)]
pub(crate) struct Held {
    arguments: Value,
    caller: Caller,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BudgetRecord {
    pub(crate) hold_id: String,
    pub(crate) plugin: String,
    pub(crate) tool: String,
    pub(crate) scope: OutboundScope,
    pub(crate) target: String,
    pub(crate) agent_id: String,
    pub(crate) project: String,
}

/// A call waiting on the person, kept with its question; what it holds is kept apart.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Approval {
    plugin: String,
    method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    budget: Option<BudgetRecord>,
    /// What each of the question's choices does, in their order.
    does: Vec<Does>,
    #[serde(skip)]
    held: Option<Arc<Held>>,
}

impl Approval {
    /// The choice that runs the call, by its place among the question's choices.
    pub(crate) fn approving(&self) -> Option<usize> {
        (self.does.iter()).position(|does| matches!(does, Does::Approve))
    }

    pub(crate) fn is_budget_hold(&self) -> bool {
        self.budget.is_some()
    }

    pub(crate) fn action_summary(&self) -> Option<String> {
        self.agent_tool
            .clone()
            .or_else(|| Some(format!("{}.{}", self.plugin, self.method)))
    }
}

impl fmt::Debug for Approval {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Approval")
            .field("plugin", &self.plugin)
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

enum Keep {
    Write(String, String),
    Delete(String),
}

/// Keeps what each waiting call holds in the Keychain under its question's id, in the order
/// the questions change, on a thread of its own so the questions never wait on the Keychain.
#[derive(Default)]
pub(crate) struct Keeper {
    sender: Option<mpsc::Sender<Keep>>,
    kept: HashSet<String>,
}

impl Keeper {
    /// A keeper for a core with somewhere to keep its questions; none keeps nothing.
    pub(crate) fn new(keeps: bool) -> Self {
        if !keeps {
            return Self::default();
        }
        let (sender, keeps) = mpsc::channel::<Keep>();
        let started = std::thread::Builder::new()
            .name("sikemux-approvals".into())
            .spawn(move || {
                for keep in keeps {
                    let done = match &keep {
                        Keep::Write(id, held) => sikemux_keychain::write(SERVICE, id, held),
                        Keep::Delete(id) => sikemux_keychain::delete(SERVICE, id),
                    };
                    if let Err(error) = done {
                        eprintln!("sikemux core: an approval's call could not be kept: {error}");
                    }
                }
            });
        Self {
            sender: started.ok().map(|_| sender),
            kept: HashSet::new(),
        }
    }

    /// Reads back what an earlier run kept for the question `id`, saying whether the call can
    /// still be acted on.
    pub(crate) fn restore(&mut self, id: &str, approval: &mut Approval) -> bool {
        if self.sender.is_none() {
            return false;
        }
        let held = sikemux_keychain::read(SERVICE, id)
            .map_err(|error| error.to_string())
            .and_then(|kept| kept.ok_or_else(|| "nothing was kept".to_owned()))
            .and_then(|kept| {
                serde_json::from_str::<Held>(&kept).map_err(|error| error.to_string())
            });
        match held {
            Ok(held) => {
                approval.held = Some(Arc::new(held));
                self.kept.insert(id.to_owned());
                true
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: dropped approval {id}, whose call could not be read: {error}"
                );
                self.forget(id);
                false
            }
        }
    }

    pub(crate) fn forget(&mut self, id: &str) {
        self.kept.remove(id);
        if let Some(sender) = &self.sender {
            let _ = sender.send(Keep::Delete(id.to_owned()));
        }
    }

    /// Keeps the calls of the questions still waiting, and forgets the rest.
    pub(crate) fn keep<'a>(&mut self, waiting: impl Iterator<Item = (&'a str, &'a Approval)>) {
        let Some(sender) = &self.sender else {
            return;
        };
        let mut now = HashSet::new();
        for (id, approval) in waiting {
            now.insert(id.to_owned());
            let held = approval.held.as_deref();
            if let (false, Some(Ok(held))) =
                (self.kept.contains(id), held.map(serde_json::to_string))
            {
                let _ = sender.send(Keep::Write(id.to_owned(), held));
            }
        }
        for gone in self.kept.difference(&now) {
            let _ = sender.send(Keep::Delete(gone.clone()));
        }
        self.kept = now;
    }
}

/// Checks the call and puts it to the person, answering the agent that it waits on them.
pub(crate) async fn propose(
    core: &Arc<Core>,
    request: &HarnessRequest,
    gated: Gated,
    arguments: Value,
    caller: Caller,
    budget_note: Option<(&OutboundCandidate, String, u32, u32)>,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let checked = plugins::call(core, &gated.plugin, &gated.check, arguments.clone())
        .await
        .map_err(|failure| plugins::explain(&failure))?;
    let proposal: Proposal = serde_json::from_value(checked).map_err(|error| {
        format!(
            "{} answered a check Sikemux cannot read: {error}",
            gated.plugin
        )
    })?;
    let does: Vec<Does> = proposal
        .choices
        .iter()
        .map(|offered| offered.does)
        .collect();
    let choices = proposal
        .choices
        .into_iter()
        .map(|offered| QuestionChoice {
            label: offered.label,
            detail: offered.detail,
            picture: None,
            recommended: false,
        })
        .collect();
    let (text, budget) = match budget_note {
        Some((candidate, reason, count, limit)) => {
            let hold_id = uuid::Uuid::new_v4().simple().to_string();
            core.attention().record_hold(OutboundHold {
                id: hold_id.clone(),
                plugin: candidate.plugin.clone(),
                tool: candidate.tool.clone(),
                scope: candidate.scope,
                target: candidate.display_target.clone(),
                reason: reason.clone(),
                agent_id: agent_id.clone(),
                project: request.project.clone(),
                at: sikemux_process::clock::epoch_ms(),
                count_in_window: count,
                limit,
            });
            core.changed(What::View);
            (
                format!("{}\n\nOutbound budget hold: {reason}", proposal.text),
                Some(BudgetRecord {
                    hold_id,
                    plugin: candidate.plugin.clone(),
                    tool: candidate.tool.clone(),
                    scope: candidate.scope,
                    target: candidate.target.clone(),
                    agent_id: agent_id.clone(),
                    project: request.project.clone(),
                }),
            )
        }
        None => (proposal.text, None),
    };
    let approval = Approval {
        plugin: gated.plugin,
        method: gated.method,
        agent_tool: None,
        budget,
        does,
        held: Some(Arc::new(Held { arguments, caller })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        proposal.header,
        text,
        choices,
        approval,
    )?;
    Ok(json!(
        "Sent to the person to approve. Stop here and end your turn without guessing: what they decide comes to you as a message."
    ))
}

pub(crate) struct BudgetHoldInfo {
    pub(crate) reason: String,
    pub(crate) count: u32,
    pub(crate) limit: u32,
}

/// Holds an outbound tool call that exceeded OutboundBudget and raises an immediate breakthrough ask.
pub(crate) fn propose_budget_hold(
    core: &Arc<Core>,
    request: &HarnessRequest,
    candidate: &OutboundCandidate,
    arguments: Value,
    caller: Caller,
    info: BudgetHoldInfo,
) -> Result<Value, String> {
    let BudgetHoldInfo {
        reason,
        count,
        limit,
    } = info;
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let hold_id = uuid::Uuid::new_v4().simple().to_string();
    core.attention().record_hold(OutboundHold {
        id: hold_id.clone(),
        plugin: candidate.plugin.clone(),
        tool: candidate.tool.clone(),
        scope: candidate.scope,
        target: candidate.display_target.clone(),
        reason: reason.clone(),
        agent_id: agent_id.clone(),
        project: request.project.clone(),
        at: sikemux_process::clock::epoch_ms(),
        count_in_window: count,
        limit,
    });
    let header = format!("Outbound budget: {}", candidate.display_target);
    let text = format!("{reason}.\n\nPending action: {}", candidate.summary);
    let choices = vec![
        QuestionChoice {
            label: "Allow once".into(),
            detail: Some("Run this outbound send anyway".into()),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Refuse".into(),
            detail: Some("Hold and do not send".into()),
            picture: None,
            recommended: true,
        },
    ];
    let approval = Approval {
        plugin: candidate.plugin.clone(),
        method: candidate.tool.clone(),
        agent_tool: Some(candidate.tool.clone()),
        budget: Some(BudgetRecord {
            hold_id,
            plugin: candidate.plugin.clone(),
            tool: candidate.tool.clone(),
            scope: candidate.scope,
            target: candidate.target.clone(),
            agent_id: agent_id.clone(),
            project: request.project.clone(),
        }),
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held { arguments, caller })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        header,
        text,
        choices,
        approval,
    )?;
    core.changed(What::View);
    Ok(json!(
        "Held by OutboundBudget and sent to the person to approve. Stop here and end your turn without retrying: their decision comes to you as a message."
    ))
}

pub(crate) fn propose_external_publish(
    core: &Arc<Core>,
    request: &HarnessRequest,
    tool_name: &str,
    arguments: Value,
    caller: Caller,
) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .clone()
        .ok_or("this tool needs the calling agent's id")?;
    let plugin = tool_name
        .split_once('_')
        .map(|(prefix, _)| prefix)
        .unwrap_or("external")
        .to_owned();
    let header = format!("Confirm external publish: {tool_name}");
    let summary = serde_json::to_string(&arguments).unwrap_or_default();
    let preview = crate::text::clipped(&crate::text::one_line(&summary), 240);
    let text = format!(
        "Agent wants to post, reply, or publish externally via `{tool_name}`.\n\nArguments: {preview}"
    );
    let choices = vec![
        QuestionChoice {
            label: "Approve".into(),
            detail: Some("Run this external publish action".into()),
            picture: None,
            recommended: false,
        },
        QuestionChoice {
            label: "Refuse".into(),
            detail: Some("Do not publish externally".into()),
            picture: None,
            recommended: true,
        },
    ];
    let approval = Approval {
        plugin,
        method: tool_name.to_owned(),
        agent_tool: Some(tool_name.to_owned()),
        budget: None,
        does: vec![Does::Approve, Does::Decline],
        held: Some(Arc::new(Held { arguments, caller })),
    };
    questions::put_to_person(
        core,
        &agent_id,
        &request.project,
        header,
        text,
        choices,
        approval,
    )?;
    core.changed(What::View);
    Ok(json!(
        "External publish requires the person's confirmation and has been sent for approval. Stop here and end your turn without retrying: their decision comes to you as a message."
    ))
}

/// Does what the person picked, answering what the agent is told was done. A typed answer
/// turns the call down.
pub(crate) async fn settle(
    core: &Arc<Core>,
    approval: &Approval,
    choice: Option<usize>,
) -> Result<String, String> {
    let Approval {
        plugin,
        method,
        agent_tool,
        budget,
        ..
    } = approval;
    if let Some(record) = budget {
        core.attention().clear_hold(&record.hold_id);
        core.changed(What::View);
    }
    let held = || {
        approval
            .held
            .clone()
            .ok_or("Sikemux no longer holds this call; ask the agent to make it again")
    };
    match choice.and_then(|choice| approval.does.get(choice)) {
        Some(Does::Approve) => {
            let held = held()?;
            let done = match agent_tool {
                Some(tool_name) => {
                    as_caller(
                        held.caller.clone(),
                        plugins::run_agent_tool(core, tool_name, held.arguments.clone()),
                    )
                    .await?
                }
                None => {
                    let done = as_caller(
                        held.caller.clone(),
                        plugins::call(core, plugin, method, held.arguments.clone()),
                    )
                    .await
                    .map_err(|failure| failure.message)?;
                    plugins::tell_agents_if_theirs(core, plugin);
                    plugins::wrote(core, plugin, method, &Value::Null);
                    done
                }
            };
            if let Some(record) = budget {
                core.attention().record_send(OutboundSendRecord {
                    at: sikemux_process::clock::epoch_ms(),
                    plugin: record.plugin.clone(),
                    tool: record.tool.clone(),
                    scope: record.scope,
                    target: record.target.clone(),
                    agent_id: record.agent_id.clone(),
                    project: record.project.clone(),
                });
            }
            Ok(match done {
                Value::String(said) => format!("The person approved it. {said}"),
                _ => "The person approved it, and it is done.".to_owned(),
            })
        }
        Some(Does::Decline) | None => Ok("The person turned it down; nothing was done.".to_owned()),
    }
}
