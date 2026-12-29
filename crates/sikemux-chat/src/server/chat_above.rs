//! What chats ask of the features built over them. They cannot name those features, so a core
//! is built with these, one function for each.

use std::any::Any;
use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;
use sikemux_view::chat::FailureKind;
use sikemux_view::questions::QuestionChoice;
use sikemux_view::slice::Decision;
use sikemux_view::turn::TurnState;
use sikemux_wire::protocol::{ChatContext, ChatInfo, ChatLaunch, SessionInfo};

use crate::agent_accounts::usage::UsageWindow;
use crate::agent_accounts::Book;

use super::chat::feed::Feed;
use super::chat::{Activity, Chat, Ending, Fault, Respond, Saved};
use super::workspace::ChatChoice;
use super::{Core, CoreResult};

/// An agent, the dialog's id, its header, its text and what the person may choose.
type AskForDialog = fn(&Core, &str, String, &str, &str, Vec<QuestionChoice>) -> Result<(), String>;

/// Something that takes a while, such as starting a chat.
type Doing<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A provider, a launch, whether it answers the person's own message, and which accounts may
/// be picked by their id.
type AccountWithRoom = fn(&Core, &str, &ChatLaunch, bool, &dyn Fn(&str) -> bool) -> Option<String>;

/// The agent, the person's words and files, and the ask they reply on, to the ask they are.
pub type PersonAsked = fn(&Core, &str, &str, &[String], Option<u64>) -> Option<u64>;

/// How an untracked chat (such as a remote worker in a managed host mirror) restarts in place
/// on a new model or harness without creating a workspace record.
pub struct RestartChat {
    pub agent_id: String,
    pub cwd: std::path::PathBuf,
    pub provider: String,
    pub profile_id: Option<String>,
    pub launcher: Option<String>,
    pub model: Option<String>,
    pub model_provider: Option<String>,
    pub effort: Option<String>,
    pub resume_id: Option<String>,
    pub permission_mode: crate::launch::PermissionMode,
    pub started_by: Option<String>,
    pub waits_for_person: bool,
}

