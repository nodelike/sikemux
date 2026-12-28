//! What the board asks of the features built over it: messages between agents, questions,
//! memory, triggers, the chief and linked hosts. It cannot name those
//! features, so a core is built with these, one function for each.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;
use sikemux_view::chat::{ChatTrigger, TriggerWhen};
use sikemux_wire::protocol::PermissionMode;

use super::board::goal::Overrule;
use super::Core;

/// Has the home of the project at a folder do a write to its record: its method and params.
pub type RecordAct = fn(&Arc<Core>, &str, &str, Value) -> Option<Result<Value, String>>;
/// Clamps a board-launched agent's permission mode under the project's org policy and
/// Viewer/inactive link guard, returning `(clamped_mode, optional_notice)`.
pub type EnforceLaunchMode =
    fn(&Core, Option<&str>, &Path, PermissionMode, &str) -> (PermissionMode, Option<Value>);

type Doing<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// A note on its way to an agent: what the agent's side answered, or why it could not be given.
type Told<'a> = Doing<'a, Result<Value, String>>;
/// The agent a note reached, once reopened, or none when it could not be.
type Reached<'a> = Doing<'a, Option<String>>;
/// A decision by its number and its text.
type Decision<'a> = (u64, &'a str);
type Undone =
    for<'a> fn(&'a Arc<Core>, &'a str, Option<u64>, Decision<'a>, Overrule) -> Doing<'a, ()>;
type ResolveAutoWorker =
    for<'a> fn(&'a Arc<Core>, &'a str, &'a Path, &'a str) -> Doing<'a, Option<AutoWorker>>;

/// An answer the person gave, for the agent it goes to.
pub struct Overruled {
    pub question: String,
    pub asker: String,
    pub asker_id: String,
    pub cli: String,
    pub text: String,
    pub note: String,
}

/// The launcher and model a role route picked for an automatic board trigger card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoWorker {
    pub launcher: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

