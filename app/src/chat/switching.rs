//! A chat on its way to another account: shown from the click, until its agent runs there.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui_kit::{App, Context};
use sikemux_view::chat::{ChatConnection, ChatPart};

use super::Chat;
use crate::workbench::Workbench;

/// How long after the core took the move the chat may still say it is moving.
const LONGEST: Duration = Duration::from_secs(30);

static BEGUN: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Switching {
    /// Tells this move from an earlier one of the same chat, whose answer or time limit may
    /// still come.
    id: u64,
    /// The account it goes to.
    pub(super) to: String,
    pub(super) name: String,
    /// A turn carries on there, as one ran or had failed.
    pub(super) works: bool,
    was_running: bool,
    /// The core took the move.
    taken: bool,
    /// Its agent on the old account is gone.
    left: bool,
}

impl Switching {
    fn new(to: &str, name: &str, running: bool, failed: bool) -> Self {
        Self {
            id: BEGUN.fetch_add(1, Ordering::Relaxed),
            to: to.to_owned(),
            name: name.to_owned(),
            works: running || failed,
            was_running: running,
            taken: false,
            left: false,
        }
    }

    /// Whether the move is over, now that the chat stands so.
    fn over(&mut self, connection: ChatConnection, running: bool) -> bool {
        use ChatConnection as C;
        self.left |= matches!(connection, C::Starting | C::Initializing | C::Connecting);
        if !self.taken {
            return false;
        }
        let settled = self.left && matches!(connection, C::Ready | C::Error | C::Stopped);
        !self.works || settled || (running && (self.left || !self.was_running))
    }
}

impl Chat {
    pub(super) fn follow_switch(&mut self) {
        let Some(switching) = self.switching.as_mut() else {
            return;
        };
        let over =
            (self.state.as_ref()).is_some_and(|head| switching.over(head.connection, head.running));
        if over {
            self.switching = None;
            self.head_moved = true;
        }
    }

    /// Whether the last thing in the chat is that it moved, with its agent still starting there.
    pub(super) fn starts_after_move(&self, cx: &App) -> bool {
        let starting = self.switching.is_some()
            || self.state.as_ref().is_some_and(|head| {
                matches!(
                    head.connection,
                    ChatConnection::Starting | ChatConnection::Initializing
                )
            });
        starting
            && (self.transcript.read(cx).rows().last())
                .and_then(|row| row.message.parts.last())
                .is_some_and(|part| matches!(part, ChatPart::Account { .. }))
    }

    /// A turn runs, or is about to carry on under another account.
    pub(super) fn works(&self) -> bool {
        self.running() || (self.switching.as_ref()).is_some_and(|switching| switching.works)
    }
}

impl Workbench {
    pub(crate) fn switch_begins(
        &mut self,
        agent: &str,
        to: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let chat = self.chats.open.get_mut(agent)?;
        let failed = (chat.state.as_ref()).is_some_and(|head| head.failure.is_some());
        let switching = Switching::new(to, name, chat.running(), failed);
        let id = switching.id;
        chat.switching = Some(switching);
        self.redraw_switch(agent, cx);
        Some(id)
    }

    /// The core took the move `id`, or kept the chat where it was.
    pub(crate) fn switch_answered(
        &mut self,
        agent: &str,
        id: Option<u64>,
        taken: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chats.open.get_mut(agent) else {
            return;
        };
        let Some(switching) = chat.switching.as_mut().filter(|it| Some(it.id) == id) else {
            return;
        };
        let id = switching.id;
        switching.taken = taken;
        if !taken {
            chat.switching = None;
        }
        chat.follow_switch();
        if chat.switching.is_some() {
            let agent = agent.to_owned();
            cx.spawn(async move |bench, cx| {
                cx.background_executor().timer(LONGEST).await;
                let _ = bench.update(cx, |bench, cx| {
                    let Some(chat) = bench.chats.open.get_mut(&agent) else {
                        return;
                    };
                    if (chat.switching.as_ref()).is_some_and(|switching| switching.id == id) {
                        chat.switching = None;
                        bench.redraw_switch(&agent, cx);
                    }
                });
            })
            .detach();
        }
        self.redraw_switch(agent, cx);
    }

    fn redraw_switch(&mut self, agent: &str, cx: &mut Context<Self>) {
        if let Some(chat) = self.chats.open.get(agent) {
            chat.follow_activity(cx);
        }
        self.redraw_composer(agent, cx);
        self.parts.redraw_stage(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ChatConnection as C;

    #[test]
    fn a_failed_chat_moves_until_its_turn_runs_again() {
        let mut moving = Switching::new("b", "vik•••s@gmail.com", false, true);
        assert!(moving.works);
        assert!(!moving.over(C::Ready, false));
        moving.taken = true;
        assert!(!moving.over(C::Ready, false));
        assert!(!moving.over(C::Starting, false));
        assert!(!moving.over(C::Initializing, false));
        assert!(moving.over(C::Initializing, true));
    }

    #[test]
    fn a_running_chat_is_not_there_while_the_old_turn_still_runs() {
        let mut moving = Switching::new("b", "b", true, false);
        moving.taken = true;
        assert!(!moving.over(C::Ready, true));
        assert!(!moving.over(C::Starting, false));
        assert!(moving.over(C::Ready, true));
    }

    #[test]
    fn an_idle_chat_is_there_once_the_core_took_it() {
        let mut moving = Switching::new("b", "b", false, false);
        assert!(!moving.over(C::Ready, false));
        moving.taken = true;
        assert!(moving.over(C::Ready, false));
    }

    #[test]
    fn a_chat_that_could_not_start_there_stops_moving() {
        let mut moving = Switching::new("b", "b", false, true);
        moving.taken = true;
        assert!(!moving.over(C::Starting, false));
        assert!(moving.over(C::Error, false));
    }
}