pub struct ChatAbove {
    /// Starts the agent's chat again on what it saved, waiting for the person or not.
    pub start_saved: for<'a> fn(&'a Arc<Core>, &'a str, bool) -> Doing<'a, CoreResult<()>>,
    /// Restarts an untracked chat in place on its worktree without persisting a workspace record.
    pub restart_untracked: for<'a> fn(&'a Arc<Core>, RestartChat) -> Doing<'a, CoreResult<()>>,
    /// Starts the agent's chat when it is not running, as `start_saved` does underneath.
    pub ensure_running: for<'a> fn(&'a Arc<Core>, &'a str, bool) -> Doing<'a, CoreResult<()>>,
    /// Wakes the agent's chat and waits until it is ready for a prompt.
    pub wake_chat: for<'a> fn(&'a Arc<Core>, String) -> Doing<'a, CoreResult<()>>,
    /// Starts a new chat as chosen and answers its agent's id.
    pub start_new: for<'a> fn(&'a Arc<Core>, ChatChoice) -> Doing<'a, CoreResult<String>>,
    /// Gives a launch a home of its own for agents that keep one; whether it changed.
    pub own_home: for<'a> fn(&'a Core, &'a mut ChatLaunch) -> Doing<'a, bool>,
    /// The Sikemux tool instructions for `provider` in `cwd`.
    pub tool_instructions: for<'a> fn(&'a Core, &'a str, &'a str, &'a Path) -> Doing<'a, String>,
    /// What an agent's turn starts with: a chief's digest of what happened since its last turn
    /// (suppressed on Turn 1 when `carries_carryover` is true), and any lead's calm reports.
    pub turn_digest: for<'a> fn(&'a Arc<Core>, &'a str, bool) -> Doing<'a, Vec<ChatContext>>,
    /// Takes buffered calm reports waiting for `agent`, records their worker letters on its chat
    /// feed, and returns their hidden turn context so they appear before the incoming prompt.
    pub calm_reports: fn(&Core, &str) -> Option<ChatContext>,
    /// Reports whether the turn carrying `turn_digest` was delivered to the backend.
    pub turn_digest_result: fn(&Core, &str, bool),
    /// How a turn of a chat on `account` ended: answered, or refused for the account's sign-in
    /// or plan/verification status, which keeps that account off new chats.
    pub agent_accounts_turn_ended:
        fn(&Arc<Core>, &str, Option<&str>, Option<&crate::acp::failure::Failure>),
    /// Enriches a `sikemux://artifact/<id>` chat context item with version ordinal and status.
    pub artifact_context: fn(&Core, &str, &str, &str) -> Option<String>,
    /// Resolves a `TurnShown` picture id to its saved image file on disk, when still kept.
    pub turn_picture_path: fn(&Core, &str) -> Option<std::path::PathBuf>,
    /// What the agent is told with the person's next message, once.
    pub board_take_note: fn(&Core, &str) -> Option<ChatContext>,
    /// The agent's calls still open to the person, told with each message of theirs.
    pub questions_open_calls: fn(&Core, &str) -> Option<ChatContext>,
    /// What an agent hears with its next turn of the rules kept from its chat that the person
    /// removed, which are then done with.
    pub memory_take_removed: fn(&Core, &str) -> Option<ChatContext>,
    /// A chat is ready: the lines of rules the person removed since go at its end.
    pub memory_chat_ready: fn(&Core, &Chat),
    /// What the chief is handed as it starts: how it works, then the project's rules and knowledge.
    pub chief_brief: fn(&Core, &Path) -> String,
    /// The chief's chat is ready and its saved history shown: the lines it keeps that this feed has
    /// not had go at its end, each under the time it was first made.
    pub chief_chat_ready: fn(&Core, &Chat),
    /// A chat closed or asleep was taken up on `feed` from what an earlier core kept of it: the
    /// lines Sikemux added to it since go at its end.
    pub kept_feed_taken_up: fn(&Core, &str, &Arc<Feed>),
    /// A chat an earlier core ran goes on in a feed of a new name, holding all the old one held,
    /// so lines put on the old one are not put there again.
    pub feed_moved: fn(&Core, &str, &str, &str),
    /// The person wrote to `agent_id` themselves. Written to a chief, they are with it, and an away
    /// block with no call in it is done with; written to another agent, its chief's next digest
    /// reads that chat.
    pub chief_person_wrote: fn(&Core, &str),
    /// The person sent a prompt with `context` to `agent_id`; notifies any open ask referenced by
    /// `sikemux://call/<id>` that the agent has their reply.
    pub person_calls_replied: fn(&Core, &str, &[ChatContext]),
    /// Something the agents here show changed: the hosts their teammates run on hear each row
    /// that differs from what they were last told.
    pub hosts_rows_moved: fn(&Core),
    /// Gives a chat about to start the tools that are its own: those the launch
    /// offers in its environment, and only for its agent.
    pub launching_own_tools: fn(&Core, &mut ChatLaunch),
    /// Types what the person wrote to a terminal agent into its terminal once its CLI takes a
    /// prompt, waking it on its saved session first when its terminal has ended.
    pub messages_from_person: fn(&Arc<Core>, &str, String) -> CoreResult<()>,
    /// The person wrote to the agent, so it may take turns of its own again, and what waited for
    /// them goes on.
    pub messages_person_wrote: fn(&Core, &str),
    /// The person's `text` reached the agent: it is an ask until answered or in the app they run,
    /// or a reply on the ask it names. Gives the ask's number.
    pub now_person_asked: PersonAsked,
    /// The agent called a tool, by the name its CLI gives it.
    pub messages_used_tool: fn(&Core, &str, &str),
    /// The agent did something besides messaging other agents, which ends any
    /// loop it was in: the messages held between it and another agent go on.
    pub messages_worked: fn(&Core, &str),
    /// What the plugins set for an agent, terminal or task started in `cwd`,
    /// asked of the project that holds it.
    pub plugins_agent_environment: fn(&Core, &Path) -> BTreeMap<String, String>,
    /// Takes a question asked with a CLI's own tool, such as Claude's
    /// AskUserQuestion or Codex's request_user_input, into the same questions,
    /// and says what the agent is told in place of an answer.
    pub questions_ask_from_cli: fn(&Arc<Core>, &str, &Value) -> String,
    /// The chat's turn ended by itself: its reply may send it back, over an offer a project rule
    /// covers or a wait with nothing set to wake it.
    pub questions_reply_read: fn(&Arc<Core>, &str),
    /// Closes the question on `agent_id`'s dialog `only`, or on all its dialogs,
    /// when they no longer wait.
    pub questions_withdraw_dialogs: fn(&Core, &str, Option<&str>),
    /// Puts the messages waiting for the chat in its feed, as it starts or wakes.
    pub messages_seed: fn(&Core, &Feed, &str),
    /// Puts the chat's triggers in its feed, as it starts or wakes.
    pub triggers_seed: fn(&Core, &Feed, &str),
    /// How old a reading may grow before it says so: three of the app's reads missed.
    /// Keeps the plan limits a chat's agent reported on the account `account_id` as that account's
    /// reading, telling clients when it changed.
    pub agent_accounts_note_live: fn(&Core, &str, Option<&str>, Vec<UsageWindow>),
    /// The project's decisions still standing that were made since `since`, newest first, at
    /// most `most`: every goal's, and those made on no goal.
    pub board_standing_since: fn(&Core, &str, u64, usize) -> Vec<Decision>,
    /// Project and goal rules kept for the agent after a compaction, without repeating
    /// decisions, knowledge or agent notes already sent at launch.
    pub memory_after_compaction: fn(&Core, &str) -> Option<String>,
    /// Ultra-lean active person requests and recent un-asked project artifacts handed to
    /// `@Chief` across compactions so overnight work survives repeated compactions.
    pub chief_compaction_continuity: fn(&Core, &str) -> Option<String>,
    /// What a chat the person starts in `cwd` is handed as it begins: the
    /// project's rules and the knowledge that names nothing in particular. A
    /// goal's rules and decisions, and knowledge about what its work names, come
    /// later through `memory_list`.
    pub memory_for_chat: fn(&Core, &Path) -> Option<String>,
    /// Current global memory revision counter (rules, knowledge, decisions).
    pub memory_revision: fn(&Core) -> u64,
    /// Compact cache-safe diff of memory updates for `project` since `since_rev`.
    pub memory_delta: fn(&Core, &str, u64) -> (u64, Option<String>),
    /// KV-cache-safe JIT path sideband for repo paths referenced in a turn's text.
    pub memory_jit: fn(&Core, &str, &str, &str) -> Option<String>,
    /// Asks the person something a dialog in `agent_id`'s process is blocked on.
    pub questions_ask_for_dialog: AskForDialog,
    /// How `agent_id`'s turn stands, worked out now from its own facts alone.
    pub turn_state_now: fn(&Core, &str) -> Option<TurnState>,
    /// The account of this provider next in line for this launch, among those `among` lets
    /// through by their id.
    pub account_with_room: AccountWithRoom,
    /// Spends a saved reset for the launch's model when the rule says one should go at its
    /// limit, answering the account it refilled.
    pub refill_at_limit:
        for<'a> fn(&'a Arc<Core>, &'a str, &'a ChatLaunch) -> Doing<'a, Option<String>>,
    /// Another agent that has room to take a chat of this provider over, in this folder.
    pub other_agent_with_room: fn(&Book, &str, &Path) -> Option<&'static str>,
    /// How a turn stands, as its agent is told.
    pub turn_told: fn(&TurnState) -> Option<ChatContext>,
    /// Answers a permission request of a worker on a linked host; false when it is not one.
    pub permit_elsewhere: fn(&Core, &str, &str, Option<String>) -> bool,
    /// What a checkout in this folder gives the programs started in it.
    pub checkout_environment: fn(&Core, &Path) -> Vec<(String, String)>,
    /// Finds a saved session by its id, of this CLI when given.
    pub locate_saved: fn(&Core, &str, Option<&str>) -> Result<Saved, String>,
    /// The note for an agent on a linked host, scoped to `caller`'s Space boundary.
    pub note_elsewhere: fn(&Core, &str, &str) -> Option<String>,
    /// Resolves a team member on a linked host (open or closed) named `name` in `caller`'s project.
    pub mention_elsewhere: fn(&Core, &str, &str) -> Option<sikemux_view::chat::NamedAgent>,
    /// Asks the linked hosts for an agent by id, name or `Name on host`, when none here goes by it.
    pub find_elsewhere: for<'a> fn(&'a Arc<Core>, &'a str, &'a str) -> Doing<'a, ()>,
    /// The calls open to the person in the chat's project, what the chat waits on, and where
    /// each of its workers stands.
    pub open_work: fn(&Core, &str) -> Vec<String>,
    /// Compact structured `WorkingStateStore` snapshot for active works in `project`.
    pub carryover_working_state: fn(&Core, &str, &str) -> Option<String>,
    /// Compact single-line `AssetRef` pointers for `project` (IDs/metadata only, never bodies).
    pub carryover_assets: fn(&Core, &str, &str) -> Vec<String>,
    /// Files modified by this chat in `project`, relative to `cwd`, noting uncommitted ones.
    pub handoff_files: fn(&Core, &str, &str, &Path) -> Vec<String>,
    /// Everything that follows an agent hears what it just did.
    pub note_activity: fn(&Core, &str, Activity<'_>),
    /// A turn, or the agent, ended this way.
    pub note_ending: fn(&Arc<Core>, &str, Ending),
    /// The agent stopped running, whether it ended by itself or was closed.
    pub note_agent_gone: fn(&Core, &str),
    /// A chat's CLI reported its cumulative USD session cost on a live update.
    pub spend_reported: fn(&Arc<Core>, &str, f64),
    /// The chats as clients are sent them.
    pub chat_infos: fn(&Core) -> Vec<ChatInfo>,
    /// The terminals as clients are sent them.
    pub session_infos: fn(&Core) -> Vec<SessionInfo>,
    /// A chat went away, so the board looks at its cards again.
    pub board_wake: fn(&Core),
    /// The agent's turn no longer waits to be sent again.
    pub inbox_not_retrying: fn(&Core, &str),
    /// The agent's turn failed with these words, this way.
    pub inbox_failed: fn(&Core, &str, &str, Fault, Option<FailureKind>),
    /// A letter the agent did not read goes back to wait for it.
    pub letter_returned: fn(&Core, &str, String),
    /// Whether an agent stopped this one, which waits since for someone that may start it.
    pub stopped_by_agent: fn(&Core, &str) -> bool,
    /// A tool call of the chat moved on: the line, collisions and edits hear of it.
    pub tool_updated: fn(&Core, &Chat, &Value),
    /// What a new chat keeps of its tool calls' edits that have not finished, for `tool_updated`.
    pub new_edits: fn() -> Box<dyn Any + Send + Sync>,
    /// A new secret for an agent to name itself by.
    pub new_token: fn() -> String,
    /// Whether inline reaction GIFs (`[gif: ...]`) are enabled for `agent_id` in `cwd`.
    pub gifs_enabled: fn(&Core, &str, &Path) -> bool,
    /// Evaluates a CLI tool permission request through Sikemux's harness-agnostic Auto Mode
    /// classifier when `PermissionMode::Auto` is active.
    pub evaluate_auto_permission: fn(&Arc<Core>, &str, Value, Value, Respond),
    /// Resets per-turn Auto Mode circuit breaker state when a fresh human prompt arrives.
    pub auto_classifier_human_turn: fn(&Core, &str),
    /// The person opened/attached to or sent a direct message in `agent_id`'s chat.
    pub chat_opened_or_messaged: fn(&Core, &str, Option<&str>),
    /// The person switched an agent's model, account, or harness (`kind`: "model" | "account" | "harness").
    pub executor_switched: ExecutorSwitched,
    /// Computes the org/project autonomy policy lock state for a chat in `project_key` / `cwd`.
    pub permission_policy_lock:
        fn(&Core, Option<&str>, &Path) -> Option<sikemux_view::org_catalog::PermissionPolicyLock>,
    /// Gates `set_permission_mode` switches through `yolo_policy` (including TOCTOU re-checks).
    pub enforce_permission_mode_switch:
        fn(&Core, &str, sikemux_wire::protocol::PermissionMode) -> Result<(), String>,
    /// Gates `set_config` updates that switch permission/approval modes through `yolo_policy`.
    pub enforce_config_mode_switch: fn(&Core, &str, &str, &str) -> Result<(), String>,
}

pub type ExecutorSwitched =
    fn(&Core, &str, &str, Option<&str>, Option<&str>, Option<&str>, Option<&str>);
