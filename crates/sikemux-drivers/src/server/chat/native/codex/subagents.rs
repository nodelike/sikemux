//! Codex's subagents as sessions of their own inside the chat. Each runs on a
//! thread of its own over the same connection; the chat is told when one
//! appears and when it ends, and its updates go to its own session.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::super::super::states::{self, Held, Subagent};
use super::notifications::{self, Collaboration, SubagentItem, TurnEnded};

fn normalized(path: &str) -> &str {
    let path = path.trim().trim_end_matches('/');
    if path.is_empty() {
        "/root"
    } else {
        path
    }
}

fn is_root_path(path: &str) -> bool {
    matches!(normalized(path), "/root" | "root")
}

/// A subagent's name from its path, such as `/root/code_reviewer` read as
/// "Code reviewer".
pub(super) fn name_from_path(path: &str, fallback: String) -> String {
    let path = normalized(path);
    let last = path.rsplit('/').next().unwrap_or(path).trim();
    let words = last
        .split(['_', '-'])
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    let mut characters = words.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => fallback,
    }
}

fn ended_state(status: &str) -> Option<Subagent> {
    states::outcome(status).map(Subagent::from)
}

/// A subagent with a card in the chat. Its session is its thread's id, so
/// work sent to it again reopens the same card.
#[derive(Serialize, Deserialize)]
struct Child {
    parent_session: String,
    path: String,
    ended: bool,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    parent_session: String,
    task: String,
    held: Held<(String, Value)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    /// To the chat session with this id.
    Session(String),
    /// Nowhere further: it was about a subagent, and said all it had to.
    Taken,
}

/// An update for a session, and the session it is for.
pub(super) type Addressed = (String, Value);

#[derive(Serialize, Deserialize)]
pub(super) struct Subagents {
    root: String,
    children: HashMap<String, Child>,
    order: Vec<String>,
    pending: HashMap<String, Pending>,
    ended_pending: HashMap<String, Pending>,
}

impl Subagents {
    pub fn new(root: String) -> Self {
        Self {
            root,
            children: HashMap::new(),
            order: Vec::new(),
            pending: HashMap::new(),
            ended_pending: HashMap::new(),
        }
    }

    fn known(&self, thread: &str) -> bool {
        thread != self.root
            && (self.children.contains_key(thread)
                || self.pending.contains_key(thread)
                || self.ended_pending.contains_key(thread))
    }

    /// The session a thread's requests are asked in.
    pub fn session_of(&self, thread: &str) -> String {
        if self.children.contains_key(thread) {
            thread.to_owned()
        } else {
            self.root.clone()
        }
    }

    /// Routes one notification. Updates about subagents go to `out`, and
    /// notifications held for a subagent that has now appeared go to `replay`
    /// to be read again.
    pub fn route(
        &mut self,
        method: &str,
        thread: Option<&str>,
        params: &Value,
        out: &mut Vec<Addressed>,
        replay: &mut Vec<(String, Value)>,
    ) -> Route {
        let thread = thread.unwrap_or(&self.root).to_owned();
        match method {
            "turn/started" if self.known(&thread) => return Route::Taken,
            "turn/completed" if self.known(&thread) => {
                let ended = notifications::readable::<TurnEnded>(method, params)
                    .ok()
                    .and_then(|ended| ended_state(ended.turn.status));
                if let Some(state) = ended {
                    if self.pending.contains_key(&thread) {
                        self.end_pending(&thread);
                    } else {
                        self.finish(&thread, state, out);
                    }
                }
                return Route::Taken;
            }
            _ => {}
        }
        if let Some(pending) = self.pending.get_mut(&thread) {
            pending.held.push((method.to_owned(), params.clone()));
            return Route::Taken;
        }
        if matches!(method, "item/started" | "item/completed")
            && params
                .get("item")
                .and_then(|item| notifications::subagent_item(method, item))
                .is_some_and(|item| self.claims(item, out, replay))
        {
            return Route::Taken;
        }
        if self.ended_pending.contains_key(&thread)
            || self.children.get(&thread).is_some_and(|child| child.ended)
        {
            return Route::Taken;
        }
        Route::Session(self.session_of(&thread))
    }

    /// Whether an item was about subagents and is said by them alone.
    fn claims(
        &mut self,
        item: SubagentItem,
        out: &mut Vec<Addressed>,
        replay: &mut Vec<(String, Value)>,
    ) -> bool {
        match item {
            SubagentItem::Activity(activity) => {
                let child = activity.agent_thread_id;
                if is_root_path(activity.agent_path) || self.ended_pending.contains_key(child) {
                    return true;
                }
                if !self.children.contains_key(child) {
                    self.materialize(child, activity.agent_path, out, replay);
                }
                if activity.kind == "interrupted" {
                    self.finish(child, Subagent::Cancelled, out);
                }
                true
            }
            SubagentItem::Collaboration(call) => self.collaboration(&call, out),
        }
    }

