use serde_json::{json, Map, Value};
use sikemux_fold::update::notice;
use sikemux_fold::UpdateKind;

use super::super::super::super::states::{self, Subagent, Task as TaskState};
use super::super::super::json::text;
use super::parse::{task_type, workflow_agents};
use super::{Child, Reader, Task};

impl Reader {
    pub(super) fn task_started(&mut self, message: &Value) {
        self.data.others_called = true;
        let Some(task_id) = text(message, "task_id").map(str::to_owned) else {
            return;
        };
        let kind = text(message, "task_type");
        let spawner = text(message, "tool_use_id").map(str::to_owned);
        if text(message, "subagent_type").is_some() || kind == Some("local_agent") {
            if let Some(spawner) = spawner {
                self.spawn_child(&task_id, &spawner, message);
            }
            return;
        }
        let backgrounded = match message.get("is_backgrounded").and_then(Value::as_bool) {
            Some(backgrounded) => backgrounded,
            None => !matches!(kind, Some("local_bash" | "local_agent")),
        };
        if !backgrounded {
            self.data.foreground.insert(task_id, message.clone());
            return;
        }
        if self.data.tasks.contains_key(&task_id) {
            return;
        }
        // Claude Code reports a monitor as a shell; only the spawning tool distinguishes them.
        let monitor = spawner
            .as_deref()
            .and_then(|id| self.data.tools.get(id))
            .is_some_and(|tool| tool.name == "Monitor");
        let task_type = if monitor {
            "monitor".to_owned()
        } else {
            task_type(kind)
        };
        let fallback = match task_type.as_str() {
            "shell" => "Shell",
            "workflow" => "Workflow",
            "monitor" => "Monitor",
            _ => "Background task",
        };
        let description = text(message, "description").unwrap_or(fallback).to_owned();
        let name = text(message, "workflow_name")
            .unwrap_or(&description)
            .to_owned();
        self.data.tasks.insert(
            task_id.clone(),
            Task {
                name: name.clone(),
                ended: false,
                agents: None,
            },
        );
        let mut update = json!({
            "sessionUpdate": UpdateKind::AsyncTaskSpawned,
            "asyncTaskId": task_id,
            "name": name,
            "taskType": task_type,
            "description": description,
            "showInTranscript": message.get("skip_transcript").and_then(Value::as_bool) != Some(true),
            "canStop": true,
        });
        let owner = self.owner_of(spawner.as_deref());
        if let Some(fields) = update.as_object_mut() {
            if let Some(owner) = owner {
                fields.insert("owner".to_owned(), json!(owner));
            }
            if let Some(spawner) = spawner {
                fields.insert("toolCallId".to_owned(), json!(spawner));
            }
        }
        self.sink.update(&self.data.session_id, update);
    }

    fn owner_of(&self, tool_id: Option<&str>) -> Option<String> {
        let parent = self.data.tools.get(tool_id?)?.parent.as_deref()?;
        let session = self.data.children.get(parent)?;
        self.data
            .subagents
            .get(session)
            .map(|child| child.name.clone())
    }

