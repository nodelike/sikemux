use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::schema::v1::{
    ContentBlock, Error as AcpError, ImageContent, Implementation, InitializeRequest,
};
use agent_client_protocol::schema::ProtocolVersion;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::acp::air;
use crate::acp::failure::{sounds_offline, Failure};
use crate::agent_accounts::antigravity as accounts;
use crate::agent_catalog::ChatDriver;
use crate::server::chat::prompt::{command_parts, prompt_blocks};
use sikemux_wire::protocol::{ChatContext, ChatLaunch, PermissionMode};

use super::super::antigravity;
use super::super::mcp_calls;
use super::super::parts::inline_picture;
use super::super::process::{Lines, Process, Writer};
use super::super::rpc::{error_text, Rpc};
use super::super::session::{Telling, TurnEnd};

pub(super) const COMPACT: &str = "compact";
pub(super) const IDLE_COMPACT_WAIT: Duration = Duration::from_secs(180);
pub(super) const COMPACT_CANCEL_SETTLE: Duration = Duration::from_secs(2);
pub(super) const POST_COMPACT_DRAIN: Duration = Duration::from_secs(5);

/// How long a reply the agent began on its own stays quiet after its usage before it counts as over.
pub(super) const UNPROMPTED_QUIET: Duration = Duration::from_secs(3);

/// Error code an agent returns when a prompt or new session requires sign-in.
pub(super) const AUTH_REQUIRED: i64 = -32000;

pub(super) const CANCEL_RETRY_DELAYS: [Duration; 10] = [
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(300),
    Duration::from_millis(500),
    Duration::from_millis(750),
    Duration::from_millis(1_000),
    Duration::from_millis(1_000),
    Duration::from_millis(1_500),
    Duration::from_millis(1_500),
];

pub(super) fn is_cancelling_prompt_error(error: &Value) -> bool {
    describe(error)
        .to_ascii_lowercase()
        .contains("the running prompt is being cancelled")
}

/// Shows a saved session of an agent that keeps one Sikemux can read, as the agent would
/// replay it on loading it.
pub fn replay_saved(launch: &ChatLaunch, session: &str, sink: &Telling) -> Result<(), String> {
    let agent = crate::agent_catalog::AgentKind::from_name(&launch.provider)
        .ok_or_else(|| format!("{} keeps no sessions Sikemux reads", launch.provider))?;
    let servers = server_names(launch);
    for mut update in crate::sessions::history(agent, session, &launch.cwd)? {
        if !crate::server::chat::prompt::drop_for_agent(&mut update) {
            continue;
        }
        mcp_calls::as_mcp_call(&mut update, &servers);
        sink.update(session, update);
    }
    Ok(())
}

pub(super) use crate::server::chat::cap::ANTIGRAVITY_COMPACT_FOCUS_CHARS;

pub(super) fn antigravity_compact_focus(keep_list: &str) -> String {
    const PERSON_HEADING: &str = "\n\nThe person's messages, oldest first:";
    const CUT: &str = " [cut]";
    let trimmed = keep_list.trim();
    if trimmed.is_empty() {
        return crate::server::chat::cap::IDLE_FOCUS.to_owned();
    }
    if trimmed.chars().count() <= ANTIGRAVITY_COMPACT_FOCUS_CHARS {
        return trimmed.to_owned();
    }
    if let Some((before, after)) = trimmed.split_once(PERSON_HEADING) {
        let max_person = ANTIGRAVITY_COMPACT_FOCUS_CHARS * 40 / 100;
        let person_body = if after.chars().count() + PERSON_HEADING.len() <= max_person {
            after.to_owned()
        } else {
            let room = max_person.saturating_sub(PERSON_HEADING.len());
            let mut lines = Vec::new();
            let mut left = room;
            for line in after.trim_start_matches('\n').lines().rev() {
                let len = line.chars().count() + 1;
                if let Some(rest) = left.checked_sub(len) {
                    left = rest;
                    lines.push(line.to_owned());
                } else if lines.is_empty() && left > 1 + CUT.len() {
                    let take = left - 1 - CUT.len();
                    let mut clipped: String = line.chars().take(take).collect();
                    clipped.push_str(CUT);
                    lines.push(clipped);
                    break;
                } else {
                    break;
                }
            }
            lines.reverse();
            if lines.is_empty() {
                String::new()
            } else {
                format!("\n{}", lines.join("\n"))
            }
        };
        let suffix = if person_body.is_empty() {
            String::new()
        } else {
            format!("{PERSON_HEADING}{person_body}")
        };
        let prefix_budget =
            ANTIGRAVITY_COMPACT_FOCUS_CHARS.saturating_sub(suffix.chars().count() + CUT.len());
        let mut kept: String = before.chars().take(prefix_budget).collect();
        if kept.len() < before.len() {
            kept.push_str(CUT);
        }
        kept.push_str(&suffix);
        return kept;
    }
    let kept: String = trimmed
        .chars()
        .take(ANTIGRAVITY_COMPACT_FOCUS_CHARS)
        .collect();
    format!("{kept}{CUT}")
}

