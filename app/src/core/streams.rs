use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use sikemux_client::client::{Attached, ClientError, CoreClient};
use sikemux_grid::{decode_frame, decode_lines};
use sikemux_wire::protocol::{ask, SessionId, StreamId};
use sikemux_wire::terminal::TerminalInput;
use tokio::sync::mpsc;

use super::types::{Screenful, TerminalAsk, Update};
use crate::hosts::Place;

pub(super) enum Settled {
    Attached(SessionId, Attached),
    AttachFailed { session: SessionId, missing: bool },
    Detached(StreamId),
    Resized(SessionId),
}

fn is_pty_not_found(error: &ClientError) -> bool {
    match error {
        ClientError::Core(message) | ClientError::Refused { message, .. } => {
            message.contains("pty not found")
        }
        _ => false,
    }
}

const MAX_EARLY_STREAMS: usize = 32;
const MAX_EARLY_FRAMES_PER_STREAM: usize = 64;
/// Coalesces resize storms during divider drags so scrollback reflow runs on settled sizes.
const RESIZE_GAP: Duration = Duration::from_millis(50);

pub(super) struct Streams {
    place: Place,
    client: Arc<CoreClient>,
    updates: mpsc::UnboundedSender<Update>,
    sessions: HashMap<StreamId, SessionId>,
    streams: HashMap<SessionId, StreamId>,
    early: HashMap<StreamId, Vec<Vec<u8>>>,
    attaching: usize,
    attaching_sessions: HashSet<SessionId>,
    missing: HashSet<SessionId>,
    settle_tx: mpsc::UnboundedSender<(Place, Settled)>,
    resizing: HashMap<SessionId, Option<(u16, u16)>>,
    inputs: HashMap<SessionId, mpsc::UnboundedSender<TerminalInput>>,
}

impl Streams {
    pub(super) fn new(
        place: Place,
        client: &Arc<CoreClient>,
        updates: &mpsc::UnboundedSender<Update>,
        settle_tx: &mpsc::UnboundedSender<(Place, Settled)>,
    ) -> Self {
        Self {
            place,
            client: client.clone(),
            updates: updates.clone(),
            sessions: HashMap::new(),
            streams: HashMap::new(),
            early: HashMap::new(),
            attaching: 0,
            attaching_sessions: HashSet::new(),
            missing: HashSet::new(),
            settle_tx: settle_tx.clone(),
            resizing: HashMap::new(),
            inputs: HashMap::new(),
        }
    }

    fn send(&self, session: SessionId, screenful: Screenful) {
        let _ = self
            .updates
            .send(Update::Terminal(self.place.clone(), session, screenful));
    }

    pub(super) fn frame(&mut self, stream: StreamId, bytes: Vec<u8>) {
        match self.sessions.get(&stream) {
            Some(&session) => {
                if let Some(frame) = decode_frame(&bytes) {
                    self.send(session, Screenful::Frame(frame));
                }
            }
            None if self.attaching == 0 => {}
            None => {
                if !self.early.contains_key(&stream) && self.early.len() >= MAX_EARLY_STREAMS {
                    return;
                }
                let queued = self.early.entry(stream).or_default();
                if queued.len() >= MAX_EARLY_FRAMES_PER_STREAM {
                    queued.remove(0);
                }
                queued.push(bytes);
            }
        }
    }

    pub(super) fn settle(&mut self, settled: Settled) {
        match settled {
            Settled::Attached(session, attached) => {
                self.attaching = self.attaching.saturating_sub(1);
                self.attaching_sessions.remove(&session);
                self.missing.remove(&session);
                self.sessions.insert(attached.stream, session);
                self.streams.insert(session, attached.stream);
                if let Some(shell) = attached.shell {
                    self.send(session, Screenful::Shell(shell));
                }
                self.frame(attached.stream, attached.frame);
                for bytes in self.early.remove(&attached.stream).unwrap_or_default() {
                    self.frame(attached.stream, bytes);
                }
                if self.attaching == 0 {
                    self.early.clear();
                }
            }
            Settled::AttachFailed { session, missing } => {
                self.attaching = self.attaching.saturating_sub(1);
                self.attaching_sessions.remove(&session);
                if missing {
                    self.missing.insert(session);
                    self.resizing.remove(&session);
                    self.inputs.remove(&session);
                    self.send(session, Screenful::Missing);
                }
                if self.attaching == 0 {
                    self.early.clear();
                }
            }
            Settled::Detached(stream) => {
                self.sessions.remove(&stream);
                self.early.remove(&stream);
            }
            Settled::Resized(session) => {
                if let Some((cols, rows)) = self.resizing.remove(&session).flatten() {
                    self.resize(session, cols, rows);
                }
            }
        }
    }

    fn resize(&mut self, session: SessionId, cols: u16, rows: u16) {
        if let Some(pending) = self.resizing.get_mut(&session) {
            *pending = Some((cols, rows));
            return;
        }
        self.resizing.insert(session, None);
        let (client, settle, host) = (
            self.client.clone(),
            self.settle_tx.clone(),
            self.place.clone(),
        );
        sikemux_base::runtime::spawn_task(async move {
            let _ = client
                .ask(ask::Resize {
                    id: session,
                    cols,
                    rows,
                })
                .await;
            tokio::time::sleep(RESIZE_GAP).await;
            let _ = settle.send((host, Settled::Resized(session)));
        });
    }

