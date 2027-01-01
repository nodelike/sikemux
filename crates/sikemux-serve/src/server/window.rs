//! The app's window as a client of the core. Tool calls that need the window,
//! such as reading its layout or driving its browser, are sent to the window
//! that registered last, which a window does again when the person brings it
//! forward, and its answer is handed back to the caller. When that window
//! closes, the one before it takes the calls that follow. An agent's browser
//! and simulator live in the window that first answered it, so its calls to
//! them keep going there while that window is open.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use sikemux_process::sync::Locked;
use tokio::sync::{oneshot, Notify};

use sikemux_wire::protocol::{
    encode_control, CallId, Event, ServerMessage, WindowAnswer, WindowCall,
};

use super::connection::{ClientConn, ClientId};

/// Calls the window has not answered yet, beyond which a new one is refused.
const MAX_PENDING_CALLS: usize = 64;
/// Agents remembered by the window that holds their browser.
const MAX_PINS: usize = 1_024;
const WINDOW_GONE: &str = "Sikemux's window closed before it answered";
const HEADLESS_GONE: &str = "Sikemux's headless browser exited before it answered";
/// How long an agent asked for while no window was open is still shown once
/// one opens, which covers the app starting.
const FOCUS_HELD: Duration = Duration::from_secs(60);

pub fn not_open(purpose: &str) -> String {
    format!("Sikemux's window is not open — open Sikemux to {purpose}")
}

struct Pending {
    client: ClientId,
    waits: bool,
    gone: &'static str,
    answer: Option<oneshot::Sender<Result<Value, String>>>,
    closed: Option<oneshot::Sender<bool>>,
}

#[derive(Default)]
struct Inner {
    /// Every window open, the one that registered last at the end.
    clients: Vec<Arc<ClientConn>>,
    /// Dedicated headless browser daemon connection (never counts toward `is_open()`).
    headless_browser: Option<Arc<ClientConn>>,
    /// The window each agent's browser and simulator live in, by agent id.
    pins: HashMap<String, ClientId>,
    calls: HashMap<CallId, Pending>,
    focus: Option<(String, Instant)>,
}

pub struct Window {
    inner: Mutex<Inner>,
    next_call: AtomicU64,
    headless_ready: Notify,
}

/// A call sent to the window. `closed` resolves once a waiting CLI `open`
/// has had every tab it opened closed: true when they were, false when the
/// window went away first.
pub struct Call {
    pub id: CallId,
    pub answer: oneshot::Receiver<Result<Value, String>>,
    pub closed: oneshot::Receiver<bool>,
}

