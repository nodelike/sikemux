//! The clients hearing a chat: each change goes out once a frame, and a client that falls
//! behind is caught up with how the chat stands once it has read what it has.

use std::sync::Arc;
use std::time::{Duration, Instant};

use sikemux_view::chat::{ChatChange, ChatView};

use super::super::super::connection::{ClientConn, ClientId};
use super::super::history::History;
use super::{Feed, Inner, Standing};
use serde::Serialize;
use sikemux_fold::Fold;
use sikemux_process::sync::Locked;
use sikemux_wire::protocol::{ask, encode_control, fits, ChatAttachment, ChatMark, RequestId};

#[derive(Serialize)]
struct ChatEventEnvelope<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    event: ChatEventPayload<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatEventPayload<'a> {
    kind: &'static str,
    agent_id: &'a str,
    seq: u64,
    changes: &'a [ChatChange],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AttachResponseEnvelope<'a, T: Serialize + ?Sized> {
    #[serde(rename = "type")]
    kind: &'static str,
    request_id: RequestId,
    response: AttachResponseKind<'a, T>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AttachResponseKind<'a, T: Serialize + ?Sized> {
    kind: &'static str,
    attachment: DirectAttachment<'a, T>,
}

#[derive(Serialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum DirectAttachment<'a, T: Serialize + ?Sized> {
    Live { view: &'a T, mark: ChatMark },
    Resumed { changes: &'a T, mark: ChatMark },
}

enum AttachSnapshot {
    Resumed {
        changes: Vec<ChatChange>,
        mark: ChatMark,
    },
    Live {
        view: Box<ChatView>,
        mark: ChatMark,
    },
}

enum EncodedAttachment {
    Frame(Arc<[u8]>),
    TooLarge,
    Failed,
}

fn encode_direct_attachment(request_id: RequestId, snapshot: &AttachSnapshot) -> EncodedAttachment {
    let encoded = match snapshot {
        AttachSnapshot::Resumed { changes, mark } => encode_control(&AttachResponseEnvelope {
            kind: "response",
            request_id,
            response: AttachResponseKind {
                kind: "chatAttached",
                attachment: DirectAttachment::Resumed {
                    changes: changes.as_slice(),
                    mark: mark.clone(),
                },
            },
        }),
        AttachSnapshot::Live { view, mark } => encode_control(&AttachResponseEnvelope {
            kind: "response",
            request_id,
            response: AttachResponseKind {
                kind: "chatAttached",
                attachment: DirectAttachment::Live {
                    view: view.as_ref(),
                    mark: mark.clone(),
                },
            },
        }),
    };
    let Ok(frame) = encoded else {
        return EncodedAttachment::Failed;
    };
    if fits(&frame) {
        EncodedAttachment::Frame(frame.into())
    } else {
        EncodedAttachment::TooLarge
    }
}

fn deliver_encoded_attachment(
    client: &ClientConn,
    request_id: RequestId,
    encoded: EncodedAttachment,
) {
    match encoded {
        EncodedAttachment::Frame(frame) => {
            client.send(frame);
        }
        EncodedAttachment::TooLarge => {
            client.respond(
                request_id,
                Err("the answer is larger than a connection to the core carries".into()),
            );
        }
        EncodedAttachment::Failed => {}
    }
}

/// A client hearing the chat, and the last change it was sent when it fell
/// behind: a slow client is sent only how the chat stands once it catches up.
pub struct Subscriber {
    pub client: Arc<ClientConn>,
    pub(super) behind: Option<u64>,
}

/// Past this much waiting to go out to a client, it is not sent each change
/// but caught up once it has read what it has.
const SLOW_BYTES: usize = 512 * 1024;

/// How often a client that fell behind is looked at again.
const CATCH_UP: Duration = Duration::from_millis(50);

/// One frame's worth of streamed updates travels as a single event, since an agent
/// sends one update per token. An update after a quiet frame goes at once.
const FLUSH: Duration = Duration::from_millis(16);

impl Feed {
    fn mark(&self, inner: &Inner) -> ChatMark {
        ChatMark {
            feed: self.id.clone(),
            seq: inner.replay.seq,
        }
    }

    pub fn frame(&self, seq: u64, changes: &[ChatChange]) -> Option<Arc<[u8]>> {
        let frame = encode_control(&ChatEventEnvelope {
            kind: "event",
            event: ChatEventPayload {
                kind: "chat",
                agent_id: &self.agent_id,
                seq,
                changes,
            },
        })
        .ok()?;
        if !fits(&frame) {
            eprintln!(
                "sikemux core: a chat change of {} bytes is too large to send",
                frame.len()
            );
            return None;
        }
        Some(frame.into())
    }

    /// Whether the chat's events hold turns before the fold's first row.
    pub fn holds_older(inner: &Inner) -> bool {
        if inner.has_earlier {
            return true;
        }
        let Some(floor) = inner.fold.as_ref().and_then(Fold::floor) else {
            return false;
        };
        let oldest = inner
            .replay
            .history
            .as_ref()
            .and_then(History::first)
            .or_else(|| inner.replay.entries.front().map(|entry| entry.index));
        oldest.is_some_and(|oldest| oldest < floor)
    }

    /// Sends every client what changed since the last flush. A client behind
    /// on reading is left to catch up once it has.
    pub fn flush_locked(&self, inner: &mut Inner) {
        let Some(fold) = inner.fold.as_mut() else {
            return;
        };
        if !fold.is_dirty() {
            return;
        }
        let changes = fold.flush();
        if inner.holding || changes.is_empty() {
            return;
        }
        let seq = inner.replay.delivered();
        fold.number(seq + 1);
        inner.flushed_at = Some(Instant::now());
        if inner.subscribers.is_empty() {
            return;
        }
        let frame = self.frame(seq, &changes);
        let mut behind = false;
        inner.subscribers.retain(|_, subscriber| {
            if subscriber.behind.is_none() && subscriber.client.backlog() <= SLOW_BYTES {
                return frame
                    .as_ref()
                    .is_none_or(|frame| subscriber.client.send(frame.clone()));
            }
            subscriber.behind.get_or_insert(seq - 1);
            behind = true;
            !subscriber.client.is_closed()
        });
        if behind {
            self.catch_up_later(inner);
        }
    }

    /// Sends every client the chat as it stands, in place of what each holds.
    pub fn send_view(&self, inner: &mut Inner) -> u64 {
        if inner.subscribers.is_empty() {
            if let Some(fold) = inner.fold.as_mut() {
                fold.flush();
            }
            let seq = inner.replay.delivered();
            if let Some(fold) = inner.fold.as_mut() {
                fold.number(seq + 1);
            }
            return seq;
        }
        self.fold(inner).flush();
        let seq = inner.replay.delivered();
        self.fold(inner).number(seq + 1);
        inner.flushed_at = Some(Instant::now());
        let older = Self::holds_older(inner);
        let view = self.fold(inner).view(older);
        let Some(frame) = self.frame(
            seq,
            &[ChatChange::View {
                view: Box::new(view),
            }],
        ) else {
            return seq;
        };
        inner.subscribers.retain(|_, subscriber| {
            subscriber.behind = None;
            subscriber.client.send(frame.clone())
        });
        seq
    }

    fn catch_up_later(&self, inner: &mut Inner) {
        if inner.catch_up_scheduled {
            return;
        }
        inner.catch_up_scheduled = true;
        let feed = self.me.clone();
        self.runtime.spawn(async move {
            tokio::time::sleep(CATCH_UP).await;
            if let Some(feed) = feed.upgrade() {
                feed.catch_up();
            }
        });
    }

    /// Sends each client that fell behind how the chat stands, once it has
    /// read what was waiting for it.
    fn catch_up(&self) {
        let mut inner = self.inner.locked();
        inner.catch_up_scheduled = false;
        self.flush_locked(&mut inner);
        let seq = inner.replay.seq;
        let mut still = false;
        let ready: Vec<(ClientId, u64)> = inner
            .subscribers
            .iter()
            .filter_map(|(id, subscriber)| {
                let since = subscriber.behind?;
                if subscriber.client.backlog() > SLOW_BYTES / 2 {
                    still = true;
                    return None;
                }
                Some((*id, since))
            })
            .collect();
        for (id, since) in ready {
            let changes = {
                let must_view = inner.earlier_seq.is_some_and(|at| since < at);
                let older = Self::holds_older(&inner);
                let fold = self.fold(&mut inner);
                (!must_view)
                    .then(|| fold.catch_up(since))
                    .flatten()
                    .unwrap_or_else(|| {
                        vec![ChatChange::View {
                            view: Box::new(fold.view(older)),
                        }]
                    })
            };
            let frame = self.frame(seq, &changes);
            if let Some(subscriber) = inner.subscribers.get_mut(&id) {
                subscriber.behind = None;
                if let Some(frame) = frame {
                    subscriber.client.send(frame);
                }
            }
        }
        if still {
            self.catch_up_later(&mut inner);
        }
    }

    fn flush(&self) {
        let mut inner = self.inner.locked();
        inner.flush_scheduled = false;
        self.flush_locked(&mut inner);
        self.let_go(&mut inner);
    }

    pub fn flush_later(self: &Arc<Self>, inner: &mut Inner) {
        if inner.subscribers.is_empty() && inner.fold.is_none() {
            return;
        }
        if inner.flush_scheduled {
            return;
        }
        let wait = inner
            .flushed_at
            .map_or(Duration::ZERO, |at| FLUSH.saturating_sub(at.elapsed()));
        if wait.is_zero() {
            self.flush_locked(inner);
            self.let_go(inner);
            return;
        }
        inner.flush_scheduled = true;
        let feed = self.clone();
        self.runtime.spawn(async move {
            tokio::time::sleep(wait).await;
            feed.flush();
        });
    }

    /// Keeps the fold warm briefly when nobody watches; once the warm cap or idle TTL expires it
    /// is dropped and built again from the chat's events when a client comes.
    pub fn let_go(&self, inner: &mut Inner) {
        if inner.subscribers.is_empty() && !inner.holding {
            self.keep_warm(inner);
        }
    }

    pub fn subscribe(&self, client: &Arc<ClientConn>) {
        self.viewed();
        let mut inner = self.inner.locked();
        if client.is_closed() {
            return;
        }
        self.clear_warm(&inner);
        self.fold(&mut inner);
        inner.subscribers.insert(
            client.id,
            Subscriber {
                client: client.clone(),
                behind: None,
            },
        );
    }

    pub fn has_subscriber(&self, client: ClientId) -> bool {
        self.inner.locked().subscribers.contains_key(&client)
    }

    /// Whether any client has the chat open.
    pub fn watched(&self) -> bool {
        !self.inner.locked().subscribers.is_empty()
    }

    pub fn unsubscribe(&self, client: ClientId) {
        self.viewed();
        let mut inner = self.inner.locked();
        inner.subscribers.remove(&client);
        self.let_go(&mut inner);
    }

    /// Tells clients still watching this feed that the chat moved to another, so each
    /// attaches to the new one.
    pub fn reattach_subscribers(&self) {
        let mut inner = self.inner.locked();
        inner.closed = true;
        if inner.subscribers.is_empty() {
            return;
        }
        let frame = self.frame(inner.replay.seq.saturating_add(2), &[]);
        for (_, subscriber) in inner.subscribers.drain() {
            if let Some(frame) = &frame {
                subscriber.client.send(frame.clone());
            }
        }
    }

    /// Answers the client with the chat as it stands, or what changed since
    /// `since`, and adds it to the listeners in the same step, so it hears
    /// every later change exactly once.
    pub fn attach(
        &self,
        client: &Arc<ClientConn>,
        request_id: RequestId,
        standing: Standing,
        since: Option<ChatMark>,
    ) {
        self.viewed();
        let (snapshot, mark_seq) = {
            let mut inner = self.inner.locked();
            if inner.closed {
                drop(inner);
                client.answer::<ask::AcpAttach>(request_id, Ok(ChatAttachment::Missing));
                return;
            }
            if client.is_closed() {
                return;
            }
            self.clear_warm(&inner);
            let fold = self.fold(&mut inner);
            fold.set_turned(standing.turned);
            fold.set_draft(standing.draft);
            self.flush_locked(&mut inner);
            let resumed = since
                .filter(|since| {
                    since.feed == self.id
                        && since.seq <= inner.replay.seq
                        && !inner.earlier_seq.is_some_and(|at| since.seq < at)
                })
                .and_then(|since| self.fold(&mut inner).catch_up(since.seq));
            let mark = self.mark(&inner);
            let mark_seq = mark.seq;
            let snapshot = match resumed {
                Some(changes) => AttachSnapshot::Resumed { changes, mark },
                None => {
                    let older = Self::holds_older(&inner);
                    let view = Box::new(self.fold(&mut inner).view(older));
                    AttachSnapshot::Live { view, mark }
                }
            };
            (snapshot, mark_seq)
        };
        // Serialize the attach payload off-lock so streaming turns never stall on JSON encoding.
        let encoded = encode_direct_attachment(request_id, &snapshot);
        let mut inner = self.inner.locked();
        if inner.closed {
            drop(inner);
            client.answer::<ask::AcpAttach>(request_id, Ok(ChatAttachment::Missing));
            return;
        }
        if client.is_closed() {
            return;
        }
        self.clear_warm(&inner);
        self.fold(&mut inner);
        deliver_encoded_attachment(client, request_id, encoded);
        if client.is_closed() {
            return;
        }
        let behind = (inner.replay.seq > mark_seq).then_some(mark_seq);
        inner.subscribers.insert(
            client.id,
            Subscriber {
                client: client.clone(),
                behind,
            },
        );
        if behind.is_some() {
            self.catch_up_later(&mut inner);
        }
    }
}