    pub(super) fn ask(&mut self, session: SessionId, ask: TerminalAsk) {
        let client = self.client.clone();
        let stream = self.streams.get(&session).copied();
        match ask {
            TerminalAsk::Attach => {
                if self.streams.contains_key(&session)
                    || self.missing.contains(&session)
                    || !self.attaching_sessions.insert(session)
                {
                    return;
                }
                self.attaching += 1;
                let (settle, host) = (self.settle_tx.clone(), self.place.clone());
                sikemux_base::runtime::spawn_task(async move {
                    match client.attach(session).await {
                        Ok(attached) => {
                            drop(settle.send((host, Settled::Attached(session, attached))))
                        }
                        Err(error) => {
                            let missing = is_pty_not_found(&error);
                            eprintln!("sikemux: terminal {session} would not attach: {error}");
                            drop(settle.send((host, Settled::AttachFailed { session, missing })));
                        }
                    }
                });
            }
            TerminalAsk::Detach => {
                self.inputs.remove(&session);
                let Some(stream) = self.streams.remove(&session) else {
                    return;
                };
                let (settle, host) = (self.settle_tx.clone(), self.place.clone());
                sikemux_base::runtime::spawn_task(async move {
                    let _ = client.ask(ask::Detach { stream }).await;
                    let _ = settle.send((host, Settled::Detached(stream)));
                });
            }
            _ if self.missing.contains(&session) => {}
            TerminalAsk::Ack(frame) => {
                if let Some(stream) = stream {
                    client.ack(stream, frame);
                }
            }
            TerminalAsk::Input(input) => {
                let spawn = |client: Arc<CoreClient>| {
                    let (tx, mut rx) = mpsc::unbounded_channel();
                    sikemux_base::runtime::spawn_task(async move {
                        while let Some(input) = rx.recv().await {
                            let _ = client.ask(ask::TerminalInput { id: session, input }).await;
                        }
                    });
                    tx
                };
                let tx = self
                    .inputs
                    .entry(session)
                    .or_insert_with(|| spawn(client.clone()));
                if let Err(mpsc::error::SendError(input)) = tx.send(input) {
                    *tx = spawn(client);
                    let _ = tx.send(input);
                }
            }
            TerminalAsk::Resize(cols, rows) => self.resize(session, cols, rows),
            TerminalAsk::Lines { start, count } => {
                let (updates, place) = (self.updates.clone(), self.place.clone());
                sikemux_base::runtime::spawn_task(async move {
                    let screenful = match client
                        .lines(session, start, count)
                        .await
                        .ok()
                        .and_then(|bytes| decode_lines(&bytes))
                    {
                        Some(lines) => Screenful::Lines(lines),
                        None => Screenful::LinesFailed { start },
                    };
                    let _ = updates.send(Update::Terminal(place, session, screenful));
                });
            }
            TerminalAsk::Copy(range) => {
                let (updates, place) = (self.updates.clone(), self.place.clone());
                sikemux_base::runtime::spawn_task(async move {
                    if let Ok(text) = client.text(session, range).await {
                        let _ =
                            updates.send(Update::Terminal(place, session, Screenful::Copied(text)));
                    }
                });
            }
            TerminalAsk::Find {
                query,
                options,
                from,
                backwards,
                inclusive,
            } => {
                let (updates, place) = (self.updates.clone(), self.place.clone());
                let request = ask::TerminalFind {
                    id: session,
                    query,
                    options,
                    from,
                    backwards,
                    inclusive,
                };
                sikemux_base::runtime::spawn_task(async move {
                    let found = client.find(request).await.unwrap_or_default();
                    let _ = updates.send(Update::Terminal(place, session, Screenful::Found(found)));
                });
            }
            TerminalAsk::Clear => drop(sikemux_base::runtime::spawn_task(async move {
                let _ = client.ask(ask::TerminalClear { id: session }).await;
            })),
            TerminalAsk::Text { range, reply } => {
                drop(sikemux_base::runtime::spawn_task(async move {
                    if let Ok(text) = client.text(session, range).await {
                        let _ = reply.send(text);
                    }
                }))
            }
            TerminalAsk::ResetModes => drop(sikemux_base::runtime::spawn_task(async move {
                let _ = client.ask(ask::ResetModes { id: session }).await;
            })),
            TerminalAsk::Kill => drop(sikemux_base::runtime::spawn_task(async move {
                let _ = client.ask(ask::Kill { id: session }).await;
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_pty_not_found;
    use crate::hosts::Place;
    use crate::terminal::Terminals;
    use sikemux_client::client::ClientError;
    use tokio::sync::mpsc;

    #[test]
    fn pty_not_found_is_detected_as_permanent_missing() {
        assert!(is_pty_not_found(&ClientError::Core(
            "invalid argument: pty not found".into()
        )));
        assert!(!is_pty_not_found(&ClientError::Disconnected));
        assert!(!is_pty_not_found(&ClientError::TimedOut));
    }

    #[test]
    fn keep_retains_missing_sessions_until_live_again() {
        let mut terminals = Terminals::default();
        let key = terminals.key(&Place::This, 1_797_024_901_704);
        terminals.mark_missing(key);
        let (tx, mut rx) = mpsc::unbounded_channel();

        terminals.keep(|_, _| false, &tx.clone().into());
        assert!(terminals.is_missing(key));
        assert!(rx.try_recv().is_err());

        terminals.keep(|_, id| id == key.session, &tx.into());
        assert!(!terminals.is_missing(key));
    }
}