impl Window {
    pub fn new(first_call: CallId) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            next_call: AtomicU64::new(first_call),
            headless_ready: Notify::new(),
        }
    }

    pub fn call_mark(&self) -> CallId {
        self.next_call.load(Ordering::Acquire)
    }

    /// Carries on from the call ids an earlier core handed out.
    pub fn continue_calls(&self, mark: CallId) {
        self.next_call.fetch_max(mark, Ordering::AcqRel);
    }

    /// The connection the window in front speaks through, while one is open.
    pub fn client_id(&self) -> Option<ClientId> {
        self.inner.locked().clients.last().map(|client| client.id)
    }

    pub fn is_open(&self) -> bool {
        !self.inner.locked().clients.is_empty()
    }

    /// Registers the standalone headless Linux browser daemon in its dedicated slot so
    /// [`Self::is_open`] stays `false` and Browser Mesh / desktop checks remain accurate.
    pub fn register_headless_browser(&self, client: Arc<ClientConn>) {
        let mut inner = self.inner.locked();
        if client.is_closed() {
            return;
        }
        inner.headless_browser = Some(client);
        drop(inner);
        self.headless_ready.notify_waiters();
    }

    pub fn has_headless_browser(&self) -> bool {
        self.inner.locked().headless_browser.is_some()
    }

    pub fn headless_browser_client_id(&self) -> Option<ClientId> {
        self.inner
            .locked()
            .headless_browser
            .as_ref()
            .map(|client| client.id)
    }

    pub fn headless_ready(&self) -> &Notify {
        &self.headless_ready
    }

    fn fail(calls: impl IntoIterator<Item = Pending>) {
        for call in calls {
            if let Some(answer) = call.answer {
                let _ = answer.send(Err(call.gone.into()));
            }
            if let Some(closed) = call.closed {
                let _ = closed.send(false);
            }
        }
    }

    /// Sends the window an event no other client hears. False when no window
    /// is open.
    pub fn tell(&self, event: Event) -> bool {
        let Some(client) = self.inner.locked().clients.last().cloned() else {
            return false;
        };
        let Ok(frame) = encode_control(&ServerMessage::Event { event }) else {
            return false;
        };
        client.send(frame.into())
    }

    /// Shows `agent_id` in the window, or in the next window to open. False
    /// when no window is open now.
    pub fn focus(&self, agent_id: String) -> bool {
        let shown = self.tell(Event::FocusAgent {
            agent_id: agent_id.clone(),
        });
        if !shown {
            self.inner.locked().focus = Some((agent_id, Instant::now()));
        }
        shown
    }

    /// Puts the window `client` speaks for in front, so the calls that follow
    /// go to it. Calls already sent to another window stay with that one.
    pub fn register(&self, client: Arc<ClientConn>) {
        let focus = {
            let mut inner = self.inner.locked();
            if client.is_closed() {
                return;
            }
            if inner
                .clients
                .last()
                .is_some_and(|last| last.id == client.id)
            {
                return;
            }
            inner.clients.retain(|known| known.id != client.id);
            inner.clients.push(client);
            inner
                .focus
                .take()
                .filter(|(_, asked)| asked.elapsed() < FOCUS_HELD)
        };
        if let Some((agent_id, _)) = focus {
            self.tell(Event::FocusAgent { agent_id });
        }
    }

    pub fn unregister(&self, client: ClientId) {
        let orphaned = {
            let mut inner = self.inner.locked();
            inner.clients.retain(|known| known.id != client);
            if inner
                .headless_browser
                .as_ref()
                .is_some_and(|known| known.id == client)
            {
                inner.headless_browser = None;
            }
            inner.pins.retain(|_, pinned| *pinned != client);
            let gone: Vec<CallId> = inner
                .calls
                .iter()
                .filter(|(_, call)| call.client == client)
                .map(|(id, _)| *id)
                .collect();
            gone.into_iter()
                .filter_map(|id| inner.calls.remove(&id))
                .collect::<Vec<_>>()
        };
        Self::fail(orphaned);
    }

    /// Sends the call, or says why it cannot: `purpose` finishes the sentence
    /// "open Sikemux to …". A call that `waits` stays open after its answer
    /// until the window says its tabs closed.
    /// `pinned` names the agent whose browser or simulator the call drives,
    /// which goes to the window holding them.
    pub fn call(
        &self,
        call: WindowCall,
        purpose: &str,
        waits: bool,
        pinned: Option<&str>,
    ) -> Result<Call, String> {
        let mut inner = self.inner.locked();
        let held = pinned
            .and_then(|agent| inner.pins.get(agent))
            .and_then(|id| inner.clients.iter().find(|client| client.id == *id));
        let client = held
            .or_else(|| inner.clients.last())
            .cloned()
            .ok_or_else(|| not_open(purpose))?;
        if let Some(agent) = pinned {
            if inner.pins.len() >= MAX_PINS && !inner.pins.contains_key(agent) {
                inner.pins.clear();
            }
            inner.pins.insert(agent.to_owned(), client.id);
        }
        if inner.calls.len() >= MAX_PENDING_CALLS {
            return Err("Sikemux's window has too many tool calls waiting; retry shortly".into());
        }
        let id = self.next_call.fetch_add(1, Ordering::Relaxed);
        let (answer, answer_rx) = oneshot::channel();
        let (closed, closed_rx) = oneshot::channel();
        inner.calls.insert(
            id,
            Pending {
                client: client.id,
                waits,
                gone: WINDOW_GONE,
                answer: Some(answer),
                closed: Some(closed),
            },
        );
        drop(inner);
        client.send_message(&ServerMessage::WindowCall { call_id: id, call });
        Ok(Call {
            id,
            answer: answer_rx,
            closed: closed_rx,
        })
    }

    /// Sends a browser call directly to the registered standalone headless browser daemon.
    pub fn call_headless_browser(&self, call: WindowCall, purpose: &str) -> Result<Call, String> {
        let mut inner = self.inner.locked();
        let client = inner.headless_browser.clone().ok_or_else(|| {
            format!("Sikemux's headless browser is not running — cannot {purpose}")
        })?;
        if inner.calls.len() >= MAX_PENDING_CALLS {
            return Err(
                "Sikemux's headless browser has too many tool calls waiting; retry shortly".into(),
            );
        }
        let id = self.next_call.fetch_add(1, Ordering::Relaxed);
        let (answer, answer_rx) = oneshot::channel();
        let (closed, closed_rx) = oneshot::channel();
        inner.calls.insert(
            id,
            Pending {
                client: client.id,
                waits: false,
                gone: HEADLESS_GONE,
                answer: Some(answer),
                closed: Some(closed),
            },
        );
        drop(inner);
        client.send_message(&ServerMessage::WindowCall { call_id: id, call });
        Ok(Call {
            id,
            answer: answer_rx,
            closed: closed_rx,
        })
    }

    fn settle(&self, client: ClientId, id: CallId, finish: impl FnOnce(&mut Pending)) {
        let mut inner = self.inner.locked();
        let Some(call) = inner
            .calls
            .get_mut(&id)
            .filter(|call| call.client == client)
        else {
            return;
        };
        finish(call);
        if call.answer.is_none() && call.closed.is_none() {
            inner.calls.remove(&id);
        }
    }

    pub fn answer(&self, client: ClientId, id: CallId, answer: WindowAnswer) {
        self.settle(client, id, |call| {
            if let Some(sender) = call.answer.take() {
                let _ = sender.send(answer.into());
            }
            if !call.waits {
                call.closed = None;
            }
        });
    }

    pub fn open_closed(&self, client: ClientId, id: CallId) {
        self.settle(client, id, |call| {
            call.answer = None;
            if let Some(sender) = call.closed.take() {
                let _ = sender.send(true);
            }
        });
    }

    /// The caller stopped waiting.
    pub fn forget(&self, id: CallId) {
        self.inner.locked().calls.remove(&id);
    }
}

