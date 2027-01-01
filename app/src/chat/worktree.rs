//! Whether a new chat starts in a worktree of its own: the core says what the person chose
//! for its project, the switch in the strip on the chat's composer flips that, and the first message with
//! it on has the core make the worktree and start the chat there before it goes.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::{Context, Window};
use sikemux_calls::call;
use sikemux_calls::preferences::WorktreeDefaultParams;
use sikemux_calls::worktree::AgentWorktreeParams;
use sikemux_calls::worktree::MadeAgentWorktree;
use sikemux_view::workspace::ProjectInfo;

use super::{Chat, ComposeStage};
use crate::core::{CallError, ChatAsk};
use crate::workbench::Workbench;
use crate::worktrees::switch::{Flip, Switch};

impl Workbench {
    /// The worktree switch `agent`'s composer strip shows, and what flipping it does.
    pub fn worktree_switch(&self, agent: &str, cx: &Context<Self>) -> Option<(Switch, Flip)> {
        let saved = self
            .shown()
            .and_then(|view| view.workspace.agents.iter().find(|saved| saved.id == agent))?;
        let project = self
            .projects()
            .iter()
            .find(|project| project.id == saved.project)?;
        let chat = self.chats.open.get(agent);
        let started = saved.resume_id.is_some() || chat.is_none_or(|chat| !chat.is_new(cx));
        let preparing = chat
            .and_then(|chat| chat.composer.as_ref())
            .and_then(|composing| match &composing.stage {
                ComposeStage::Worktree { step, .. } => Some(step.as_str()),
                _ => None,
            });
        let on = project.worktree_default;
        let switch = crate::worktrees::switch::state(
            saved.worktree.as_ref(),
            project.git.is_some(),
            started,
            preparing,
            on,
        )?;
        Some((switch, self.flip_worktree_default(project, on)))
    }

    /// Turns the worktree switch of new chats in `project` the other way, from `on`.
    pub fn flip_worktree_default(&self, project: &ProjectInfo, on: bool) -> Flip {
        let folder = project.path.to_string_lossy().into_owned();
        let asks = self.asks.clone();
        Rc::new(move |_, _| {
            let _ = asks.send(crate::core::typed_call::<call::SetWorktreeDefault>(
                WorktreeDefaultParams {
                    project: folder.clone(),
                    on: !on,
                },
            ));
        })
    }

    /// Whether `agent`'s next message first has the core make it a worktree.
    pub(crate) fn starts_in_worktree(&self, agent: &str, cx: &Context<Self>) -> bool {
        self.worktree_switch(agent, cx)
            .is_some_and(|(switch, _)| matches!(switch, Switch::Choosing { on: true }))
    }

    /// The main repository of `agent`'s project when it has several and the chat sits in none
    /// of them, since the core can't tell which one a worktree there would be of.
    fn worktree_repo(&self, agent: &str) -> Option<PathBuf> {
        let saved = (self.shown()?.workspace.agents.iter()).find(|saved| saved.id == agent)?;
        let project = (self.projects().iter()).find(|project| project.id == saved.project)?;
        let inside = project
            .local_repos()
            .any(|(_, path)| Path::new(&saved.cwd).starts_with(path));
        if project.local_repo_count() < 2 || inside {
            return None;
        }
        Some(project.primary_local_repo()?.1.to_path_buf())
    }

    /// Has the core make `agent` a worktree named after `message` and start its chat there;
    /// the message goes once the chat is ready in it.
    pub(crate) fn begin_worktree(&mut self, agent: &str, message: String, cx: &mut Context<Self>) {
        let repo = self.worktree_repo(agent);
        let Some(composing) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.composer.as_mut())
        else {
            return;
        };
        composing.stage = ComposeStage::Worktree {
            step: t!("Creating worktree").into(),
            sends: false,
        };
        composing.clear_refusal();
        let made = (self.chat_target(agent)).try_request_typed::<call::CreateAgentWorktree>(
            AgentWorktreeParams {
                agent_id: agent.to_owned(),
                message,
                repo,
            },
        );
        self.redraw_composer(agent, cx);
        self.parts.redraw(&self.parts.stage, cx);
        let agent = agent.to_owned();
        cx.spawn(async move |bench, cx| {
            let made = made.await;
            bench
                .update(cx, |bench, cx| bench.worktree_made(&agent, made, cx))
                .ok();
        })
        .detach();
    }

    fn worktree_made(
        &mut self,
        agent: &str,
        made: Result<MadeAgentWorktree, CallError>,
        cx: &mut Context<Self>,
    ) {
        let Some(composing) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.composer.as_mut())
        else {
            return;
        };
        let refused = match &made {
            Err(error) => Some((
                t!(
                    "Could not create a worktree: {error}",
                    error = error.message
                ),
                error.gone,
            )),
            Ok(made) => made.setup_error.as_ref().map(|error| {
                let path = made.worktree.path.display();
                (
                    t!(
                        "{error}. The worktree is kept at {path}; send again to start there.",
                        error = error,
                        path = path
                    ),
                    false,
                )
            }),
        };
        match refused {
            Some((refused, transient)) => {
                composing.stage = ComposeStage::Writing;
                composing.set_refusal(refused, transient);
            }
            None => {
                composing.stage = ComposeStage::Worktree {
                    step: t!("Starting the agent in the worktree").into(),
                    sends: true,
                };
                self.ask_chat(ChatAsk::Attach {
                    agent: agent.to_owned(),
                    since: None,
                });
            }
        }
        self.redraw_composer(agent, cx);
        self.parts.redraw(&self.parts.stage, cx);
    }

    /// Sends the message that waited for `agent`'s worktree, once the core shows the agent in
    /// it and its chat is ready there.
    pub(crate) fn send_after_worktree(
        &mut self,
        agent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = self.shown().is_some_and(|view| {
            view.workspace
                .agents
                .iter()
                .any(|saved| saved.id == agent && saved.worktree.is_some())
        });
        let ready = moved
            && self
                .chats
                .open
                .get(agent)
                .is_some_and(Chat::ready_in_worktree);
        let Some(composing) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.composer.as_mut())
            .filter(|composing| {
                ready && matches!(composing.stage, ComposeStage::Worktree { sends: true, .. })
            })
        else {
            return;
        };
        composing.stage = ComposeStage::Writing;
        self.send(agent, false, window, cx);
    }
}

impl Chat {
    fn ready_in_worktree(&self) -> bool {
        self.state.as_ref().is_some_and(|head| {
            head.connection == sikemux_view::chat::ChatConnection::Ready && !head.running
        })
    }
}