    fn collaboration(&mut self, call: &Collaboration, out: &mut Vec<Addressed>) -> bool {
        if matches!(call.tool, "resumeAgent" | "sendInput") {
            for (child, state) in &call.agents_states {
                if matches!(state.status, "running" | "pendingInit") {
                    self.reopen(child, out);
                }
            }
        }
        let mut represented = false;
        if call.tool == "spawnAgent" {
            let parent_session = self.session_of(call.sender_thread_id);
            let task = call
                .prompt
                .map(str::trim)
                .filter(|prompt| !prompt.is_empty())
                .unwrap_or(states::UNNAMED_TASK)
                .to_owned();
            for &child in &call.receiver_thread_ids {
                if child.trim().is_empty() || child == parent_session || child == self.root {
                    continue;
                }
                represented = true;
                if self.known(child) {
                    continue;
                }
                self.pending.insert(
                    child.to_owned(),
                    Pending {
                        parent_session: parent_session.clone(),
                        task: task.clone(),
                        held: Held::default(),
                    },
                );
            }
        }
        for (child, state) in &call.agents_states {
            let Some(state) = ended_state(state.status) else {
                continue;
            };
            if self.children.contains_key(*child) {
                self.finish(child, state, out);
            } else {
                self.end_pending(child);
            }
        }
        if call.tool == "spawnAgent" && call.status == "failed" {
            for child in &call.receiver_thread_ids {
                self.end_pending(child);
            }
        }
        call.tool == "spawnAgent" && represented
    }

    fn parent_for_path(&self, path: &str) -> String {
        let path = normalized(path);
        let Some((parent_path, _)) = path
            .rsplit_once('/')
            .filter(|(parent, _)| !parent.is_empty())
        else {
            return self.root.clone();
        };
        self.children
            .iter()
            .find(|(_, child)| child.path == parent_path)
            .map_or_else(|| self.root.clone(), |(thread, _)| thread.clone())
    }

    fn materialize(
        &mut self,
        child: &str,
        path: &str,
        out: &mut Vec<Addressed>,
        replay: &mut Vec<(String, Value)>,
    ) {
        let pending = self.pending.remove(child);
        let name = name_from_path(path, states::unnamed(child));
        let (parent_session, task, held) = match pending {
            Some(pending) => (pending.parent_session, pending.task, pending.held),
            None => (
                self.parent_for_path(path),
                states::UNNAMED_TASK.to_owned(),
                Held::default(),
            ),
        };
        out.push((parent_session.clone(), states::spawned(child, &name, &task)));
        self.children.insert(
            child.to_owned(),
            Child {
                parent_session,
                path: normalized(path).to_owned(),
                ended: false,
            },
        );
        self.order.push(child.to_owned());
        replay.extend(held);
    }

    fn end_pending(&mut self, child: &str) {
        if let Some(pending) = self.pending.remove(child) {
            self.ended_pending.insert(child.to_owned(), pending);
        }
    }

    fn finish(&mut self, thread: &str, state: Subagent, out: &mut Vec<Addressed>) {
        if let Some(child) = self.children.get_mut(thread).filter(|child| !child.ended) {
            child.ended = true;
            out.push((child.parent_session.clone(), state.update(thread)));
        }
    }

    /// Work sent to a subagent that ended sets its card running again.
    fn reopen(&mut self, thread: &str, out: &mut Vec<Addressed>) {
        if let Some(child) = self.children.get_mut(thread) {
            if child.ended {
                child.ended = false;
                out.push((
                    child.parent_session.clone(),
                    Subagent::Running.update(thread),
                ));
            }
            return;
        }
        let Some(pending) = self.ended_pending.remove(thread) else {
            return;
        };
        let name = states::unnamed(thread);
        out.push((
            pending.parent_session.clone(),
            states::spawned(thread, &name, &pending.task),
        ));
        self.children.insert(
            thread.to_owned(),
            Child {
                parent_session: pending.parent_session,
                path: String::new(),
                ended: false,
            },
        );
        self.order.push(thread.to_owned());
    }

    /// Ends every subagent still at work, as the turn that started them ended.
    pub fn finish_outstanding(&mut self, state: Subagent, out: &mut Vec<Addressed>) {
        let pending: Vec<String> = self.pending.keys().cloned().collect();
        for child in pending {
            self.end_pending(&child);
        }
        for child in self.order.clone().iter().rev() {
            self.finish(child, state, out);
        }
    }
}

#[cfg(test)]
#[path = "subagents_tests.rs"]
mod tests;