pub struct BoardAbove {
    /// The signed-in person's first name, for what they decide.
    pub person_name: fn(&Core) -> Option<String>,
    /// What Sikemux keeps for the agent, for after its task in the same letter.
    /// Knowledge is picked by the words of `task`, a lead's own, when given, and
    /// of the agent's card.
    pub memory_brief: fn(&Core, &str, Option<&str>) -> Option<String>,
    /// Syncs project decisions into the unified signed Kernel Spec ledger and delta stream.
    pub memory_decision_changed:
        fn(&Core, &str, Vec<sikemux_view::slice::Decision>, u64, bool, String),
    /// Hands an agent a note from the board about its cards, with a line for the app.
    pub messages_from_board: for<'a> fn(&'a Arc<Core>, String, String, String) -> Told<'a>,
    /// Hands an agent a trigger's note, reopening it when it has closed and waking it when it
    /// sleeps, and answers the agent that took it, or none when it could not be reopened.
    pub messages_reopening: for<'a> fn(&'a Arc<Core>, String, String, String) -> Reached<'a>,
    /// A trigger's text as the letter its agent reads, under the given note.
    pub trigger_letter: fn(String, String) -> String,
    /// Hands an agent the person's overruling of a decision as an answer.
    pub messages_overruled: for<'a> fn(&'a Arc<Core>, Overruled) -> Told<'a>,
    /// Whether an unlinked question/hold the agent raised blocks it on the person.
    pub questions_blocks_on_person: fn(&Core, &str) -> bool,
    /// The unlinked question of the agent's that blocks it on the person.
    pub questions_blocking: fn(&Core, &str) -> Option<String>,
    /// Whether ask/question `id` is currently open, routed to the person, and not snoozed.
    pub ask_waits_on_person: fn(&Core, &str) -> bool,
    /// The boards changed, so open questions are looked at again.
    pub questions_boards_changed: fn(&Core),
    /// The short name a goal was given for `source_title`, once it has one.
    pub goal_title: fn(&Core, &str, u64, &str) -> Option<String>,
    /// Drops any cached short name for `(project, card)` when its title changes.
    pub goal_title_forget: fn(&Core, &str, u64),
    /// Asks for a short name for a new goal.
    pub goal_name_new: fn(&Arc<Core>, &str, u64, &str),
    /// When a repeating trigger is next due after `now`.
    pub triggers_next_after: fn(&TriggerWhen, u64, u64) -> Option<u64>,
    /// The triggers that add cards to the project's board.
    pub triggers_on_board: fn(&Core, &str) -> Vec<ChatTrigger>,
    /// Count of active triggers bound to `(project, work_id)` and their soonest next fire timestamp.
    pub work_trigger_summary: fn(&Core, &str, u64) -> (u32, Option<u64>),
    /// The triggers bound to `(project, work_id)`, soonest first.
    pub work_triggers: fn(&Core, &str, u64) -> Vec<ChatTrigger>,
    /// Auto-pauses (without deleting) all triggers bound to `(project, work_id)` and returns how many paused.
    pub work_pause_triggers: fn(&Core, &str, u64) -> u32,
    /// Cancels specific trigger IDs (used when wait barriers settle, asks resolve, or cards close/drop).
    pub triggers_cancel_ids: fn(&Core, &[u64]),
    /// Count of pending suggested playbook rules for `(project, work_id)`.
    pub work_rule_suggestion_count: fn(&Core, &str, u64) -> u32,
    /// An agent recorded a decision itself: its chat shows it, with Overrule.
    pub chief_decided: fn(&Core, &str, Option<u64>, &sikemux_view::slice::Decision),
    /// The person overruled a decision: the chief keeps what that undid.
    pub chief_overruled: fn(&Core, &str, Option<u64>, Decision<'_>, Vec<String>),
    /// What overruling the decision kept, when it can be undone.
    pub chief_undoable: fn(&Core, &str, Option<u64>, u64) -> Result<Overrule, String>,
    /// The overruling was undone: what it kept goes back.
    pub chief_overrule_undone: Undone,
    /// The board closed a card by itself once the project's check passed on `commit`: the chief's
    /// chat says so, with Undo.
    pub chief_card_closed: fn(&Core, &str, u64, &str, &str),
    /// The person reopened a card the board closed by itself.
    pub chief_card_reopened: fn(&Core, &str, u64),
    /// A card the agent held closed, with whether the agent closed it itself.
    pub task_closed: fn(&Core, &str, bool),
    /// A board card transitioned to Done, with project folder, card id, and optional result note.
    pub card_done: fn(&Core, &str, u64, Option<&str>),
    /// What a chat says when it starts on its agent's own model because an org's key, named by
    /// the provider or routed model, may not run in the folder.
    pub org_moved: fn(&Core, &Path, Option<&str>, Option<&str>) -> Option<Value>,
    /// Clamps a board-launched agent's permission mode under the project's org policy and
    /// Viewer/inactive link guard, returning `(clamped_mode, optional_notice)`.
    pub enforce_launch_mode: EnforceLaunchMode,
    /// The agent that started the agent, when it runs on a linked host.
    pub hosts_started_by: fn(&Core, &str) -> Option<String>,
    /// The rows of linked hosts' agents changed.
    pub hosts_rows_moved: fn(&Core),
    /// The boards kept under these keys changed, for the project's other hosts to hear.
    pub records_changed: fn(&Arc<Core>, Vec<String>),
    /// The folders of this host's projects whose record another host keeps.
    pub records_elsewhere: fn(&Core) -> Vec<String>,
    /// Has the home of the project at this folder make a change to its record, when another
    /// host keeps it; refuses when the home is out of reach. Called off the async workers.
    pub records_act: RecordAct,
    /// Sends the home of the project at this folder a change to its record, to make once it is
    /// in reach, when another host keeps it; answers whether it went.
    pub records_post: fn(&Core, &str, &str, Value) -> bool,
    /// Resolves the launcher, model and effort for an automatic board trigger card from the
    /// project's role routing, or none to fall back to the default usable launcher.
    pub resolve_auto_worker: ResolveAutoWorker,
    /// Binds an agent to a root Work id (and optional spend cap) in `swarm_safety` without
    /// calling back into `boards.state`.
    pub swarm_bind_agent_work: fn(&Core, &str, &str, u64, Option<f64>),
    /// Mirrors a Work's `GoalBudget.max_usd` cap into `swarm_safety`.
    pub swarm_set_work_budget: fn(&Core, &str, u64, Option<f64>),
    /// A Done Work card was reopened by the person (project, card_id, prev_owner_agent_id, group).
    pub work_reopened: fn(&Core, &str, u64, Option<&str>, Option<&str>),
    /// The person performed an inline action on Work `id`, clearing any Work->Chat bounce window.
    pub work_inline_action: fn(&Core, u64),
    /// A typed baton hop occurred on Work `id` (kind, is_agent, agent_id, to_group).
    pub baton_hop: BatonHopCallback,
}

pub type BatonHopCallback =
    fn(&Core, u64, sikemux_view::work::BatonHopKind, bool, Option<&str>, Option<&str>);
