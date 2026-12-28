use gpui_kit::{App, Context, Entity, Focusable};
use sikemux_view::chat::ChatPart;

use super::{files, Chat, CHAT_RESTS_AFTER, MOST_ARRIVING};
use crate::agents::rows::AgentRow;
use crate::calls::reply::About;
use crate::core::{Ask, ChatAsk, ChatAttached, ChatNews, Target};
use crate::tabs::chats;
use crate::workbench::Workbench;

impl Workbench {
    pub fn tool_details(&self, cx: &App) -> Option<(usize, usize)> {
        let chat = self.chats.open.get(&self.agent()?.id)?;
        Some(chat.reader.read(cx).tools.counts())
    }

    pub fn open_first_tool(&mut self, cx: &mut App) {
        let Some(agent) = self.agent().map(|agent| agent.id) else {
            return;
        };
        let Some(chat) = self.chats.open.get(&agent) else {
            return;
        };
        let first = chat.transcript.read(cx).rows().iter().find_map(|row| {
            row.message.parts.iter().find_map(|part| match part {
                ChatPart::Tool { tool, ended_at, .. } => {
                    Some((tool.tool_call_id.clone(), *ended_at))
                }
                _ => None,
            })
        });
        let Some((tool, ended)) = first else {
            return;
        };
        let ask = chat.reader.update(cx, |reading, cx| {
            cx.notify();
            reading.tools.toggle(&tool, ended)
        });
        if ask {
            self.ask_chat(ChatAsk::Detail { agent, tool });
        }
    }

    pub fn show_file_menu(
        &mut self,
        agent: &str,
        at: gpui_kit::Point<gpui_kit::Pixels>,
        menu: Entity<gpui_kit::component::menu::PopupMenu>,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chats.open.get_mut(agent) else {
            return;
        };
        let agent = agent.to_owned();
        let dismissed = cx.subscribe(&menu, move |bench, _, _: &gpui_kit::DismissEvent, cx| {
            if let Some(chat) = bench.chats.open.get_mut(&agent) {
                chat.file_menu = None;
            }
            bench.parts.redraw_stage(cx);
        });
        chat.file_menu = Some(files::FileMenu {
            at,
            menu,
            _dismissed: dismissed,
        });
        self.parts.redraw_stage(cx);
    }

    /// Draws `agent`'s transcript again, as when something its cards show has changed.
    pub(crate) fn redraw_chat(&self, agent: &str, cx: &mut Context<Self>) {
        if let Some(chat) = self.chats.open.get(agent) {
            chat.reader.update(cx, |_, cx| cx.notify());
        }
    }

    pub fn ask_chat(&self, ask: ChatAsk) {
        self.chat_target(ask.agent()).ask(Ask::Chat(ask));
    }

    pub fn chat_target(&self, agent: &str) -> Target {
        if let Some(chat) = self.chats.open.get(agent) {
            return chat.target.clone();
        }
        let place = match About::of(agent) {
            Some(About::Page { agent, .. } | About::Work { agent, .. }) => {
                return self.chat_target(agent)
            }
            Some(About::Call(call)) => self.call_at(call).map(|(place, _)| place),
            Some(About::Thoughts) => Some(crate::hosts::Place::This),
            None => self.agent_by_id(agent).map(|row| row.place),
        };
        let place = place.unwrap_or_else(|| self.place());
        Target::new(&self.asks, place)
    }

    pub(crate) fn sync_chat_view(&self, agent_id: &str, cx: &mut Context<Self>) {
        let Some(chat) = self.chats.open.get(agent_id) else {
            return;
        };
        let Some(agent) = self.agent_by_id(agent_id) else {
            return;
        };
        let bench_handle = cx.weak_entity();
        chat.activity_line
            .update(cx, |line, cx| line.wear(&agent, bench_handle, cx));
        let level = self.preferences().screen_reader;
        chat.announcer.update(cx, |announcer, _| {
            announcer.wear(level, agent.name.as_deref())
        });
        let mut calls = self.calls_of(chat.target.place(), &agent.id, chat.last_said(cx), cx);
        if !calls.settled.is_empty() {
            // The answer may be a row heard since the last frame, which would draw it twice.
            let last_row = chat.said_now(cx);
            (calls.settled).retain(|call| crate::calls::stands_after(call, last_row));
        }
        chat.calls.update(cx, |shown, cx| shown.show(calls, cx));
        if let Some(composing) = &chat.composer {
            composing.view.update(cx, |view, cx| {
                if view.agent.as_ref() != Some(&agent) {
                    view.agent = Some(agent);
                    cx.notify();
                }
            });
        }
    }