pub(super) fn is_antigravity(launch: &ChatLaunch) -> bool {
    crate::agent_catalog::AgentKind::from_name(&launch.provider)
        == Some(crate::agent_catalog::AgentKind::Antigravity)
}

pub(super) fn on_free_models(launch: &ChatLaunch) -> bool {
    launch.model_provider.is_none()
        && crate::agent_catalog::agent(&launch.provider).is_some_and(|entry| entry.free_models)
}

pub(super) fn free_model_failure(said: String) -> TurnEnd {
    if sounds_offline(&said) {
        return TurnEnd::Refused(said);
    }
    TurnEnd::Failed {
        failure: Failure {
            details: Some(said),
            ..Failure::other(FREE_MODEL_FAILED)
        },
        response: None,
    }
}

pub(super) const FREE_MODEL_FAILED: &str = "The model didn't answer. Free models come and go: pick another in the model menu, or chat with an agent you're signed in to.";

pub(super) fn compact_word(launch: &ChatLaunch) -> &'static str {
    match crate::agent_catalog::agent(&launch.provider).and_then(|entry| entry.chat.as_ref()) {
        Some(ChatDriver::Acp { compact, .. }) => compact,
        _ => COMPACT,
    }
}

pub(super) fn advertises_compact(update: &Value, word: &str) -> bool {
    update["sessionUpdate"] == "available_commands_update"
        && update["availableCommands"]
            .as_array()
            .is_some_and(|commands| {
                commands
                    .iter()
                    .any(|command| command["name"] == word || command["name"] == COMPACT)
            })
}

/// Normalizes or inserts `/compact` into the agent's advertised command list.
pub(super) fn offer_compact(update: &mut Value, word: &str) {
    if update["sessionUpdate"] != "available_commands_update" {
        return;
    }
    let Some(commands) = update["availableCommands"].as_array_mut() else {
        return;
    };
    if let Some(own) = commands.iter_mut().find(|command| command["name"] == word) {
        own["name"] = json!(COMPACT);
    } else if !commands.iter().any(|command| command["name"] == COMPACT) {
        commands.insert(
            0,
            json!({ "name": COMPACT, "description": "Summarize the conversation to free up context." }),
        );
    }
}

pub(super) fn in_own_words(text: String, word: &str) -> String {
    match command_parts(&text) {
        Some((name, rest)) if word != COMPACT && name.eq_ignore_ascii_case(COMPACT) => {
            format!("/{word} {rest}").trim_end().to_owned()
        }
        _ => text,
    }
}

pub(super) fn server_names(launch: &ChatLaunch) -> Arc<[String]> {
    launch
        .mcp_servers
        .iter()
        .filter_map(|server| server["name"].as_str().map(str::to_owned))
        .collect()
}

pub(super) fn describe(error: &Value) -> String {
    serde_json::from_value::<AcpError>(error.clone())
        .map_or_else(|_| error_text(error), |error| error.to_string())
}

#[derive(Debug)]
pub(super) enum Refused {
    SignIn(String),
    Other(String),
}

impl Refused {
    pub(super) fn of(error: &Value) -> Self {
        let said = describe(error);
        if error.get("code").and_then(Value::as_i64) == Some(AUTH_REQUIRED) {
            Self::SignIn(said)
        } else {
            Self::Other(said)
        }
    }
}

impl From<String> for Refused {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl From<&str> for Refused {
    fn from(error: &str) -> Self {
        Self::Other(error.to_owned())
    }
}

/// Cap inline pictures so agents that do not resize stay within model payload limits.
pub(super) const MAX_IMAGE_BYTES: u64 = 3_750_000;

pub(super) fn with_pictures(blocks: Vec<ContentBlock>, images: bool) -> Vec<ContentBlock> {
    if !images {
        return blocks;
    }
    let mut sent = Vec::with_capacity(blocks.len());
    for block in blocks {
        let picture = match &block {
            ContentBlock::ResourceLink(link) => inline_picture(&link.uri, MAX_IMAGE_BYTES),
            _ => None,
        };
        sent.push(block);
        sent.extend(
            picture
                .map(|(media_type, data)| ContentBlock::Image(ImageContent::new(data, media_type))),
        );
    }
    sent
}

pub(super) fn params(message: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(message).map_err(|error| error.to_string())
}

pub(super) fn set(value: &mut Value, key: &str, field: Value) {
    if value.is_null() {
        *value = json!({});
    }
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_owned(), field);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct BufferedSteer {
    pub(super) text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) context: Vec<ChatContext>,
}

