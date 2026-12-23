use agent_client_protocol::schema::v1::PromptRequest;
use serde_json::Value;
use sikemux_fold::UpdateKind;
use sikemux_process::sync::Locked;

use crate::server::chat::prompt::prompt_blocks;

use super::super::antigravity;
use super::super::session::{Prompt, Steered};
use super::helpers::{params, with_pictures, BufferedSteer};
use super::prompt::Driver;

impl Driver {
    pub(super) fn track_antigravity_tool(&self, update: &Value) {
        let Some(kind) = UpdateKind::of(update) else {
            return;
        };
        if !kind.is_tool() {
            return;
        }
        let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
            return;
        };
        let reloading = self.sink.reloading();
        let missing_mcp = self.antigravity
            && !reloading
            && self
                .servers
                .iter()
                .any(|server| server == crate::launch::tools::TOOLS_SERVER)
            && antigravity::is_missing_sikemux_tools_error(update);
        let mut turns = self.turns.locked();
        if !reloading && !sikemux_fold::update::is_steps_tool(update) {
            turns.turn_had_tools = true;
            turns.started_tool_ids.insert(id.to_owned());
        }
        if missing_mcp {
            turns.missing_sikemux_tools = true;
            turns.missing_mcp_tool_ids.insert(id.to_owned());
        }
    }

    pub(super) fn steer_into_turn(
        &self,
        session_id: &str,
        embedded_context: bool,
        images: bool,
        prompt: Prompt,
    ) -> Result<Steered, String> {
        if !self.sink.running() {
            return Ok(Steered::PromptRequired);
        }
        {
            let mut turns = self.turns.locked();
            turns.embedded_context = embedded_context;
            turns.images = images;
            let waiting_or_retrying =
                turns.prompt_waiting == Some(turns.prompted) || turns.cancel_retrying > 0;
            if turns.compacting || waiting_or_retrying {
                let held = BufferedSteer {
                    text: prompt.text,
                    paths: prompt.paths,
                    context: prompt.context,
                };
                if !held.is_empty() {
                    turns.steered_during_compact.push(held);
                }
                return Ok(Steered::Injected);
            }
        }
        let blocks = prompt_blocks(prompt.text, prompt.paths, prompt.context, embedded_context)?;
        let blocks = with_pictures(blocks, images);
        let request = params(PromptRequest::new(session_id.to_owned(), blocks))?;
        let turn = {
            let mut turns = self.turns.locked();
            turns.unanswered += 1;
            turns.prompted
        };
        if let Err(error) = self.send_prompt(turn, request) {
            self.turns.locked().carried_on(turn);
            return Err(error);
        }
        Ok(Steered::Injected)
    }
}