    pub(crate) fn sync_chat_views(&self, cx: &mut Context<Self>) {
        for id in self.ids_on_stage() {
            self.sync_chat_view(&id, cx);
        }
        super::team_thread::mark_sessions(self, cx);
    }

    /// Opens every chat the tab in front shows.
    pub(crate) fn open_chats(&mut self, cx: &mut Context<Self>) {
        for agent in self.agents_on_stage() {
            self.open_chat(agent, cx);
        }
    }

    fn open_chat(&mut self, agent: AgentRow, cx: &mut Context<Self>) {
        let AgentRow {
            id: agent,
            provider,
            place,
            ..
        } = agent;
        self.chats.touch(&agent);
        let tab_place = self.place();
        if let Some(chat) = self.chats.open.get_mut(&agent) {
            chat.tab_place = tab_place;
            if std::mem::take(&mut chat.resting) {
                let since = chat.resume_mark();
                self.ask_chat(ChatAsk::Attach { agent, since });
            }
            return;
        }
        let mut chat = Chat::new(
            agent.clone(),
            &provider,
            cx.weak_entity(),
            Target::new(&self.asks, place.clone()),
            self.calls.clone(),
            self.vault_cards.signal(),
            cx,
        );
        chat.tab_place = tab_place.clone();
        chat.rescale(self.preferences().chat_text_scale as f32, cx);
        chat.said = place != tab_place
            || self.view_at(&place).is_some_and(|view| {
                (view.workspace.agents.iter())
                    .any(|saved| saved.id == agent && saved.resume_id.is_some())
            });
        match self.chats.arriving.take_if(|(new, _)| *new == agent) {
            Some((_, said)) => {
                for news in said {
                    chat.hear(&agent, news, cx);
                }
                self.chats.open.insert(agent, chat);
            }
            None => {
                self.chats.open.insert(agent.clone(), chat);
                self.ask_chat(ChatAsk::Attach { agent, since: None });
            }
        }
    }

    /// Keeps the chat targeted by an active live call attached so agent replies stream in even
    /// when the call is minimized or another tab is in front.
    pub(crate) fn ensure_live_call_chat_attached(
        &mut self,
        agent_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.chats.touch(agent_id);
        if let Some(chat) = self.chats.open.get_mut(agent_id) {
            if std::mem::take(&mut chat.resting) {
                let since = chat.resume_mark();
                self.ask_chat(ChatAsk::Attach {
                    agent: agent_id.to_owned(),
                    since,
                });
            }
            return;
        }
        let Some(AgentRow {
            id: agent,
            provider,
            place,
            ..
        }) = self.agent_by_id(agent_id)
        else {
            return;
        };
        let tab_place = self.place();
        let mut chat = Chat::new(
            agent.clone(),
            &provider,
            cx.weak_entity(),
            Target::new(&self.asks, place.clone()),
            self.calls.clone(),
            self.vault_cards.signal(),
            cx,
        );
        chat.tab_place = tab_place.clone();
        chat.rescale(self.preferences().chat_text_scale as f32, cx);
        chat.said = place != tab_place
            || self.view_at(&place).is_some_and(|view| {
                (view.workspace.agents.iter())
                    .any(|saved| saved.id == agent && saved.resume_id.is_some())
            });
        self.chats.open.insert(agent.clone(), chat);
        self.ask_chat(ChatAsk::Attach { agent, since: None });
    }

    pub(crate) fn chat_arrives(&mut self, agent: String, news: ChatNews) {
        match (&mut self.chats.arriving, news) {
            (arriving, news @ ChatNews::Arrived(ChatAttached::Live { .. })) => {
                *arriving = Some((agent, vec![news]));
            }
            (Some((new, said)), news @ ChatNews::Changes { .. }) if *new == agent => {
                said.push(news);
                if said.len() > MOST_ARRIVING {
                    self.chats.arriving = None;
                    self.ask_chat(ChatAsk::Detach { agent });
                }
            }
            _ => {}
        }
    }