impl BufferedSteer {
    pub(super) fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.paths.is_empty() && self.context.is_empty()
    }
}

pub(super) fn combine_buffered_steers(
    prefix: Vec<String>,
    steers: Vec<BufferedSteer>,
    trailing: Option<BufferedSteer>,
) -> (String, Vec<String>, Vec<ChatContext>) {
    let mut texts = Vec::new();
    for part in prefix {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            texts.push(trimmed.to_owned());
        }
    }
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    let mut context = Vec::new();
    for steer in steers.into_iter().chain(trailing) {
        let trimmed = steer.text.trim();
        if !trimmed.is_empty() {
            texts.push(trimmed.to_owned());
        }
        paths.extend(
            steer
                .paths
                .into_iter()
                .filter(|path| seen.insert(format!("path:{path}"))),
        );
        context.extend(
            steer
                .context
                .into_iter()
                .filter(|item| seen.insert(format!("uri:{}", item.uri))),
        );
    }
    (texts.join("\n\n"), paths, context)
}

pub(super) fn is_command_request(request: &Value) -> bool {
    request
        .get("prompt")
        .and_then(Value::as_array)
        .and_then(|blocks| blocks.first())
        .and_then(|block| block.get("text"))
        .and_then(Value::as_str)
        .is_some_and(|text| command_parts(text).is_some())
}

pub(super) fn append_steered_blocks(
    request: &mut Value,
    steered: Vec<BufferedSteer>,
    embedded_context: bool,
    images: bool,
) -> Result<(), String> {
    let (text, paths, context) = combine_buffered_steers(Vec::new(), steered, None);
    if text.is_empty() && paths.is_empty() && context.is_empty() {
        return Ok(());
    }
    let blocks = with_pictures(
        prompt_blocks(text, paths, context, embedded_context)?,
        images,
    );
    let mut extra = serde_json::to_value(blocks)
        .map_err(|error| error.to_string())?
        .as_array()
        .cloned()
        .unwrap_or_default();
    if let Some(prompt) = request.get_mut("prompt").and_then(Value::as_array_mut) {
        if prompt
            .last()
            .and_then(|block| block.get("type"))
            .and_then(Value::as_str)
            == Some("text")
        {
            if let Some(text) = extra
                .first_mut()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .and_then(|block| block.get_mut("text"))
            {
                if let Some(s) = text.as_str() {
                    *text = Value::String(format!("\n\n{s}"));
                }
            }
        }
        prompt.extend(extra);
    }
    Ok(())
}

pub(super) fn account_of(launch: &ChatLaunch) -> Result<Option<accounts::OnAccount>, String> {
    match is_antigravity(launch) {
        true => accounts::added_in(&launch.env)?
            .map(|added| added.chat())
            .transpose(),
        false => Ok(None),
    }
}

pub(super) fn hermes_env(mode: PermissionMode) -> (String, String) {
    let value = match mode {
        PermissionMode::Bypass => "1",
        PermissionMode::WorkspaceWrite | PermissionMode::Auto => "0",
    };
    ("HERMES_YOLO_MODE".to_owned(), value.to_owned())
}

pub(super) fn spawn(
    launch: &ChatLaunch,
    account: Option<&accounts::OnAccount>,
    startup_log: Option<&accounts::StartupLog>,
) -> Result<(Process, Writer, Lines), String> {
    let (mut args, mut env) = match is_antigravity(launch) {
        true => (
            antigravity::launch_args(launch.permission_mode),
            antigravity::launch_env(&launch.env, launch.model.as_deref()),
        ),
        false => {
            let mut env = Vec::new();
            if launch.provider == "hermes" {
                env.push(hermes_env(launch.permission_mode));
            }
            (Vec::new(), env)
        }
    };
    if let Some(account) = account {
        args.extend(account.args());
        env.push(account.env());
    } else if let Some(log) = startup_log {
        args.extend(log.args());
    }
    Process::spawn(launch, args, env)
}

pub(super) fn initialize(antigravity: bool) -> InitializeRequest {
    let capabilities = if antigravity {
        air::antigravity_client_capabilities()
    } else {
        air::client_capabilities()
    };
    InitializeRequest::new(ProtocolVersion::V1)
        .client_capabilities(capabilities)
        .client_info(Implementation::new("sikemux", env!("CARGO_PKG_VERSION")))
}

pub(super) async fn call(
    rpc: &Rpc,
    method: &str,
    message: impl Serialize,
    wait: Option<Duration>,
) -> Result<Value, String> {
    rpc.start(method, params(message)?)
        .map_err(|error| describe(&error))?
        .answer(wait)
        .await
        .map_err(|error| describe(&error))
}