impl super::part::Part for Window {
    fn client_gone(&self, _core: &std::sync::Arc<super::Core>, client: ClientId) {
        self.unregister(client);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::access::Peer;
    use tokio::sync::mpsc;

    fn test_client(id: ClientId) -> (Arc<ClientConn>, mpsc::UnboundedReceiver<Arc<[u8]>>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (ClientConn::for_test(id, Peer::App, tx), rx)
    }

    #[tokio::test]
    async fn headless_browser_slot_never_marks_window_open() {
        let window = Window::new(1);
        let (client, mut rx) = test_client(42);
        window.register_headless_browser(client);

        assert!(!window.is_open());
        assert!(window.has_headless_browser());
        assert_eq!(window.headless_browser_client_id(), Some(42));

        let call = window
            .call_headless_browser(
                WindowCall::Harness {
                    request: serde_json::json!({ "method": "browser.state" }),
                },
                "read the page",
            )
            .expect("call queued");
        assert!(rx.recv().await.is_some());

        window.answer(
            42,
            call.id,
            WindowAnswer::from(Ok(serde_json::json!({ "ok": true }))),
        );
        let reply = call
            .answer
            .await
            .expect("answer channel")
            .expect("ok reply");
        assert_eq!(reply, serde_json::json!({ "ok": true }));
    }

    #[tokio::test]
    async fn unregistering_headless_browser_clears_slot_and_fails_pending() {
        let window = Window::new(1);
        let (client, _rx) = test_client(7);
        window.register_headless_browser(client);

        let call = window
            .call_headless_browser(
                WindowCall::Harness {
                    request: serde_json::json!({ "method": "browser.navigate" }),
                },
                "open a page",
            )
            .expect("call queued");
        window.unregister(7);

        assert!(!window.has_headless_browser());
        assert_eq!(window.headless_browser_client_id(), None);
        let err = call
            .answer
            .await
            .expect("answer channel")
            .expect_err("pending call failed");
        assert!(err.contains("headless browser"));
    }

    #[test]
    fn closed_client_cannot_register_window_or_headless_browser() {
        let window = Window::new(1);
        let (client, _rx) = test_client(99);
        client.close();

        window.register(client.clone());
        assert!(!window.is_open());
        assert_eq!(window.client_id(), None);

        window.register_headless_browser(client);
        assert!(!window.has_headless_browser());
        assert_eq!(window.headless_browser_client_id(), None);
    }
}