    pub(crate) fn ids_on_stage(&self) -> Vec<String> {
        self.agents_on_stage()
            .into_iter()
            .map(|agent| agent.id)
            .collect()
    }

    pub(crate) fn rest_chats_later(&mut self, cx: &mut Context<Self>) {
        let shown = self.ids_on_stage();
        let warm = self.chats.warm_set();
        let anyone = self.chats.open.iter().any(|(agent, chat)| {
            !chat.resting
                && !shown.contains(agent)
                && !warm.contains(agent.as_str())
                && !self.chats.held_by_team(agent)
        });
        if !anyone {
            self.chats.resting = None;
            return;
        }
        if self
            .chats
            .resting
            .as_ref()
            .is_some_and(|(counted_from, _)| *counted_from == shown)
        {
            return;
        }
        let task = cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(CHAT_RESTS_AFTER).await;
            let _ = bench.update(cx, |bench, cx| {
                bench.rest_chats(cx);
                bench.rest_chats_later(cx);
            });
        });
        self.chats.resting = Some((shown, task));
    }

    pub(crate) fn rest_chats(&mut self, cx: &App) {
        self.chats.resting = None;
        let shown = self.ids_on_stage();
        let warm: std::collections::HashSet<String> = self
            .chats
            .warm_set()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let call_agent = self
            .live_call
            .read(cx)
            .active()
            .and_then(|call| call.agent_id.clone());
        let held: std::collections::HashSet<String> = (self.chats.team.values())
            .filter_map(|open| open.session().map(str::to_owned))
            .collect();
        let resting: Vec<String> = self
            .chats
            .open
            .iter_mut()
            .filter(|(agent, chat)| {
                !shown.contains(agent)
                    && !held.contains(agent.as_str())
                    && !warm.contains(agent.as_str())
                    && Some(*agent) != call_agent.as_ref()
                    && !chat.resting
                    && chat.can_rest()
            })
            .map(|(agent, chat)| {
                chat.resting = true;
                agent.clone()
            })
            .collect();
        for agent in resting {
            self.ask_chat(ChatAsk::Detach { agent });
        }
    }

    pub(crate) fn close_chats(&mut self, cx: &mut Context<Self>) {
        let gone: Vec<String> = self
            .chats
            .open
            .iter()
            .filter(|(agent, chat)| {
                if self.chats.held_by_team(agent) {
                    return false;
                }
                let Some(view) = self.view_at(&chat.tab_place) else {
                    return false;
                };
                !view
                    .layout
                    .projects
                    .values()
                    .flat_map(|layout| &layout.tabs)
                    .any(|tab| chats(tab).any(|shown| shown == *agent))
            })
            .map(|(agent, _)| agent.clone())
            .collect();
        let closed = !gone.is_empty();
        for agent in gone {
            self.chats.forget(&agent);
            let removed = self.chats.open.remove(&agent);
            if let Some(composing) = removed.as_ref().and_then(|chat| chat.composer.as_ref()) {
                self.release_keys(composing.draft.read(cx).focus_handle(cx), cx);
            }
            self.chats.focused.take_if(|(shown, _)| *shown == agent);
            self.chats.front.take_if(|shown| *shown == agent);
            match removed {
                Some(chat) => chat.target.ask(Ask::Chat(ChatAsk::Detach { agent })),
                None => self.ask_chat(ChatAsk::Detach { agent }),
            }
        }
        if closed {
            self.watch_drafts();
        }
    }

    pub fn ask_later(&mut self, agent: &str) {
        if let Some(ask) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.later(agent))
        {
            self.ask_chat(ask);
        }
    }

    pub fn show_latest(&mut self, agent: &str, cx: &mut Context<Self>) {
        if let Some(ask) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.show_latest(agent, cx))
        {
            self.ask_chat(ask);
        }
    }

    pub fn ask_earlier(&mut self, agent: &str) {
        if let Some(ask) = self
            .chats
            .open
            .get_mut(agent)
            .and_then(|chat| chat.earlier(agent))
        {
            self.ask_chat(ask);
        }
    }
}