    fn spawn_child(&mut self, task_id: &str, spawner: &str, message: &Value) {
        let session_id = task_id.to_owned();
        // A finished subagent with live background work wakes again under its original call.
        if self.data.subagents.contains_key(task_id) {
            self.resume_child(&session_id, spawner, message);
            return;
        }
        if self.data.children.contains_key(spawner) {
            return;
        }
        let (input, parent_session) = self.data.tools.get(spawner).map_or_else(
            || (Value::Null, self.data.session_id.clone()),
            |tool| (tool.input.clone(), self.session_of(tool.parent.as_deref())),
        );
        let name = states::first_text(&[
            text(&input, "name"),
            text(&input, "description"),
            text(&input, "subagent_type"),
            text(message, "description"),
            text(message, "subagent_type"),
        ])
        .unwrap_or_else(|| states::unnamed(task_id));
        let task = states::first_text(&[
            text(&input, "prompt"),
            text(&input, "description"),
            text(message, "prompt"),
            text(message, "description"),
        ])
        .unwrap_or_else(|| states::UNNAMED_TASK.to_owned());
        let mut spawned = states::spawned(&session_id, &name, &task);
        if let Some(fields) = spawned.as_object_mut() {
            fields.insert("canStop".to_owned(), json!(true));
        }
        self.sink.update(&parent_session, spawned);
        let background = message
            .get("is_backgrounded")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| {
                input.get("run_in_background").and_then(Value::as_bool) == Some(true)
            });
        self.data
            .children
            .insert(spawner.to_owned(), session_id.clone());
        self.data.subagents.insert(
            session_id.clone(),
            Child {
                name,
                parent: parent_session,
                ended: false,
                background,
                model: None,
            },
        );
        for update in self.data.held.remove(spawner).unwrap_or_default() {
            self.sink.update(&session_id, update);
        }
    }

    fn resume_child(&mut self, session_id: &str, spawner: &str, message: &Value) {
        self.data
            .children
            .insert(spawner.to_owned(), session_id.to_owned());
        let Some(child) = self.data.subagents.get_mut(session_id) else {
            return;
        };
        if let Some(background) = message.get("is_backgrounded").and_then(Value::as_bool) {
            child.background = background;
        }
        let parent = child.parent.clone();
        if child.ended {
            child.ended = false;
            self.sink
                .update(&parent, Subagent::Running.update(session_id));
        }
        for update in self.data.held.remove(spawner).unwrap_or_default() {
            self.sink.update(session_id, update);
        }
    }

    pub(super) fn child_model(&mut self, spawner: &str, model: &str) {
        let Some(session) = self.data.children.get(spawner) else {
            return;
        };
        let Some(child) = self.data.subagents.get_mut(session) else {
            return;
        };
        if child.ended || child.model.as_deref() == Some(model) {
            return;
        }
        child.model = Some(model.to_owned());
        let update = sikemux_fold::update::subagent_model(session, model);
        self.sink.update(&child.parent, update);
    }

    pub(super) fn task_progress(&mut self, message: &Value) {
        let Some(id) = text(message, "task_id") else {
            return;
        };
        if let Some(child) = self.data.subagents.get(id).filter(|child| !child.ended) {
            let tokens = message
                .get("usage")
                .and_then(|usage| usage.get("total_tokens"))
                .and_then(Value::as_u64);
            if let Some(tokens) = tokens {
                let update = sikemux_fold::update::subagent_usage(id, tokens);
                self.sink.update(&child.parent, update);
            }
            return;
        }
        let Some(task) = self.data.tasks.get_mut(id).filter(|task| !task.ended) else {
            return;
        };
        let mut update = Map::new();
        update.insert(
            "sessionUpdate".to_owned(),
            json!(UpdateKind::AsyncTaskProgress),
        );
        update.insert("asyncTaskId".to_owned(), json!(id));
        if let Some(progress) = message.get("workflow_progress").and_then(Value::as_array) {
            task.agents = Some(workflow_agents(progress));
        }
        if let Some(agents) = &task.agents {
            update.insert("agents".to_owned(), agents.clone());
        }
        for (from, to) in [
            ("description", "description"),
            ("summary", "summary"),
            ("last_tool_name", "lastToolName"),
        ] {
            if let Some(value) = text(message, from) {
                update.insert(to.to_owned(), json!(value));
            }
        }
        if let Some(usage) = message.get("usage").filter(|usage| usage.is_object()) {
            let field = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
            update.insert(
                "usage".to_owned(),
                json!({
                    "totalTokens": field("total_tokens"),
                    "toolUses": field("tool_uses"),
                    "durationMs": field("duration_ms"),
                }),
            );
        }
        self.sink
            .update(&self.data.session_id, Value::Object(update));
    }

    pub(super) fn task_ended(
        &mut self,
        task_id: &str,
        status: &str,
        summary: Option<&str>,
        output: Option<&str>,
    ) {
        if let Some(child) = self.data.subagents.get_mut(task_id) {
            let Some(state) = states::outcome(status).map(Subagent::from) else {
                return;
            };
            if child.ended {
                return;
            }
            child.ended = true;
            let (parent, background, name) =
                (child.parent.clone(), child.background, child.name.clone());
            // An agent whose spawner already finished reports directly to the chat.
            let reports_to_chat = parent == self.data.session_id
                || self
                    .data
                    .subagents
                    .get(&parent)
                    .is_some_and(|spawner| spawner.ended);
            let woke = (background && reports_to_chat).then_some(name);
            self.sink.update(&parent, state.update(task_id));
            if let Some(name) = woke {
                self.task_notice(task_id, &name, status);
            }
            self.note_completed_subagent(task_id.to_owned());
            return;
        }
        let Some(state) = TaskState::from_status(status).filter(|state| state.ended()) else {
            return;
        };
        let Some(task) = self.data.tasks.get_mut(task_id) else {
            return;
        };
        if task.ended {
            return;
        }
        task.ended = true;
        task.agents = None;
        let mut update = state.update(task_id);
        if let Some(fields) = update.as_object_mut() {
            if let Some(summary) = summary {
                fields.insert("summary".to_owned(), json!(summary));
            }
            if let Some(output) = output {
                fields.insert("outputFilePath".to_owned(), json!(output));
            }
        }
        self.sink.update(&self.data.session_id, update);
        self.note_completed_task(task_id.to_owned());
    }

    pub(super) fn task_notice(&mut self, task_id: &str, name: &str, status: &str) {
        let Some(state) = TaskState::from_status(status).filter(|state| state.ended()) else {
            return;
        };
        let mut update = json!({ "sessionUpdate": UpdateKind::TaskNotice, "taskId": task_id, "name": name, "state": state.as_str() });
        if self.data.subagents.contains_key(task_id) {
            if let Some(fields) = update.as_object_mut() {
                fields.insert("subagentSessionId".to_owned(), json!(task_id));
            }
        }
        self.sink.update(&self.data.session_id, update);
    }

    pub fn task_stopped(&mut self, task_id: &str) {
        if let Some(child) = self.data.subagents.get_mut(task_id) {
            if !child.ended {
                child.ended = true;
                let parent = child.parent.clone();
                self.sink
                    .update(&parent, Subagent::Cancelled.update(task_id));
                self.note_completed_subagent(task_id.to_owned());
            }
            return;
        }
        let Some(task) = self.data.tasks.get_mut(task_id).filter(|task| !task.ended) else {
            return;
        };
        task.ended = true;
        task.agents = None;
        let name = task.name.clone();
        self.sink
            .update(&self.data.session_id, TaskState::Stopped.update(task_id));
        self.sink.update(
            &self.data.session_id,
            notice("info", "Task stopped by user", Some(&format!("{name}."))),
        );
        self.note_completed_task(task_id.to_owned());
    }

    pub(super) fn backgrounded(&mut self, task_id: &str) {
        if let Some(child) = self.data.subagents.get_mut(task_id) {
            child.background = true;
            return;
        }
        if let Some(mut started) = self.data.foreground.remove(task_id) {
            if let Some(fields) = started.as_object_mut() {
                fields.insert("is_backgrounded".to_owned(), json!(true));
                self.task_started(&started);
            }
        }
    }
}
